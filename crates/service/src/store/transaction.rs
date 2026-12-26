//! Runs one piece of work as one MongoDB transaction.

use std::future::Future;
use std::time::Duration;

use chrono::{DateTime, Utc};
use mongodb::error::{Error, TRANSIENT_TRANSACTION_ERROR, UNKNOWN_TRANSACTION_COMMIT_RESULT};
use mongodb::options::{ReadConcern, WriteConcern};
use mongodb::ClientSession;
use tokio::time::{sleep, timeout, timeout_at, Instant};

use super::lease::check_time_left;
use super::{primary, Lease, Store, StoreError};

/// For all tries together. `lease::LEAST_LEFT` depends on it.
const WRITE_LIMIT: Duration = Duration::from_secs(3);
/// How long to look for the result of a commit that was not answered.
const LOOK_LIMIT: Duration = Duration::from_secs(2);
const RETRY_PAUSE: Duration = Duration::from_millis(10);

/// Why a try did not work.
pub(super) enum Failure {
    /// MongoDB undid the transaction and says that another try can work.
    Again,
    Final(StoreError),
}

impl From<StoreError> for Failure {
    fn from(error: StoreError) -> Self {
        Failure::Final(error)
    }
}

impl From<Error> for Failure {
    fn from(error: Error) -> Self {
        if error.contains_label(TRANSIENT_TRANSACTION_ERROR) {
            Failure::Again
        } else {
            Failure::Final(error.into())
        }
    }
}

/// Something to write completely or not at all.
pub(super) trait Work: Sync {
    type Done: Send;

    /// The result, when this work is saved already. It is asked before each
    /// try, and outside a transaction after a commit without an answer.
    fn done(
        &self,
        store: &Store,
        session: &mut ClientSession,
    ) -> impl Future<Output = Result<Option<Self::Done>, Failure>> + Send;

    /// Writes everything. Only called when `done` gave None.
    fn write(
        &self,
        store: &Store,
        session: &mut ClientSession,
        now: DateTime<Utc>,
    ) -> impl Future<Output = Result<Self::Done, Failure>> + Send;
}

/// What limits one call.
struct Limits<'a> {
    lease: Option<&'a Lease>,
    deadline: Instant,
}

impl Store {
    /// Books and copies need a lease, setups do not.
    ///
    /// The driver advises not to drop its calls, but here a deadline must do
    /// that: the driver sends a commit again by itself after a lost connection,
    /// and that must not happen once another holder may have the lease. The
    /// driver closes a connection that was dropped in the middle of a call, and
    /// it aborts a transaction whose session was dropped.
    pub(super) async fn transact<W: Work>(
        &self,
        lease: Option<&Lease>,
        work: &W,
    ) -> Result<W::Done, StoreError> {
        let deadline = Instant::now() + WRITE_LIMIT;
        let limits = Limits { lease, deadline };
        let mut is_commit_sent = false;
        let tries = self.try_until_done(&limits, work, &mut is_commit_sent);
        let result = timeout_at(deadline, tries).await;
        match result {
            Ok(Ok(done)) => Ok(done),
            // It may be saved, whatever the error says.
            _ if is_commit_sent => self.look_for(work).await,
            Ok(Err(error)) => Err(error),
            Err(_) => Err(StoreError::Unavailable),
        }
    }

    async fn try_until_done<W: Work>(
        &self,
        limits: &Limits<'_>,
        work: &W,
        is_commit_sent: &mut bool,
    ) -> Result<W::Done, StoreError> {
        loop {
            match self.try_once(limits, work, is_commit_sent).await {
                Ok(done) => return Ok(done),
                Err(Failure::Final(error)) => return Err(error),
                Err(Failure::Again) => sleep(RETRY_PAUSE).await,
            }
        }
    }

    async fn try_once<W: Work>(
        &self,
        limits: &Limits<'_>,
        work: &W,
        is_commit_sent: &mut bool,
    ) -> Result<W::Done, Failure> {
        let mut session = self.client.start_session().await?;
        session
            .start_transaction()
            .read_concern(ReadConcern::snapshot())
            .write_concern(WriteConcern::majority())
            .selection_criteria(primary())
            .max_commit_time(WRITE_LIMIT)
            .await?;
        let written = self.write_all(limits, work, &mut session).await;
        // An error drops the session, and then the driver aborts the transaction
        // in the background. Waiting for it here could be cut off by the
        // deadline, and MongoDB would keep the documents locked for a minute.
        let (done, lease_end) = written?;
        self.check_limits(limits, lease_end)?;
        // Also when there was nothing to write: only a commit proves that what
        // was read will not be lost.
        loop {
            *is_commit_sent = true;
            match session.commit_transaction().await {
                Ok(()) => return Ok(done),
                Err(error) if error.contains_label(UNKNOWN_TRANSACTION_COMMIT_RESULT) => {
                    sleep(RETRY_PAUSE).await;
                    self.check_limits(limits, lease_end)?;
                }
                Err(error) => return Err(error.into()),
            }
        }
    }

    /// Everything before the commit. Also gives the end of the lease.
    async fn write_all<W: Work>(
        &self,
        limits: &Limits<'_>,
        work: &W,
        session: &mut ClientSession,
    ) -> Result<(W::Done, Option<DateTime<Utc>>), Failure> {
        let lease_end = match limits.lease {
            Some(lease) => Some(self.lease_end(lease, session).await?),
            None => None,
        };
        let now = (self.clock)();
        if let Some(end) = lease_end {
            check_time_left(now, end)?;
        }
        let done = match work.done(self, session).await? {
            Some(done) => done,
            None => work.write(self, session, now).await?,
        };
        Ok((done, lease_end))
    }

    /// Asked right before a commit is sent, because the computer may have slept
    /// since the transaction started.
    fn check_limits(
        &self,
        limits: &Limits<'_>,
        lease_end: Option<DateTime<Utc>>,
    ) -> Result<(), StoreError> {
        if let Some(end) = lease_end {
            check_time_left((self.clock)(), end)?;
        }
        if Instant::now() >= limits.deadline {
            return Err(StoreError::Unavailable);
        }
        Ok(())
    }

    /// Looks whether a commit without an answer was saved after all.
    async fn look_for<W: Work>(&self, work: &W) -> Result<W::Done, StoreError> {
        let look = async {
            loop {
                if let Ok(Some(done)) = self.look_once(work).await {
                    return done;
                }
                sleep(RETRY_PAUSE).await;
            }
        };
        let found = timeout(LOOK_LIMIT, look).await;
        found.map_err(|_| StoreError::Unavailable)
    }

    async fn look_once<W: Work>(&self, work: &W) -> Result<Option<W::Done>, Failure> {
        let mut session = self.client.start_session().await?;
        work.done(self, &mut session).await
    }
}
