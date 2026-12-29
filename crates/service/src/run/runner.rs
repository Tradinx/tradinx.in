//! The whole service: it holds the lease and runs the tasks of all users.
//!
//! Only the holder of the lease may send. A lease that is lost stops everything
//! at once. A stop lets what has begun come to its end, and then gives the lease
//! back, so that the next start need not wait for it.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use chrono::{DateTime, Utc};
use tokio::sync::{mpsc, oneshot};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tradinx_cirrus::{Cirrus, FeedTimings};
use tradinx_core::PositionKey;
use url::Url;

use super::term::Term;
use super::user::{
    DeleteError, Deleted, Deletion, Done, DoneError, ExitAsked, ExitNow, ExitNowError, Finish,
    NotReady, Request, Says, Seen, Source, TakeLead, TakeLeadError, TakenOver, TurnOn, TurnOnError,
    TurnedOn, Unfit,
};
use super::{Gate, Notice, Parts, Timings};
use crate::clock::Clock;
use crate::random::new_secret;
use crate::record::Recorder;
use crate::store::{Lease, Store, StoreError, LEASE_LOST_AFTER, LEASE_RENEW_EVERY};
use crate::tokens::Tokens;

/// Between two tries to get or renew the lease, and between two looks for new
/// users.
const LOOK_EVERY: Duration = Duration::from_secs(1);
const USERS_EVERY: Duration = Duration::from_secs(5);
/// Turning on ends by itself after its own time. The answer needs a moment more.
const LATER_THAN_A_START: Duration = Duration::from_secs(10);

/// The same as `Parts`, before there is a lease.
#[derive(Clone)]
pub struct RunnerParts {
    pub store: Store,
    pub cirrus: Cirrus,
    /// The address of Cirrus, for the live feed.
    pub feed_url: Url,
    pub feed_timings: FeedTimings,
    pub tokens: Tokens,
    pub clock: Clock,
    pub own_app: String,
    pub timings: Timings,
    /// Entries go to paper accounts only.
    pub paper_only: bool,
    /// Writes the messages of the feed down, if somebody does.
    pub recorder: Option<Arc<Recorder>>,
    pub notices: mpsc::UnboundedSender<Notice>,
}

/// For the health check.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Health {
    /// This copy of the service does the copying.
    pub is_in_charge: bool,
    /// Since when the database does not answer.
    pub database_away_since: Option<DateTime<Utc>>,
    /// Users for whom nothing is copied now, because their task fails again and
    /// again.
    pub failing_users: usize,
}

pub struct Runner {
    pub(super) parts: RunnerParts,
    /// New for each start, so that two copies never share a lease.
    holder: String,
    term: Mutex<Option<Arc<Term>>>,
    health: Mutex<Health>,
}

/// How a term ended.
enum End {
    Stopped,
    Lost,
}

impl Runner {
    pub fn new(parts: RunnerParts) -> Runner {
        Runner {
            parts,
            holder: new_secret().expose().to_string(),
            term: Mutex::default(),
            health: Mutex::default(),
        }
    }

    /// Runs until `stop`. While another copy of the service has the lease, it
    /// waits for it.
    pub async fn run_all(&self, stop: CancellationToken) {
        let mut is_waiting = false;
        while !stop.is_cancelled() {
            let asked_at = self.parts.clock.steady();
            match self.take_lease().await {
                Ok(Some(lease)) => {
                    is_waiting = false;
                    self.hold(lease, asked_at, &stop).await;
                }
                Ok(None) if is_waiting => {}
                Ok(None) => {
                    is_waiting = true;
                    tracing::info!("another copy of the service is in charge, this one waits");
                }
                Err(error) => tracing::error!(%error, "the lease was not taken"),
            }
            self.pause(&stop).await;
        }
    }

    async fn pause(&self, stop: &CancellationToken) {
        tokio::select! {
            () = stop.cancelled() => {}
            () = self.parts.clock.pause(LOOK_EVERY) => {}
        }
    }

    async fn take_lease(&self) -> Result<Option<Lease>, StoreError> {
        let now = self.parts.clock.now();
        let taken = self.parts.store.take_lease(&self.holder, now).await;
        let mut health = self.health.lock().unwrap_or_else(PoisonError::into_inner);
        health.database_away_since = match taken {
            Ok(_) => None,
            Err(_) => health.database_away_since.or(Some(now)),
        };
        taken
    }

    /// One term, from its first task to its last.
    async fn hold(&self, lease: Lease, asked_at: Duration, stop: &CancellationToken) {
        tracing::info!(term = lease.term, "this copy of the service is in charge");
        let term = Term::new(self.parts_of(&lease), self.source());
        self.set_term(Some(term.clone()));
        let mut renewal = Renewal {
            lease: &lease,
            renewed_at: asked_at,
        };
        let end = self.keep(&term, &mut renewal, stop).await;
        self.set_term(None);
        match end {
            End::Lost => {
                term.parts.gate.lose();
                term.stop.cancel();
                tracing::error!("the lease is lost, so nothing is sent any more");
            }
            End::Stopped => self.finish(&term, &mut renewal).await,
        }
    }

    async fn keep(
        &self,
        term: &Arc<Term>,
        renewal: &mut Renewal<'_>,
        stop: &CancellationToken,
    ) -> End {
        let (mut looked_at, mut is_first) = (None, true);
        loop {
            if stop.is_cancelled() {
                return End::Stopped;
            }
            if !self.renew(renewal).await {
                return End::Lost;
            }
            let now = self.parts.clock.steady();
            if looked_at.is_none_or(|at| now.saturating_sub(at) >= USERS_EVERY) {
                match self.start_users(term, is_first).await {
                    Ok(()) => (looked_at, is_first) = (Some(now), false),
                    Err(error) => tracing::error!(%error, "the users were not read"),
                }
            }
            self.pause(stop).await;
        }
    }

    /// Users can have open orders without a setup. Nobody else makes new ones
    /// while this term lasts, so once is enough.
    async fn start_users(&self, term: &Arc<Term>, is_first: bool) -> Result<(), StoreError> {
        let mut users = self.parts.store.users().await?;
        if is_first {
            let now = self.parts.clock.now();
            users.extend(self.parts.store.users_with_something_open(now).await?);
        }
        users.iter().for_each(|user| term.ensure(user));
        Ok(())
    }

    /// False when the lease is lost.
    async fn renew(&self, renewal: &mut Renewal<'_>) -> bool {
        let asked_at = self.parts.clock.steady();
        let before = renewal.renewed_at;
        let age = |now: Duration| now.saturating_sub(before);
        if age(asked_at) < LEASE_RENEW_EVERY {
            return true;
        }
        match self.take_lease().await {
            Ok(Some(lease)) if lease == *renewal.lease => {
                let is_in_time = age(asked_at) < LEASE_LOST_AFTER;
                renewal.renewed_at = asked_at;
                is_in_time
            }
            // It ran out, and somebody else may have had it since.
            Ok(_) => false,
            Err(error) => {
                tracing::error!(%error, "the lease was not renewed");
                age(self.parts.clock.steady()) < LEASE_LOST_AFTER
            }
        }
    }

    /// No new request, then no new write, and then the lease is given back. When
    /// something does not end in time, the lease ends by itself instead.
    async fn finish(&self, term: &Term, renewal: &mut Renewal<'_>) {
        let gate = &term.parts.gate;
        gate.close_sends();
        term.stop.cancel();
        let ends = async {
            gate.sends_over().await;
            term.over().await;
            gate.close_writes();
            gate.writes_over().await;
        };
        let renews = async {
            while self.renew(renewal).await {
                self.parts.clock.pause(LOOK_EVERY).await;
            }
        };
        let is_over = tokio::select! {
            ended = timeout(self.parts.timings.stop, ends) => ended.is_ok(),
            () = renews => false,
        };
        gate.lose();
        if !is_over {
            tracing::error!("the stop did not wait for everything that had begun");
            return;
        }
        if let Err(error) = self.parts.store.release_lease(renewal.lease).await {
            tracing::warn!(%error, "the lease was not given back");
        }
    }

    fn parts_of(&self, lease: &Lease) -> Parts {
        let parts = self.parts.clone();
        Parts {
            store: parts.store,
            lease: lease.clone(),
            gate: Gate::default(),
            cirrus: parts.cirrus,
            tokens: parts.tokens,
            clock: parts.clock,
            own_app: parts.own_app,
            timings: parts.timings,
            paper_only: parts.paper_only,
            notices: parts.notices,
        }
    }

    fn source(&self) -> Source {
        Source {
            url: self.parts.feed_url.clone(),
            timings: self.parts.feed_timings,
            recorder: self.parts.recorder.clone(),
        }
    }

    pub(super) fn term(&self) -> Option<Arc<Term>> {
        let term = self.term.lock().unwrap_or_else(PoisonError::into_inner);
        term.clone()
    }

    fn set_term(&self, term: Option<Arc<Term>>) {
        let is_in_charge = term.is_some();
        *self.term.lock().unwrap_or_else(PoisonError::into_inner) = term;
        let mut health = self.health.lock().unwrap_or_else(PoisonError::into_inner);
        health.is_in_charge = is_in_charge;
    }

    /// Begins copying. What the lead holds already is not copied.
    ///
    /// Turning on again begins anew: units that followers still hold from before
    /// are not copied any more. So it is refused while there are any, unless
    /// `user_knows`.
    pub async fn turn_on(
        &self,
        user: &str,
        setup_id: &str,
        user_knows: bool,
    ) -> Result<TurnedOn, TurnOnError> {
        let request = |answer| {
            Request::TurnOn(TurnOn {
                setup_id: setup_id.to_string(),
                user_knows,
                answer,
            })
        };
        // It ends by itself with a reason, and that must come first.
        let longest = self.parts.timings.turn_on + LATER_THAN_A_START;
        match self.ask_for(longest, user, request).await {
            Ok(Some(answer)) => answer,
            Ok(None) => Err(TurnOnError::GoesOn),
            Err(why) => Err(TurnOnError::NotReady(why)),
        }
    }

    /// Deletes a setup that is off. What its followers have lost today still
    /// counts for them. One that does not exist counts as deleted.
    ///
    /// Units that they still hold are not copied any more. So it is refused
    /// while there are any, unless `user_knows`.
    ///
    /// It waits no longer than turning on. Then the deletion goes on without the
    /// caller, and asking again gives the result.
    pub async fn delete_setup(
        &self,
        user: &str,
        setup_id: &str,
        user_knows: bool,
    ) -> Result<Deleted, DeleteError> {
        let request = |answer| {
            Request::Delete(Deletion {
                setup_id: setup_id.to_string(),
                user_knows,
                answer,
            })
        };
        match self.ask_in_time(user, request).await {
            Ok(Some(answer)) => answer,
            Ok(None) => Err(DeleteError::GoesOn),
            Err(why) => Err(DeleteError::NotReady(why)),
        }
    }

    /// "Done" when the position of the lead has changed without an order: copying
    /// goes on from what the lead holds now. `seen` is what the user was told that
    /// it holds (`Alert::lead_holds`). When it holds something else by now, nothing
    /// changes and the answer has the new number.
    pub async fn take_lead_position(
        &self,
        user: &str,
        setup_id: &str,
        key: &PositionKey,
        seen: i64,
    ) -> Result<TakenOver, TakeLeadError> {
        let request = |answer| {
            Request::TakeLead(TakeLead {
                setup_id: setup_id.to_string(),
                key: key.clone(),
                seen,
                answer,
            })
        };
        match self.ask_in_time(user, request).await {
            Ok(Some(answer)) => answer,
            Ok(None) => Err(TakeLeadError::GoesOn),
            Err(why) => Err(TakeLeadError::NotReady(why)),
        }
    }

    /// "Exit now": exits what the follower holds of this position and the lead does
    /// not, as this alert names it: one exit for each setup that it is about. The
    /// follower goes on copying, if it does. Units from before the setup was turned on
    /// again (`LeftBehind`) are not known here any more.
    ///
    /// `numbers_seen` are those of `DoesNotFit` when the user says yes to them.
    pub async fn exit_now(
        &self,
        user: &str,
        seen: Seen,
        numbers_seen: Vec<Unfit>,
    ) -> Result<Vec<ExitAsked>, ExitNowError> {
        let asked_at = self.parts.clock.now();
        let request = |answer| {
            Request::ExitNow(ExitNow {
                seen,
                numbers_seen,
                asked_at,
                answer,
            })
        };
        match self.ask_in_time(user, request).await {
            Ok(Some(answer)) => answer,
            Ok(None) => Err(ExitNowError::GoesOn),
            Err(why) => Err(ExitNowError::NotReady(why)),
        }
    }

    /// "Done": the user has taken care of what this alert says. Units that it names
    /// leave the book, so nothing exits them again. For `PositionChanged` it is
    /// `take_lead_position`.
    pub async fn done(&self, user: &str, seen: Seen, says: Says) -> Result<Done, DoneError> {
        let request = |answer| Request::Done(Finish { seen, says, answer });
        match self.ask_in_time(user, request).await {
            Ok(Some(answer)) => answer,
            Ok(None) => Err(DoneError::GoesOn),
            Err(why) => Err(DoneError::NotReady(why)),
        }
    }

    /// Asks no longer than a request may wait.
    pub(super) async fn ask_in_time<T: Send + 'static>(
        &self,
        user: &str,
        request: impl FnOnce(oneshot::Sender<T>) -> Request,
    ) -> Result<Option<T>, NotReady> {
        self.ask_for(self.parts.timings.turn_on, user, request)
            .await
    }

    /// Gives a request to the task of the user, which is started when there is none.
    /// None when there is no answer after this time: then it goes on without the
    /// caller. An error says that nobody can work on it now.
    async fn ask_for<T: Send + 'static>(
        &self,
        longest: Duration,
        user: &str,
        request: impl FnOnce(oneshot::Sender<T>) -> Request,
    ) -> Result<Option<T>, NotReady> {
        let (answer, answered) = oneshot::channel();
        let (task, request) = (self.task_of(user)?, request(answer));
        // Until it takes too long, a caller that goes away takes its request along.
        let mut asked = Box::pin(async move {
            task.send(request).await.ok()?;
            answered.await.ok()
        });
        tokio::select! {
            answer = &mut asked => answer.map(Some).ok_or_else(|| self.not_in_charge()),
            () = self.waited(longest) => {
                tokio::spawn(asked);
                Ok(None)
            }
        }
    }

    async fn waited(&self, longest: Duration) {
        let clock = &self.parts.clock;
        let began = clock.steady();
        while clock.steady().saturating_sub(began) < longest {
            clock.pause(LOOK_EVERY).await;
        }
    }

    fn task_of(&self, user: &str) -> Result<mpsc::Sender<Request>, NotReady> {
        let term = self.term().ok_or_else(|| self.not_in_charge())?;
        term.ensure(user);
        term.to(user).ok_or_else(|| self.not_in_charge())
    }

    fn not_in_charge(&self) -> NotReady {
        match self.health().database_away_since {
            Some(_) => NotReady::DatabaseAway,
            None => NotReady::NoFeed,
        }
    }

    pub fn health(&self) -> Health {
        let failing_users = self.term().map_or(0, |term| term.failing_users());
        Health {
            failing_users,
            ..*self.health.lock().unwrap_or_else(PoisonError::into_inner)
        }
    }
}

struct Renewal<'a> {
    lease: &'a Lease,
    /// When the last renewal that worked was asked for.
    renewed_at: Duration,
}
