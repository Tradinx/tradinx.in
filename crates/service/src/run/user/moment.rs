//! Requests of the user that need the orders and the positions of a lead from
//! one moment (see `begin`). Cirrus is asked for them beside the loop, again
//! and again, until they are of one moment or it takes too long.

use std::time::Duration;

use tokio::sync::oneshot;
use tradinx_core::{AccountId, LeadOrder};

use super::super::known::Nets;
use super::super::{Ctx, Timings};
use super::begin::{has_every_order, read_lead, LeadRead, Meant, NotReady, ReadPositions};
use super::state::{Report, UserLoop};
use super::taking_over::{TakeLead, TakeLeadError};
use super::turning::{TurnOn, TurnOnError};
use crate::store::StoreError;

pub(super) enum Wanted {
    TurnOn(TurnOn),
    TakeLead(TakeLead),
}

pub(super) struct Waiting {
    wanted: Wanted,
    began: Duration,
    is_reading: bool,
    read_at: Option<Duration>,
    /// Why it was not done at the last look.
    why: NotReady,
    positions: Option<ReadPositions>,
}

/// Why it is not done yet.
pub(super) enum Not<E> {
    Yet(NotReady),
    Ever(E),
    /// This loop may not write any more.
    Lost(StoreError),
}

impl<E> From<NotReady> for Not<E> {
    fn from(why: NotReady) -> Not<E> {
        Not::Yet(why)
    }
}

/// An error that says what became of a request.
pub(super) trait Reason: From<NotReady> {
    fn of_the_store(error: StoreError) -> Self;
}

impl<E: Reason> From<StoreError> for Not<E> {
    fn from(error: StoreError) -> Not<E> {
        match error {
            // Each is over with a newer look.
            StoreError::Conflict | StoreError::OldOrders => Not::Yet(NotReady::LeadIsTrading),
            StoreError::Unavailable => Not::Yet(NotReady::DatabaseAway),
            StoreError::LeaseLost => Not::Lost(error),
            error => Not::Ever(E::of_the_store(error)),
        }
    }
}

impl Wanted {
    fn setup_id(&self) -> &str {
        match self {
            Wanted::TurnOn(request) => &request.setup_id,
            Wanted::TakeLead(request) => &request.setup_id,
        }
    }

    fn is_given_up(&self) -> bool {
        match self {
            Wanted::TurnOn(request) => request.answer.is_closed(),
            Wanted::TakeLead(request) => request.answer.is_closed(),
        }
    }

    fn longest(&self, timings: &Timings) -> Duration {
        match self {
            Wanted::TurnOn(_) => timings.turn_on,
            Wanted::TakeLead(_) => timings.take_lead,
        }
    }

    fn end_late(self, why: NotReady) {
        match self {
            Wanted::TurnOn(request) => tell(request.answer, Err(why.into())),
            Wanted::TakeLead(request) => tell(request.answer, Err(why.into())),
        }
    }

    /// Only a start ends with that.
    fn end_turned_off(self) {
        if let Wanted::TurnOn(request) = self {
            tell(request.answer, Err(TurnOnError::TurnedOff));
        }
    }

    fn end_without_access(self) {
        match self {
            Wanted::TurnOn(request) => tell(request.answer, Err(TurnOnError::AccessRemoved)),
            Wanted::TakeLead(request) => tell(request.answer, Err(TakeLeadError::AccessRemoved)),
        }
    }
}

/// Gives the request back while it is not decided.
fn answered<R, T, E>(
    request: R,
    done: Result<T, Not<E>>,
    answer: impl FnOnce(R) -> oneshot::Sender<Result<T, E>>,
) -> Result<Option<(R, NotReady)>, StoreError> {
    let result = match done {
        Ok(done) => Ok(done),
        Err(Not::Ever(error)) => Err(error),
        Err(Not::Lost(error)) => return Err(error),
        Err(Not::Yet(why)) => return Ok(Some((request, why))),
    };
    tell(answer(request), result);
    Ok(None)
}

/// Nobody waits for the answer any more when this fails.
fn tell<T>(answer: oneshot::Sender<T>, result: T) {
    let _ = answer.send(result);
}

impl UserLoop {
    pub(super) fn wait_for_a_moment(&mut self, wanted: Wanted) {
        if self.is_out {
            return wanted.end_without_access();
        }
        self.waiting.push(Waiting {
            wanted,
            began: self.ctx.clock.steady(),
            is_reading: false,
            read_at: None,
            why: NotReady::OrdersNotRead,
            positions: None,
        });
        self.read_leads();
    }

    /// Without an access nothing can come any more that they wait for.
    pub(super) fn end_waiting(&mut self) {
        for row in std::mem::take(&mut self.waiting) {
            row.wanted.end_without_access();
        }
    }

    /// False when this setup is not being turned on.
    pub(super) fn end_turning_of(&mut self, setup_id: &str) -> bool {
        let is_meant = |wanted: &Wanted| match wanted {
            Wanted::TurnOn(request) => request.setup_id == setup_id,
            Wanted::TakeLead(_) => false,
        };
        let waiting = std::mem::take(&mut self.waiting).into_iter();
        let (ended, others): (Vec<_>, Vec<_>) = waiting.partition(|row| is_meant(&row.wanted));
        self.waiting = others;
        let is_one = !ended.is_empty();
        for row in ended {
            row.wanted.end_turned_off();
        }
        is_one
    }

    /// Those that wait are looked at again, until it takes too long or nobody
    /// waits for the answer any more.
    pub(super) fn go_on_waiting(&mut self) {
        let (now, timings) = (self.ctx.clock.steady(), self.ctx.timings);
        let is_late = |row: &Waiting| {
            let longest = row.wanted.longest(&timings);
            now.saturating_sub(row.began) >= longest
        };
        let waiting = std::mem::take(&mut self.waiting).into_iter();
        let waiting = waiting.filter(|row| !row.wanted.is_given_up());
        let (late, others): (Vec<_>, Vec<_>) = waiting.partition(is_late);
        self.waiting = others;
        for row in late {
            let why = match self.is_ready() {
                true => row.why,
                false => NotReady::NoFeed,
            };
            row.wanted.end_late(why);
        }
        self.read_leads();
    }

    /// Reads need time, so they run beside the loop.
    fn read_leads(&mut self) {
        if !self.is_ready() {
            return;
        }
        let (now, every) = (self.ctx.clock.steady(), self.ctx.timings.read_every);
        let mut ids = Vec::new();
        for row in &mut self.waiting {
            let is_early = |at: Duration| now.saturating_sub(at) < every;
            if !row.is_reading && !row.read_at.is_some_and(is_early) {
                (row.is_reading, row.read_at) = (true, Some(now));
                ids.push(row.wanted.setup_id().to_string());
            }
        }
        for setup_id in ids {
            let ctx = self.ctx.clone();
            let nothing = Report::LeadRead(setup_id.clone(), Box::default());
            self.aside(nothing, async move {
                let read = read_setup(&ctx, &setup_id).await;
                Report::LeadRead(setup_id, Box::new(read))
            });
        }
    }

    pub(super) async fn on_lead_read(
        &mut self,
        setup_id: &str,
        read: LeadRead,
    ) -> Result<(), StoreError> {
        let waiting = std::mem::take(&mut self.waiting);
        let (now, others): (Vec<_>, Vec<_>) = waiting
            .into_iter()
            .partition(|row| row.wanted.setup_id() == setup_id);
        self.waiting = others;
        for row in now {
            self.try_one(row, &read).await?;
        }
        Ok(())
    }

    async fn try_one(&mut self, row: Waiting, read: &LeadRead) -> Result<(), StoreError> {
        let mut positions = row.positions;
        let left = match row.wanted {
            Wanted::TurnOn(request) => {
                let done = self.turn_on(&request, read, &mut positions).await;
                let left = answered(request, done, |request| request.answer)?;
                left.map(|(request, why)| (Wanted::TurnOn(request), why))
            }
            Wanted::TakeLead(request) => {
                let done = self.take_lead(&request, read, &mut positions).await;
                let left = answered(request, done, |request| request.answer)?;
                left.map(|(request, why)| (Wanted::TakeLead(request), why))
            }
        };
        let Some((wanted, why)) = left else {
            return Ok(());
        };
        tracing::info!(
            setup = wanted.setup_id(),
            ?why,
            "a request waits for the lead"
        );
        self.waiting.push(Waiting {
            wanted,
            is_reading: false,
            why,
            positions,
            ..row
        });
        Ok(())
    }

    /// All orders of the lead and its open positions that are `meant`, both of one
    /// moment. Positions that are too new for the order book are `kept` for the
    /// next look.
    pub(super) fn one_moment(
        &mut self,
        lead: &AccountId,
        read: &LeadRead,
        kept: &mut Option<ReadPositions>,
        meant: &Meant,
    ) -> Result<(Vec<LeadOrder>, Nets), NotReady> {
        self.hear_of(lead)?;
        let orders = self.orders_to_begin(lead, read, meant)?;
        let positions = self.positions_to_keep(lead, kept.take(), read, meant)?;
        if !has_every_order(&positions, lead, read) {
            *kept = Some(positions);
            return Err(self.why_not_every_order(lead, meant));
        }
        Ok((orders, positions.into_nets()))
    }
}

async fn read_setup(ctx: &Ctx, setup_id: &str) -> LeadRead {
    match ctx.store.setup(&ctx.user, setup_id).await {
        Ok(Some(setup)) => read_lead(ctx, &setup.lead).await,
        // Whoever has asked finds out.
        Ok(None) => LeadRead::of_no_setup(),
        Err(_) => LeadRead::default(),
    }
}
