//! A book with its unfinished copies, and the checks that always hold.

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use rust_decimal::Decimal;
use tradinx_core::{
    is_within_maximum, AccountId, Book, Copy, CopyKind, CopyState, Follower, FollowerState,
    LeadOrder, PositionKey, Setup, SetupState, Size, SkipReason, Step,
};

use crate::common::*;
use crate::events::{Event, Tenths, FULL, INSTRUMENTS};
use crate::model::Model;

/// The book and the copies that are not finished, like in the service.
pub struct World {
    pub setup: Setup,
    pub book: Book,
    model: Model,
    pub queue: Vec<Copy>,
    ids: BTreeSet<String>,
    /// Units of all entries, sent or skipped, per follower and lead order.
    entered: BTreeMap<(AccountId, String), i64>,
    /// Followers and keys that may hold units after the lead went flat, until
    /// the next lead fill of the key: the last exit did not fill completely, or
    /// copying was off during the last fill.
    excused: BTreeSet<(AccountId, PositionKey)>,
    /// Followers with an exit that did not fill completely, at any time.
    refused: BTreeSet<AccountId>,
}

pub type Checked = Result<(), TestCaseError>;

impl World {
    /// `nets` is what the lead held before the start, in lots of `lot` units.
    pub fn new(setup: Setup, nets: [i64; 2], lot: i64) -> World {
        let lots: Vec<_> = INSTRUMENTS.map(key).into_iter().zip(nets).collect();
        let units = lots.iter().map(|(key, net)| (key.clone(), net * lot));
        let positions: Vec<_> = units.collect();
        World {
            setup,
            book: Book::begin("S1", &[], &positions),
            model: Model::new(&lots, lot),
            queue: Vec::new(),
            ids: BTreeSet::new(),
            entered: BTreeMap::new(),
            excused: BTreeSet::new(),
            refused: BTreeSet::new(),
        }
    }

    /// Changes the states. A follower that copies no more loses its waiting
    /// entries: the one that was sent keeps what filled, the ones behind an exit
    /// were not sent yet.
    pub fn turn(&mut self, event: &Event) -> Checked {
        if let Some(state) = &event.setup_turn {
            self.setup.state = state.clone();
        }
        if let Some((i, state)) = &event.turn {
            if let Some(follower) = self.setup.followers.get_mut(*i) {
                follower.state = state.clone();
            }
        }
        let idle = self.followers().into_iter().filter(|(_, is_idle)| *is_idle);
        for (account, _) in idle {
            let is_entry = |copy: &Copy| {
                copy.follower == account && matches!(copy.kind, CopyKind::Entry { .. })
            };
            while let Some(place) = self.queue.iter().position(is_entry) {
                let key = &self.queue[place].key;
                let mut earlier = self.queue[..place].iter();
                let is_behind = earlier.any(|copy| copy.follower == account && copy.key == *key);
                if is_behind {
                    self.finish(place, 0)?;
                } else {
                    self.send(place, event.filled)?;
                }
            }
        }
        Ok(())
    }

    /// Each follower, and if it is stopped or the setup is off.
    fn followers(&self) -> Vec<(AccountId, bool)> {
        let is_off = self.setup.state == SetupState::Off;
        let followers = self.setup.followers.iter().map(|follower| {
            let is_stopped = follower.state == FollowerState::Stopped;
            (follower.account.clone(), is_stopped || is_off)
        });
        followers.collect()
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

    /// An entry is skipped for the maximum exactly when it does not fit. What a
    /// full exit takes out does not count, and nor do entries it ends.
    fn check_room(&self, copy: &Copy) -> Checked {
        let is_skipped = copy.reason == Some(SkipReason::MaxLots);
        let is_entry = matches!(copy.kind, CopyKind::Entry { .. });
        if !is_entry || !(is_skipped || copy.reason.is_none()) {
            return Ok(());
        }
        let is_leaving = |key: &PositionKey, side: i64| {
            let id = (copy.follower.clone(), key.clone());
            *key == copy.key && self.model.is_leaving(&id, side)
        };
        let rows = self.book.held.iter();
        let rows = rows.filter(|row| row.account == copy.follower);
        let rows = rows.filter(|row| !is_leaving(&row.key, row.units.signum()));
        let held: i64 = rows.map(|row| row.units.abs() / row.lot_size).sum();
        let queue = self.queue.iter().filter(|row| {
            let is_ended = row.side != copy.side && is_leaving(&row.key, row.side.sign());
            row.follower == copy.follower && !is_ended
        });
        let waiting: i64 = queue.map(|row| row.units / row.lot_size).sum();
        let mut followers = self.setup.followers.iter();
        let follower = followers.find(|f| f.account == copy.follower).unwrap();
        let lots = held + waiting + copy.units / copy.lot_size;
        let is_over = lots > i64::from(follower.max_lots);
        prop_assert_eq!(is_skipped, is_over, "{} would make {} lots", copy.id, lots);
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
        let followers = self.followers();
        self.model.take(update, &followers, &step.copies)?;
        for copy in &step.copies {
            self.check_room(copy)?;
        }
        if step.fill.is_some() {
            for (account, is_idle) in followers {
                let id = (account, update.key.clone());
                if is_idle {
                    self.excused.insert(id);
                } else {
                    self.excused.remove(&id);
                }
            }
        }
        self.book = step.book;
        let pending = |copy: &Copy| copy.state == CopyState::Pending;
        self.queue.extend(step.copies.into_iter().filter(pending));
        self.model.compare(&self.book)
    }

    /// Settles the oldest copy of the same follower and key as copy `pick`.
    pub fn settle(&mut self, pick: usize, tenths: Tenths) -> Checked {
        if self.queue.is_empty() {
            return Ok(());
        }
        let picked = &self.queue[pick % self.queue.len()];
        let is_same = |copy: &Copy| copy.follower == picked.follower && copy.key == picked.key;
        let first = self.queue.iter().position(is_same).unwrap();
        self.send(first, tenths)
    }

    /// Sends the copy at this place in the queue. An entry that does not fit
    /// the maximum any more is dropped.
    fn send(&mut self, place: usize, tenths: Tenths) -> Checked {
        let copy = &self.queue[place];
        if matches!(copy.kind, CopyKind::Exit { .. }) {
            return self.finish(place, tenths.exit);
        }
        if self.is_within_maximum(copy) {
            return self.finish(place, tenths.entry);
        }
        // Only an exit that did not fill can take the room of an entry.
        let is_explained = self.refused.contains(&copy.follower);
        prop_assert!(is_explained, "dropped {}", copy.id);
        self.finish(place, 0)
    }

    /// Ends the copy at this place in the queue, with this much of it filled.
    fn finish(&mut self, place: usize, tenths: i64) -> Checked {
        let copy = self.queue.remove(place);
        let before = held(&self.book, &copy.follower.0, &copy.key);
        let is_exit = matches!(copy.kind, CopyKind::Exit { .. });
        let (book, sent, units) = settle_part(&self.book, &copy, tenths);
        self.book = book;
        if is_exit {
            let after = held(&self.book, &copy.follower.0, &copy.key);
            prop_assert!(units >= 0 && units <= before.abs());
            prop_assert_eq!(after, before - before.signum() * units);
            self.model.settle_exit(&copy, sent, units)?;
            if units < sent {
                self.refused.insert(copy.follower.clone());
                self.excused.insert((copy.follower, copy.key));
            }
        } else {
            self.model.settle_entry(&copy, units);
        }
        self.model.compare(&self.book)
    }

    fn is_within_maximum(&self, entry: &Copy) -> bool {
        let mut followers = self.setup.followers.iter();
        let follower = followers.find(|f| f.account == entry.follower).unwrap();
        is_within_maximum(&self.book, entry, follower.max_lots)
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

    /// A follower holds nothing on a side where the lead holds nothing.
    pub fn check_flat(&self) -> Checked {
        let followers = self.followers();
        for id in self.settled() {
            let is_idle = followers.contains(&(id.0.clone(), true));
            let units = held(&self.book, &id.0 .0, &id.1);
            let is_left = units.signum() != net(&self.book, &id.1).signum();
            let is_kept = is_idle || self.excused.contains(&id);
            prop_assert!(!is_left || units == 0 || is_kept, "holds {units}");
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
        world.turn(event)?;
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
