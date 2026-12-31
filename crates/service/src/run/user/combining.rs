//! Fills of a lead that wait a moment for others, so that all of them are copied with one
//! order.
//!
//! Nothing of this is saved. The whole order book that comes after a start has the fills
//! that were waiting here, and nobody has counted them yet.

use std::time::Duration;

use tradinx_core::{LeadOrder, Seen, Setup};

use super::state::UserLoop;
use crate::clock::Clock;
use crate::store::StoreError;

/// How the orders of a lead came.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) enum Came {
    /// Alone, as it changed.
    Live,
    /// All of the day.
    Book,
    /// All of the day, and each fill in it was heard before.
    KnownBook,
}

/// The orders of one setup. Those of one position are all on the same side, so it does
/// not matter that they are counted later than they came.
pub(super) struct Waiting {
    setup: Setup,
    /// By the steady clock.
    due: Duration,
    /// In the order in which they first filled.
    orders: Vec<LeadOrder>,
}

/// What an update of an order changes in what waits.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Change {
    /// It waits with the others.
    Waits,
    /// It is older than what waits, or the same.
    Nothing,
    /// It must not be counted together with what waits.
    Parts,
}

impl Waiting {
    fn change(&self, order: &LeadOrder) -> Change {
        let same = |row: &&LeadOrder| row.order_id == order.order_id;
        if let Some(known) = self.orders.iter().find(same) {
            let pairs = known_of(known).into_iter().zip(known_of(order));
            let (mut has_more, mut has_less) = (false, false);
            for (before, now) in pairs {
                has_more |= now > before;
                has_less |= now < before;
            }
            return match (has_more, has_less) {
                (true, true) => Change::Parts,
                (true, false) => Change::Waits,
                (false, _) => Change::Nothing,
            };
        }
        let is_against = |row: &LeadOrder| row.key == order.key && row.side != order.side;
        match self.orders.iter().any(is_against) {
            true => Change::Parts,
            false => Change::Waits,
        }
    }

    /// The time goes on from the first fill, so that nothing waits any longer.
    fn with(self, order: &LeadOrder) -> Waiting {
        let is_there = self.orders.iter().any(|row| row.order_id == order.order_id);
        let known = self.orders.into_iter();
        let known = known.map(|row| match row.order_id == order.order_id {
            true => order.clone(),
            false => row,
        });
        Waiting {
            orders: known.chain((!is_there).then(|| order.clone())).collect(),
            ..self
        }
    }
}

/// What an update can tell of an order. Brokers send old states again, and can forget in
/// their last word what has filled.
fn known_of(order: &LeadOrder) -> [i64; 3] {
    [
        order.filled_units,
        order.state.is_final().into(),
        order.average_price.is_some().into(),
    ]
}

impl UserLoop {
    /// Counts orders of the lead. When the user wants orders combined, those that have
    /// filled wait here first.
    pub(super) async fn count_or_wait(
        &mut self,
        setup: &Setup,
        orders: &[LeadOrder],
        came: Came,
    ) -> Result<(), StoreError> {
        let time = setup.combine_time().and_then(|time| time.to_std().ok());
        let is_waiting = self.combining.contains_key(&setup.id);
        match (came, time) {
            (Came::Live, Some(time)) => self.wait_for_more(setup, orders, time).await,
            // What is new in it waits already. One that fails needs the book.
            (Came::KnownBook, _) if is_waiting && !self.failing.contains_key(&setup.id) => Ok(()),
            _ => {
                self.count_waiting(&setup.id).await?;
                let seen = match came {
                    Came::Live => Seen::Live,
                    Came::Book | Came::KnownBook => Seen::AfterReconnect,
                };
                self.count_in(setup, orders, seen).await
            }
        }
    }

    async fn wait_for_more(
        &mut self,
        setup: &Setup,
        orders: &[LeadOrder],
        time: Duration,
    ) -> Result<(), StoreError> {
        for order in orders {
            // So that it is known when they are counted.
            self.tick_of(order);
            let waiting = self.combining.get(&setup.id);
            match waiting.map_or(Change::Waits, |waiting| waiting.change(order)) {
                Change::Nothing => continue,
                Change::Parts => self.count_waiting(&setup.id).await?,
                Change::Waits => {}
            }
            if order.order_id.is_none() || order.filled_units <= 0 {
                let one = std::slice::from_ref(order);
                self.count_in(setup, one, Seen::Live).await?;
                continue;
            }
            let due = self.ctx.clock.steady() + time;
            let waiting = self.combining.remove(&setup.id);
            let waiting = waiting.unwrap_or_else(|| Waiting {
                setup: setup.clone(),
                due,
                orders: Vec::new(),
            });
            self.combining.insert(setup.id.clone(), waiting.with(order));
        }
        Ok(())
    }

    /// What waits for this setup is counted now.
    async fn count_waiting(&mut self, setup_id: &str) -> Result<(), StoreError> {
        match self.combining.remove(setup_id) {
            Some(Waiting { setup, orders, .. }) => self.count_in(&setup, &orders, Seen::Live).await,
            None => Ok(()),
        }
    }

    /// The same for every setup. What the lead has done comes before what the user asks
    /// for now: a setup that was turned off would not exit any more. Gives the setups for
    /// which something has waited.
    pub(super) async fn count_all_waiting(&mut self) -> Result<Vec<String>, StoreError> {
        let all: Vec<String> = self.combining.keys().cloned().collect();
        for setup_id in &all {
            self.count_waiting(setup_id).await?;
        }
        Ok(all)
    }

    pub(super) async fn count_combined(&mut self) -> Result<(), StoreError> {
        let now = self.ctx.clock.steady();
        let due = self.combining.iter().filter(|(_, row)| row.due <= now);
        let due: Vec<String> = due.map(|(id, _)| id.clone()).collect();
        for setup_id in due {
            self.count_waiting(&setup_id).await?;
        }
        Ok(())
    }

    /// The next time at which something has waited long enough.
    pub(super) fn combined_at(&self) -> Option<Duration> {
        self.combining.values().map(|row| row.due).min()
    }
}

/// Never comes when nothing waits.
pub(super) async fn until(clock: &Clock, at: Option<Duration>) {
    match at {
        Some(at) => clock.pause(at.saturating_sub(clock.steady())).await,
        None => std::future::pending().await,
    }
}
