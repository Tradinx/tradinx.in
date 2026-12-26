//! A book with its unfinished copies, and the checks that always hold.

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use rust_decimal::Decimal;
use tradinx_core::{
    AccountId, Book, Copy, CopyKind, CopyState, Follower, FollowerState, Held, LeadOrder,
    PositionKey, Setup, SetupState, Size, Step,
};

use crate::common::*;
use crate::events::{Event, Tenths, FULL, INSTRUMENTS};

/// Held units minus the shares: below 0 when the follower is ahead.
pub fn owed(row: &Held) -> Decimal {
    let shares: Decimal = row.shares.iter().map(|(_, units)| *units).sum();
    Decimal::from(row.units.abs()) - shares
}

/// The book and the copies that are not finished, like in the service.
pub struct World {
    pub setup: Setup,
    pub book: Book,
    pub queue: Vec<Copy>,
    ids: BTreeSet<String>,
    /// Units of all entries, sent or skipped, per follower and lead order.
    entered: BTreeMap<(AccountId, String), i64>,
    /// Units of the entries that filled, per follower and lead order.
    pub filled: Vec<(AccountId, String, i64)>,
    /// Followers and keys whose last exit did not fill completely.
    pub unfilled: BTreeSet<(AccountId, PositionKey)>,
    /// Followers that were stopped, or their setup off, at some time.
    stopped: BTreeSet<AccountId>,
}

pub type Checked = Result<(), TestCaseError>;

impl World {
    pub fn new(setup: Setup, nets: &[i64]) -> World {
        let positions: Vec<_> = INSTRUMENTS
            .map(key)
            .into_iter()
            .zip(nets.to_vec())
            .collect();
        World {
            setup,
            book: Book::begin("S1", &[], &positions),
            queue: Vec::new(),
            ids: BTreeSet::new(),
            entered: BTreeMap::new(),
            filled: Vec::new(),
            unfilled: BTreeSet::new(),
            stopped: BTreeSet::new(),
        }
    }

    pub fn turn(&mut self, event: &Event) {
        if let Some(state) = &event.setup_turn {
            self.setup.state = state.clone();
        }
        if let Some((i, state)) = &event.turn {
            if let Some(follower) = self.setup.followers.get_mut(*i) {
                follower.state = state.clone();
            }
        }
        let followers = self.setup.followers.iter();
        let idle = followers.filter(|follower| self.is_idle(&follower.account));
        let idle: Vec<_> = idle.map(|follower| follower.account.clone()).collect();
        self.stopped.extend(idle);
    }

    /// True while the follower is stopped or the setup is off.
    pub fn is_idle(&self, account: &AccountId) -> bool {
        let mut followers = self.setup.followers.iter();
        let is_stopped = followers.any(|follower| {
            follower.account == *account && follower.state == FollowerState::Stopped
        });
        is_stopped || self.setup.state == SetupState::Off
    }

    /// An entry never passes the follower's size, over the whole order and for
    /// the units this fill opened.
    fn check_entry(&mut self, step: &Step, copy: &Copy) -> Checked {
        let id = (copy.follower.clone(), copy.lead_order_id.clone());
        let total = self.entered.entry(id).or_default();
        *total += copy.units;
        let mut orders = step.book.lead_orders.iter();
        let order = orders.find(|(id, _)| *id == copy.lead_order_id).unwrap();
        let opened = Decimal::from(order.1.opened_units);
        let now = Decimal::from(step.fill.as_ref().map_or(0, |fill| fill.opens));
        let mut followers = self.setup.followers.iter();
        let follower = followers.find(|f| f.account == copy.follower).unwrap();
        let lot = Decimal::from(copy.lot_size);
        let (most, most_now) = match follower.size {
            Size::Multiplier(size) => (size * opened, (size * now / lot).ceil() * lot),
            Size::FixedLots(lots) => (Decimal::from(lots) * lot, Decimal::from(lots) * lot),
        };
        prop_assert!(Decimal::from(*total) <= most, "{total} of {most}");
        prop_assert!(Decimal::from(copy.units) <= most_now, "over {most_now}");
        Ok(())
    }

    pub fn take(&mut self, update: &LeadOrder) -> Checked {
        let step = step(&self.book, &self.setup, update);
        for copy in &step.copies {
            prop_assert!(self.ids.insert(copy.id.clone()), "twice: {}", copy.id);
            if matches!(copy.kind, CopyKind::Entry { .. }) {
                self.check_entry(&step, copy)?;
            }
        }
        self.book = step.book;
        let pending = |copy: &Copy| copy.state == CopyState::Pending;
        self.queue.extend(step.copies.into_iter().filter(pending));
        self.check_layers()
    }

    /// Settles the oldest copy of the same follower and key as copy `pick`.
    pub fn settle(&mut self, pick: usize, tenths: Tenths) -> Checked {
        if self.queue.is_empty() {
            return Ok(());
        }
        let picked = &self.queue[pick % self.queue.len()];
        let is_same = |copy: &Copy| copy.follower == picked.follower && copy.key == picked.key;
        let first = self.queue.iter().position(is_same).unwrap();
        let copy = self.queue.remove(first);
        let before = held(&self.book, &copy.follower.0, &copy.key);
        let is_exit = matches!(copy.kind, CopyKind::Exit { .. });
        let tenths = if is_exit { tenths.exit } else { tenths.entry };
        let (book, sent, units) = settle_part(&self.book, &copy, tenths);
        self.book = book;
        if is_exit {
            let after = held(&self.book, &copy.follower.0, &copy.key);
            prop_assert!(units >= 0 && units <= before.abs());
            prop_assert_eq!(after, before - before.signum() * units);
            let id = (copy.follower, copy.key);
            if units < sent {
                self.unfilled.insert(id);
            } else if sent > 0 {
                self.unfilled.remove(&id);
            }
        } else {
            self.filled.push((copy.follower, copy.lead_order_id, units));
        }
        self.check_owed()
    }

    pub fn settle_after(&mut self, event: &Event) -> Checked {
        for pick in &event.settles {
            self.settle(*pick, event.filled)?;
        }
        while event.settles_all && !self.queue.is_empty() {
            self.settle(0, event.filled)?;
        }
        Ok(())
    }

    fn is_settled(&self, follower: &Follower, key: &PositionKey) -> bool {
        let is_open = |copy: &Copy| copy.follower == follower.account && copy.key == *key;
        !self.queue.iter().any(is_open)
    }

    /// Followers and keys without open copies.
    pub fn settled(&self) -> Vec<(AccountId, PositionKey)> {
        let mut rows = Vec::new();
        for follower in &self.setup.followers {
            for key in INSTRUMENTS.map(key) {
                if self.is_settled(follower, &key) {
                    rows.push((follower.account.clone(), key));
                }
            }
        }
        rows
    }

    pub fn check_flat(&self) -> Checked {
        for id in self.settled() {
            let units = held(&self.book, &id.0 .0, &id.1);
            // A stopped follower, or one whose exit was refused, keeps units.
            let is_kept = self.stopped.contains(&id.0) || self.unfilled.contains(&id);
            let is_flat = net(&self.book, &id.1) == 0;
            prop_assert!(!is_flat || units == 0 || is_kept, "holds {units}");
        }
        Ok(())
    }

    /// The layers of a key always add up to the lead's net.
    fn check_layers(&self) -> Checked {
        for key in INSTRUMENTS.map(key) {
            let layers = self.book.lead_layers.iter();
            let layers: Vec<_> = layers.filter(|layer| layer.key == key).collect();
            prop_assert!(layers.iter().all(|layer| layer.units > 0));
            let units: i64 = layers.iter().map(|layer| layer.units).sum();
            prop_assert_eq!(units, net(&self.book, &key).abs());
            let ids: BTreeSet<_> = layers.iter().map(|layer| &layer.order_id).collect();
            prop_assert_eq!(ids.len(), layers.len());
        }
        Ok(())
    }

    /// Less than one lot is owed, unless an exit was refused or filled in part.
    fn check_owed(&self) -> Checked {
        for row in &self.book.held {
            let id = (row.account.clone(), row.key.clone());
            let owed = owed(row).round_dp(9);
            let is_close = owed < Decimal::from(row.lot_size);
            prop_assert!(is_close || self.unfilled.contains(&id), "owes {owed}");
        }
        Ok(())
    }

    pub fn check_maximum(&self) -> Checked {
        for follower in &self.setup.followers {
            let rows = self.book.held.iter();
            let lots: i64 = rows
                .filter(|row| row.account == follower.account)
                .map(|row| row.units.abs() / row.lot_size)
                .sum();
            prop_assert!(lots <= i64::from(follower.max_lots), "{lots} lots");
        }
        Ok(())
    }
}

/// Plays all updates and calls `check` after each one.
pub fn play(
    world: &mut World,
    updates: &[(LeadOrder, Event)],
    check: fn(&World) -> Checked,
) -> Checked {
    for (update, event) in updates {
        world.turn(event);
        world.take(update)?;
        if event.is_repeated {
            world.take(update)?;
        }
        check(world)?;
        world.settle_after(event)?;
        check(world)?;
    }
    while !world.queue.is_empty() {
        world.settle(0, FULL)?;
        check(world)?;
    }
    Ok(())
}
