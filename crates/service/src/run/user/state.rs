//! What the task of one user knows, and its loop.

use std::collections::{BTreeMap, BTreeSet};
use std::future::{pending, Future};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, Utc};
use tokio::sync::mpsc;
use tokio_util::sync::{CancellationToken, DropGuard};
use tradinx_cirrus::{open_feed_heard, AccountView, FeedEvent, FeedTimings, OrderData};
use tradinx_core::{AccountId, InstrumentId, PositionKey};
use url::Url;

use super::super::broken::why;
use super::super::entries::forget_all_positions;
use super::super::hours::Open;
use super::super::{Ctx, UserTokens};
use super::access_back::Removal;
use super::accounts::Away;
use super::begin::LeadRead;
use super::calendar::Reading as CalendarReading;
use super::combining::{self, until};
use super::daily::Daily;
use super::done::{Position, Reading};
use super::failing::Failing;
use super::feed::Set;
use super::moment::{Waiting, Wanted};
use super::rows::OrderRows;
use super::{Action, ChangeState, Request, TurnOff};
use crate::prices::KeptPrice;
use crate::record::Recorder;
use crate::store::StoreError;

/// Where the feed comes from.
#[derive(Clone)]
pub struct Source {
    pub url: Url,
    pub timings: FeedTimings,
    pub recorder: Option<Arc<Recorder>>,
}

/// What other tasks tell the loop.
pub(super) enum Report {
    /// The work on these copies is over.
    Over(Vec<String>),
    /// It was asked in which steps this instrument moves.
    TickAsked(InstrumentId),
    /// None when Cirrus did not give them.
    Accounts(Option<Vec<AccountView>>),
    /// The order book of an account that was away.
    Back(AccountId, Vec<OrderData>),
    LeadRead(String, Box<LeadRead>),
    /// For the request with this number. None when the work broke off.
    PositionsRead(u64, Option<Vec<Position>>),
    /// None when they were not read.
    PricesRead(Option<Vec<KeptPrice>>),
    /// None when they were not saved.
    PricesKept(Option<Vec<KeptPrice>>),
    /// The day of the calendar that is saved now. None when it was not read.
    CalendarRead(Option<NaiveDate>),
}

/// A held row of a setup for which it is asked whether an exit is owed.
pub(super) type Owed = (String, AccountId, PositionKey);

/// What broke off is done again after this long, or it could break off all the
/// time.
const BROKEN_WAIT: Duration = Duration::from_secs(5);

pub struct UserLoop {
    pub(super) ctx: Ctx,
    source: Source,
    /// By the steady clock.
    pub(super) began: Duration,
    /// The alert about a task that fails is closed.
    pub(super) is_told_to_work: bool,
    /// The failures before this task are in an alert, if there were any.
    pub(super) is_stop_saved: bool,
    /// Since when copying had stopped, until the alert about that is closed or
    /// says what may be missing.
    pub(super) stopped_at: Option<DateTime<Utc>>,
    /// Ends with this loop, however that ends, and everything it has started
    /// with it.
    pub(super) stop: CancellationToken,
    _stop_at_the_end: DropGuard,
    reports: mpsc::UnboundedReceiver<Report>,
    pub(super) report: mpsc::UnboundedSender<Report>,

    pub(super) feed: Option<mpsc::Receiver<FeedEvent>>,
    /// What has arrived of a set that is not complete.
    pub(super) set: Option<Set>,
    /// Shared with the loops of the accounts.
    pub(super) is_ready: Arc<AtomicBool>,
    /// Since when there was no feed while a market was open.
    pub(super) lost_since: Option<Duration>,
    pub(super) is_loss_told: bool,
    /// True once what a stop has left open was taken up again.
    pub(super) is_recovered: bool,
    /// The user has taken the access back.
    pub(super) is_out: bool,
    /// The open alerts about that, at the last look.
    pub(super) removals: Vec<Removal>,

    pub(super) rows: OrderRows,
    /// Whose order book was heard in this connection.
    pub(super) heard: BTreeSet<AccountId>,
    /// Setups for which the orders of the lead could not be saved.
    pub(super) failing: BTreeMap<String, Failing>,
    /// Fills of the lead of each setup that wait for others.
    pub(super) combining: BTreeMap<String, combining::Waiting>,
    /// The copies of each setup that cannot be read, as the user was told.
    pub(super) told_copies: BTreeMap<Option<String>, BTreeSet<String>>,
    /// The leads of all setups.
    pub(super) leads: BTreeSet<AccountId>,
    /// At least one setup is on.
    pub(super) is_copying: bool,
    pub(super) followed: BTreeSet<AccountId>,
    /// Copies that a task works on.
    pub(super) running: BTreeSet<String>,
    pub(super) ticks_asked: BTreeSet<InstrumentId>,
    /// Since when each entry waits here for its price.
    pub(super) no_price_since: BTreeMap<String, Duration>,

    pub(super) away: BTreeMap<AccountId, Away>,
    /// A position of each account with an exit that is open or has failed.
    pub(super) exits_due: BTreeMap<AccountId, PositionKey>,
    /// Accounts whose waiting exits the user was told about.
    pub(super) told_waiting: BTreeSet<AccountId>,
    /// Followers of which the log says that they are no paper accounts.
    pub(super) told_left_out: BTreeSet<AccountId>,
    pub(super) looked_at_accounts: Option<Duration>,
    pub(super) is_looking_at_accounts: bool,

    pub(super) owed: BTreeSet<Owed>,
    /// What was not read when it was asked what is owed: the setup, or None for
    /// all, and the account it was asked for.
    pub(super) not_asked: BTreeSet<(Option<String>, Option<AccountId>)>,
    /// Which markets were open at the last look.
    pub(super) were_open: BTreeSet<Open>,
    /// What needs the lead of one moment.
    pub(super) waiting: Vec<Waiting>,
    /// What waits for positions, by the number of its read.
    pub(super) reading: BTreeMap<u64, Reading>,
    /// How many reads have begun.
    pub(super) readings: u64,
    pub(super) daily: Daily,
    pub(super) calendar: CalendarReading,
}

impl UserLoop {
    pub fn new(ctx: &Ctx, source: &Source, stop: &CancellationToken) -> UserLoop {
        let (report, reports) = mpsc::unbounded_channel();
        let stop = stop.child_token();
        UserLoop {
            ctx: ctx.clone(),
            source: source.clone(),
            began: ctx.clock.steady(),
            is_told_to_work: false,
            is_stop_saved: false,
            stopped_at: None,
            _stop_at_the_end: stop.clone().drop_guard(),
            stop,
            reports,
            report,
            feed: None,
            set: None,
            is_ready: Arc::default(),
            lost_since: None,
            is_loss_told: false,
            is_recovered: false,
            is_out: false,
            removals: Vec::new(),
            rows: OrderRows::default(),
            heard: BTreeSet::new(),
            failing: BTreeMap::new(),
            combining: BTreeMap::new(),
            told_copies: BTreeMap::new(),
            leads: BTreeSet::new(),
            is_copying: false,
            followed: BTreeSet::new(),
            running: BTreeSet::new(),
            ticks_asked: BTreeSet::new(),
            no_price_since: BTreeMap::new(),
            away: BTreeMap::new(),
            exits_due: BTreeMap::new(),
            told_waiting: BTreeSet::new(),
            told_left_out: BTreeSet::new(),
            looked_at_accounts: None,
            is_looking_at_accounts: false,
            owed: BTreeSet::new(),
            not_asked: BTreeSet::new(),
            were_open: BTreeSet::new(),
            waiting: Vec::new(),
            reading: BTreeMap::new(),
            readings: 0,
            daily: Daily::default(),
            calendar: CalendarReading::default(),
        }
    }

    /// Goes on until it is stopped. What has begun is never cut off: only the
    /// waits end early.
    pub async fn run(mut self, mut requests: mpsc::Receiver<Request>) -> Result<(), StoreError> {
        forget_all_positions(&self.ctx);
        self.read_kept_prices();
        self.read_not_off().await?;
        self.read_kept_calendar().await?;
        self.open_feed();
        let clock = self.ctx.clock.clone();
        let every = self.ctx.timings.look_every;
        let mut pause = Box::pin(clock.pause(every));
        loop {
            let combined_at = self.combined_at();
            tokio::select! {
                () = self.stop.cancelled() => return Ok(()),
                event = next(&mut self.feed) => self.on_event(event).await?,
                Some(report) = self.reports.recv() => self.on_report(report).await?,
                Some(request) = requests.recv() => self.on_request(request).await?,
                () = until(&clock, combined_at) => self.count_combined().await?,
                () = &mut pause => {
                    self.tick().await?;
                    self.has_worked().await;
                    pause = Box::pin(clock.pause(every));
                }
            }
        }
    }

    pub(super) fn open_feed(&mut self) {
        let tokens = UserTokens {
            tokens: self.ctx.tokens.clone(),
            user: self.ctx.user.clone(),
        };
        let (url, stop) = (self.source.url.clone(), self.stop.child_token());
        let recorder = self.source.recorder.as_ref();
        let listener = recorder.map(|recorder| recorder.listener(&self.ctx.user));
        let feed = open_feed_heard(url, tokens, stop, self.source.timings, listener);
        self.feed = Some(feed);
    }

    async fn on_report(&mut self, report: Report) -> Result<(), StoreError> {
        match report {
            Report::Over(ids) => {
                self.running.retain(|id| !ids.contains(id));
                Ok(())
            }
            Report::TickAsked(instrument) => {
                self.ticks_asked.remove(&instrument);
                self.sweep().await
            }
            Report::Accounts(views) => self.on_accounts(views).await,
            Report::Back(account, orders) => self.on_back(&account, &orders).await,
            Report::LeadRead(setup_id, read) => self.on_lead_read(&setup_id, *read).await,
            Report::PositionsRead(number, read) => self.on_positions_read(number, read).await,
            Report::PricesRead(saved) => {
                self.on_prices_read(saved);
                Ok(())
            }
            Report::CalendarRead(read_on) => {
                self.on_calendar_read(read_on);
                Ok(())
            }
            Report::PricesKept(saved) => {
                self.daily.prices.saved = saved.or(self.daily.prices.saved.take());
                Ok(())
            }
        }
    }

    async fn on_request(&mut self, request: Request) -> Result<(), StoreError> {
        let counted = self.count_all_waiting().await?;
        let request = not_known_yet(request, &counted);
        match request {
            Request::TurnOn(request) => {
                // The user may have logged in since the last look.
                self.look_for_a_login().await;
                self.wait_for_a_moment(Wanted::TurnOn(request));
                Ok(())
            }
            Request::TakeLead(request) => {
                self.look_for_a_login().await;
                self.wait_for_a_moment(Wanted::TakeLead(request));
                Ok(())
            }
            Request::TurnOff(request) => self.on_turn_off(request).await,
            Request::Apply(request) => self.on_apply(request).await,
            Request::Delete(request) => self.on_deletion(request).await,
            Request::ExitNow(request) => self.on_exit_now(request).await,
            Request::Done(request) => self.on_done(request).await,
            Request::ChangeState(request) => self.on_change_state(request).await,
            Request::ExitAll(request) => self.on_exit_all(request).await,
        }
    }

    pub(super) fn is_ready(&self) -> bool {
        self.is_ready.load(Ordering::SeqCst)
    }

    /// Runs beside the loop, and tells it when it is over. When the work breaks
    /// off, `broken` is told a while later: the loop waits for one of them.
    pub(super) fn aside(
        &self,
        broken: Report,
        work: impl Future<Output = Report> + Send + 'static,
    ) {
        let (report, clock) = (self.report.clone(), self.ctx.clock.clone());
        tokio::spawn(async move {
            let over = match tokio::spawn(work).await {
                Ok(over) => over,
                Err(error) => {
                    tracing::error!(
                        why = why(&error),
                        "work beside the loop of a user broke off"
                    );
                    clock.pause(BROKEN_WAIT).await;
                    broken
                }
            };
            // Nobody listens any more when the loop has ended.
            let _ = report.send(over);
        });
    }
}

/// When fills of the lead were counted only now, the user cannot know what is open after
/// them. So they are asked again, and an exit goes out meanwhile.
fn not_known_yet(request: Request, counted: &[String]) -> Request {
    match request {
        Request::TurnOff(request) if counted.contains(&request.setup_id) => {
            Request::TurnOff(TurnOff {
                user_knows: false,
                ..request
            })
        }
        Request::ChangeState(request) if counted.contains(&request.setup_id) => {
            let action = match request.action {
                Action::Stop { account, .. } => Action::Stop {
                    account,
                    user_knows: false,
                },
                action => action,
            };
            Request::ChangeState(ChangeState { action, ..request })
        }
        request => request,
    }
}

/// None when the feed has ended. Without one it never comes back.
async fn next(feed: &mut Option<mpsc::Receiver<FeedEvent>>) -> Option<FeedEvent> {
    match feed {
        Some(events) => events.recv().await,
        None => pending().await,
    }
}
