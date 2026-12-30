//! What every part of copying needs to do its work for one user.

use std::ops::Deref;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, Utc};
use tokio::sync::{mpsc, Mutex};
use tradinx_cirrus::Cirrus;
use tradinx_core::{Book, Setup, SetupState, Step};

use super::calendar::Calendar;
use super::entries::save::Tries;
use super::exits::Lanes;
use super::failures::Failures;
use super::gate::Gate;
use super::known::Known;
use super::market::Markets;
use super::paper::Papers;
use super::quotes::Quotes;
use super::removed::Removed;
use super::shown::Shown;
use super::unclear::Unclear;
use crate::alerts::Alert;
use crate::clock::Clock;
use crate::days::Day;
use crate::store::{CopyChange, DoneChange, LastDays, Lease, Saved, Store, StoreError};
use crate::tokens::Tokens;

/// The same for all users.
#[derive(Clone)]
pub struct Parts {
    pub store: Store,
    pub lease: Lease,
    /// Belongs to the lease.
    pub gate: Gate,
    pub cirrus: Cirrus,
    pub tokens: Tokens,
    pub clock: Clock,
    /// The client ID of this app at Cirrus. Orders that carry it are our own.
    pub own_app: String,
    pub timings: Timings,
    /// Entries go to paper accounts only.
    pub paper_only: bool,
    pub notices: mpsc::UnboundedSender<Notice>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Timings {
    /// An entry that has not filled by then is cancelled.
    pub unfilled: Duration,
    /// After this long without all of its orders, an entry is given up.
    pub lost: Duration,
    /// Between two reads of an order book while the feed is lost.
    pub read_every: Duration,
    /// Between the first cancels of an entry, and between later ones.
    pub cancel_every: Duration,
    pub cancel_later: Duration,
    /// Before a token that was refused is tried once more.
    pub login_wait: Duration,
    /// Before the next try of a call that did nothing. Cirrus can ask for more.
    pub retry_wait: Duration,
    /// How long an entry waits to know its market while every market is open.
    pub market_wait: Duration,
    /// How long nobody asks again for a market after a failure.
    pub market_retry: Duration,
    /// How long an entry waits to know who has a paper account.
    pub papers_wait: Duration,
    /// How long an entry waits for the price that the lead has paid.
    pub price_wait: Duration,
    /// Between two looks at everything that is open.
    pub look_every: Duration,
    /// Between two looks at the accounts, and while one of them is away.
    pub accounts_every: Duration,
    pub accounts_soon: Duration,
    /// After this long without the feed the user is told.
    pub feed_lost: Duration,
    /// How long turning a setup on waits until the lead's orders and positions
    /// are of the same moment. Whoever deletes one waits no longer either.
    pub turn_on: Duration,
    /// The same for "Done" when the lead's position has changed. Somebody waits
    /// for that in front of a screen.
    pub take_lead: Duration,
    /// How long a stop waits for requests that have begun.
    pub stop: Duration,
}

impl Default for Timings {
    fn default() -> Self {
        Timings {
            unfilled: Duration::from_secs(10),
            lost: Duration::from_secs(60),
            read_every: Duration::from_secs(3),
            cancel_every: Duration::from_secs(3),
            cancel_later: Duration::from_secs(30),
            login_wait: Duration::from_secs(3),
            retry_wait: Duration::from_secs(1),
            market_wait: Duration::from_secs(1),
            market_retry: Duration::from_secs(5),
            papers_wait: Duration::from_secs(3),
            price_wait: Duration::from_secs(10),
            look_every: Duration::from_secs(1),
            accounts_every: Duration::from_secs(30),
            accounts_soon: Duration::from_secs(5),
            feed_lost: Duration::from_secs(120),
            turn_on: Duration::from_secs(120),
            take_lead: Duration::from_secs(30),
            stop: Duration::from_secs(20),
        }
    }
}

/// An alert was raised, for whoever shows it at once. It is saved already.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub user: String,
    pub alert: Alert,
}

/// One per user. Clone it, and never make a second one for the same user at the
/// same time: what it remembers of the feed is only in this one.
#[derive(Clone)]
pub struct Ctx {
    pub user: String,
    parts: Arc<Parts>,
    pub(super) known: Arc<Known>,
    pub(super) quotes: Arc<Quotes>,
    pub(super) markets: Arc<Markets>,
    pub(super) papers: Arc<Papers>,
    pub(super) calendar: Arc<Calendar>,
    pub(super) lanes: Arc<Lanes>,
    pub(super) failures: Failures,
    pub(super) removed: Removed,
    pub(super) shown: Shown,
    pub(super) unclear: Unclear,
    /// Held while it is decided which request of a fill is the first.
    pub(super) first_request: Arc<Mutex<()>>,
}

impl Ctx {
    pub fn for_user(parts: &Parts, user: &str) -> Ctx {
        Ctx {
            user: user.to_string(),
            parts: Arc::new(parts.clone()),
            known: Arc::default(),
            quotes: Arc::default(),
            markets: Arc::default(),
            papers: Arc::default(),
            calendar: Arc::default(),
            lanes: Arc::default(),
            failures: Failures::default(),
            removed: Removed::default(),
            shown: Shown::default(),
            unclear: Unclear::default(),
            first_request: Arc::default(),
        }
    }

    /// A setup as it counts, for all that copies or exits. One that could not be
    /// turned off when the access was removed is off.
    pub(super) async fn setup(&self, setup_id: &str) -> Result<Option<Setup>, StoreError> {
        let saved = self.store.setup(&self.user, setup_id).await?;
        Ok(saved.map(|setup| match self.removed.is_not_off(setup_id) {
            true => Setup {
                state: SetupState::Off,
                ..setup
            },
            false => setup,
        }))
    }

    /// Saves an alert and tells it. When it cannot be saved, it is still told,
    /// and this is false.
    pub(super) async fn raise(&self, alert: Alert) -> bool {
        self.raise_since(alert, None).await
    }

    /// The same for something that began before now.
    pub(super) async fn raise_since(&self, alert: Alert, since: Option<DateTime<Utc>>) -> bool {
        let (mut tries, mut is_saved) = (Tries::default(), true);
        let (store, user) = (&self.store, &self.user);
        while let Err(error) = store.raise_alert_since(user, &alert, since).await {
            if !tries.go_on(self, &error).await {
                tracing::error!(kind = ?alert.kind, %error, "an alert was not saved");
                is_saved = false;
                break;
            }
        }
        self.tell(&alert);
        is_saved
    }

    /// Saves what the rules made of an update of the lead, and tells the alerts
    /// that it leads to.
    pub(super) async fn save_step(
        &self,
        setup: &Setup,
        old_version: u64,
        step: &Step,
    ) -> Result<(), StoreError> {
        let _writing = self.gate.write().ok_or(StoreError::LeaseLost)?;
        let save = self
            .store
            .save_step(&self.lease, &self.user, setup, old_version, step);
        if let Saved::New(raised) = save.await? {
            raised.iter().for_each(|alert| self.tell(alert));
        }
        Ok(())
    }

    /// Saves the first book of a setup that is turned on, and tells the alerts
    /// about what the old one still owes.
    pub(super) async fn create_book(
        &self,
        setup: &Setup,
        old_version: Option<u64>,
        book: &Book,
    ) -> Result<(), StoreError> {
        let _writing = self.gate.write().ok_or(StoreError::LeaseLost)?;
        let begin = self
            .store
            .create_book(&self.lease, &self.user, setup, old_version, book);
        begin
            .await?
            .raised
            .iter()
            .for_each(|alert| self.tell(alert));
        Ok(())
    }

    /// Deletes a setup, and tells the alerts about what it still held.
    pub(super) async fn delete_setup(
        &self,
        setup: &Setup,
        user_knows: bool,
        last: &LastDays<'_>,
    ) -> Result<(), StoreError> {
        let _writing = self.gate.write().ok_or(StoreError::LeaseLost)?;
        let delete = self
            .store
            .delete_setup(&self.lease, &self.user, setup, user_knows, last);
        delete.await?.iter().for_each(|alert| self.tell(alert));
        Ok(())
    }

    /// Closes an alert of which the user says that it is done, and tells those that
    /// change with it.
    pub(super) async fn save_done(&self, change: &DoneChange<'_>) -> Result<(), StoreError> {
        let _writing = self.gate.write().ok_or(StoreError::LeaseLost)?;
        let save = self.store.save_done(&self.lease, &self.user, change);
        save.await?.iter().for_each(|alert| self.tell(alert));
        Ok(())
    }

    /// Saves what is kept of this day for some accounts.
    pub(super) async fn save_days(&self, date: NaiveDate, days: &[Day]) -> Result<(), StoreError> {
        let _writing = self.gate.write().ok_or(StoreError::LeaseLost)?;
        let save = self.store.save_days(&self.lease, &self.user, date, days);
        save.await
    }

    /// Saves a change of a copy with everything that belongs to it, and tells
    /// the alerts about open units that it leads to. Those of the change itself
    /// are for the caller to tell.
    pub(super) async fn save(&self, change: &CopyChange<'_>) -> Result<(), StoreError> {
        let is_off = self.removed.is_not_off(&change.after.setup_id);
        if is_off
            && change
                .setup
                .is_some_and(|read| read.state != SetupState::Off)
        {
            // It was read before the access was removed, and what the caller has
            // worked out from it can exit units. The caller reads it again, and
            // then it counts as off.
            return Err(StoreError::Conflict);
        }
        let change = &CopyChange {
            // It is saved in another state than it counts as.
            setup: change.setup.filter(|_| !is_off),
            is_off,
            ..*change
        };
        let _writing = self.gate.write().ok_or(StoreError::LeaseLost)?;
        let save = self.store.save_change(&self.lease, &self.user, change);
        save.await?.iter().for_each(|alert| self.tell(alert));
        Ok(())
    }

    /// Tells an alert that is saved.
    pub(super) fn tell(&self, alert: &Alert) {
        let copy = alert.copy_id.as_deref();
        tracing::warn!(copy, kind = ?alert.kind, "an alert was raised");
        let notice = Notice {
            user: self.user.clone(),
            alert: alert.clone(),
        };
        if self.notices.send(notice).is_err() {
            tracing::error!(copy, "nobody takes notices any more");
        }
    }
}

impl Deref for Ctx {
    type Target = Parts;

    fn deref(&self) -> &Parts {
        &self.parts
    }
}
