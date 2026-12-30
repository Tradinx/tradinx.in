//! Reads the calendar of the markets once a day, and keeps it for a start on
//! which Cirrus does not answer. Until there is a new one the last one counts, so
//! nothing waits for it.

use std::time::Duration;

use chrono::{Days, NaiveDate};
use tradinx_core::AccountId;

use super::super::login::with_login;
use super::super::special::{MarketCalendar, MarketDay};
use super::super::Ctx;
use super::lead::Waits;
use super::state::{Report, UserLoop};
use crate::store::StoreError;

/// Before it is asked for again after a failure. The calendar is one of the few
/// things that Cirrus gives only while a broker is logged in.
const ASK_AGAIN: Duration = Duration::from_secs(5 * 60);
/// So far back do prices still count, and so far ahead does it reach when Cirrus
/// does not answer for long.
const DAYS_BACK: Days = Days::new(7);
const DAYS_AHEAD: Days = Days::new(60);

/// Lives in the task of one user.
#[derive(Default)]
pub struct Reading {
    /// The steady time of the last try.
    tried_at: Option<Duration>,
    is_running: bool,
    /// The day of the one that is saved.
    read_on: Option<NaiveDate>,
}

impl UserLoop {
    /// Before anything is sent. While the database is away nothing can be sent
    /// anyway, and for anything else no exit waits.
    pub(super) async fn read_kept_calendar(&mut self) -> Result<(), StoreError> {
        let mut waits = Waits::default();
        let kept = loop {
            match self.ctx.store.calendar(&self.ctx.user).await {
                Ok(kept) => break kept,
                Err(StoreError::Unavailable) => self.wait(&mut waits).await?,
                Err(error) => {
                    tracing::error!(%error, "the kept calendar was not read");
                    break None;
                }
            }
        };
        if let Some(kept) = kept {
            self.ctx.calendar.set_days(&kept.days);
            self.calendar.read_on = Some(kept.read_on);
        }
        Ok(())
    }

    /// Goes on beside the loop.
    pub(super) fn read_calendar_when_due(&mut self) {
        let (now, today) = (self.ctx.clock.steady(), self.today());
        let is_too_early = |at: Duration| now.saturating_sub(at) < ASK_AGAIN;
        let has_it = self.calendar.read_on == Some(today);
        if has_it || self.calendar.is_running || self.calendar.tried_at.is_some_and(is_too_early) {
            return;
        }
        self.calendar.tried_at = Some(now);
        self.calendar.is_running = true;
        let ctx = self.ctx.clone();
        self.aside(Report::CalendarRead(None), async move {
            Report::CalendarRead(read(&ctx, today).await)
        });
    }

    /// None when it was not read, or not saved.
    pub(super) fn on_calendar_read(&mut self, read_on: Option<NaiveDate>) {
        self.calendar.is_running = false;
        self.calendar.read_on = read_on.or(self.calendar.read_on);
    }

    /// What a lead has filled today proves that its market is open, whatever the
    /// calendar says. A paper account trades at any hour, so it proves nothing.
    pub(super) fn prove_open(&self, account: &AccountId) {
        if self.ctx.papers.is_listed(account) {
            return;
        }
        for (instrument, at) in self.rows.filled_on(account, self.ctx.clock.now()) {
            self.ctx.calendar.prove(&instrument, at);
        }
    }
}

/// Gives the day once it is saved.
async fn read(ctx: &Ctx, today: NaiveDate) -> Option<NaiveDate> {
    let from = today.checked_sub_days(DAYS_BACK)?;
    let to = today.checked_add_days(DAYS_AHEAD)?;
    let call = |token| async move { ctx.cirrus.calendar(&token, (from, to)).await };
    let events = with_login(ctx, call).await;
    let events = events
        .inspect_err(|error| tracing::warn!(%error, "the calendar was not read"))
        .ok()?;
    let days: Vec<_> = events.iter().filter_map(MarketDay::of).collect();
    let odd = days.iter().filter(|day| day.exchanges.is_empty()).count();
    if odd > 0 || days.len() < events.len() {
        tracing::warn!(odd, "the calendar has days that say nothing about a market");
    }
    ctx.calendar.set_days(&days);
    let calendar = MarketCalendar {
        read_on: today,
        days,
    };
    let saved = ctx.store.save_calendar(&ctx.user, &calendar).await;
    saved
        .inspect_err(|error| tracing::error!(%error, "the calendar was not saved"))
        .ok()?;
    Some(today)
}
