//! A second version of the exit rules, written another way. The lead is a list
//! of single lots, each with the order that opened it, and everything counts
//! in lots. It never calls the rules it checks.

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use tradinx_core::{AccountId, Book, CatchUp, Copy, CopyKind, LeadOrder, PositionKey, Share, Side};

use crate::world::Checked;

/// Decimals that count when shares are compared or rounded to lots.
const DECIMALS: u32 = 9;

type Id = (AccountId, PositionKey);

/// The lead's lots of one key, oldest first. `side` is 1 for long, -1 for short.
#[derive(Clone, Default)]
struct Lead {
    side: i64,
    lots: Vec<String>,
}

impl Lead {
    fn count(&self, order: &str) -> i64 {
        self.lots.iter().filter(|lot| *lot == order).count() as i64
    }

    /// The side it holds, 0 for none.
    fn held_side(&self) -> i64 {
        if self.lots.is_empty() {
            0
        } else {
            self.side
        }
    }

    /// Adds one lot of an order, or closes the last one.
    fn trade(&mut self, order: &str, side: i64) {
        if self.held_side() == -side {
            self.lots.pop();
            return;
        }
        self.side = side;
        let last = self.lots.iter().rposition(|lot| lot == order);
        let place = last.map_or(self.lots.len(), |last| last + 1);
        self.lots.insert(place, order.to_string());
    }
}

/// What one update means for a follower's exit.
#[derive(Clone)]
struct Close {
    order: String,
    /// The side that is closed, 1 for long.
    side: i64,
    /// Lots closed and lots before, per lead order.
    taken: BTreeMap<String, (i64, i64)>,
    is_full: bool,
}

#[derive(Clone, Default)]
struct Row {
    /// Below 0 for short.
    lots: i64,
    /// Those of them that were due at the end of a lead order and are not sold.
    /// They count as gone for everything else.
    due: i64,
    shares: BTreeMap<String, Decimal>,
    /// Lead orders that took from a share.
    took: BTreeSet<String>,
    /// Lead orders that led to an exit.
    exited: BTreeSet<String>,
}

impl Row {
    fn take(&mut self, close: &Close) {
        // Lots of the other side were entered after the lead had left this one.
        // Then only what it closed of their own orders counts.
        let has_turned = self.lots.signum() == -close.side;
        let before = self.shares.clone();
        if close.is_full && !has_turned {
            self.shares.clear();
        }
        for (order, (closed, lots)) in &close.taken {
            if let Some(share) = self.shares.remove(order) {
                if closed < lots {
                    let left = share - share * Decimal::from(*closed) / Decimal::from(*lots);
                    self.shares.insert(order.clone(), left);
                }
            }
        }
        if self.shares != before {
            self.took.insert(close.order.clone());
        }
    }

    fn owed(&self) -> Decimal {
        let shares: Decimal = self.shares.values().sum();
        (Decimal::from(self.lots.abs() - self.due) - shares).round_dp(DECIMALS)
    }

    /// So many lots go, first those that are due.
    fn close(&mut self, lots: i64) {
        self.lots -= self.lots.signum() * lots;
        self.due = (self.due - lots).max(0);
    }

    /// Lots to exit, after the close was taken from the shares. Without those
    /// that were due before.
    fn exit(&mut self, close: &Close, is_done: bool) -> i64 {
        let owed = self.owed();
        let is_first = self.took.contains(&close.order) && !self.exited.contains(&close.order);
        if is_done && is_first && owed > Decimal::ZERO && owed < Decimal::ONE {
            self.due += 1;
            return 1;
        }
        let most = self.lots.abs() - self.due;
        owed.floor().to_i64().unwrap().clamp(0, most)
    }
}

#[derive(Clone)]
pub struct Model {
    lot: i64,
    leads: BTreeMap<PositionKey, Lead>,
    seen: BTreeMap<String, i64>,
    done: BTreeSet<String>,
    /// Lead orders that have closed something of the lead.
    closing: BTreeSet<String>,
    rows: BTreeMap<Id, Row>,
    /// Exits that are not settled, by copy ID.
    open: BTreeMap<String, (Id, Close)>,
    /// Every entry, by copy ID, as if all of it had filled when it was given.
    entries: BTreeMap<String, Entry>,
}

/// One entry on its own, with nothing else held.
#[derive(Clone)]
struct Entry {
    id: Id,
    order: String,
    /// What the follower should still hold of one lot.
    of_one_lot: Decimal,
    /// The exits that were given after it.
    exits: BTreeSet<String>,
}

impl Entry {
    fn take(&mut self, close: &Close) {
        if let Some((closed, lots)) = close.taken.get(&self.order) {
            self.of_one_lot -= self.of_one_lot * Decimal::from(*closed) / Decimal::from(*lots);
        }
    }
}

/// One update as the model sees it.
struct Change {
    close: Close,
    has_filled: bool,
    /// Also true when only lots from before the start were closed.
    has_closed: bool,
    is_ending: bool,
    /// The lead's side before and after it.
    lead_before: i64,
    lead: i64,
}

impl Model {
    pub fn new(nets: &[(PositionKey, i64)], lot: i64) -> Model {
        let lead = |net: i64| Lead {
            side: net.signum(),
            lots: vec![String::new(); net.unsigned_abs() as usize],
        };
        let leads = nets.iter().map(|(key, net)| (key.clone(), lead(*net)));
        Model {
            lot,
            leads: leads.collect(),
            seen: BTreeMap::new(),
            done: BTreeSet::new(),
            closing: BTreeSet::new(),
            rows: BTreeMap::new(),
            open: BTreeMap::new(),
            entries: BTreeMap::new(),
        }
    }

    /// Counts an update of the lead and checks each follower's exit for it.
    /// `followers` says for each one if copying is off for it.
    pub fn take(
        &mut self,
        update: &LeadOrder,
        followers: &[(AccountId, bool)],
        copies: &[Copy],
    ) -> Checked {
        let change = self.change(update);
        let is_exit = |copy: &&Copy| matches!(copy.kind, CopyKind::Exit { .. });
        let exits: Vec<_> = copies.iter().filter(is_exit).collect();
        for (account, is_idle) in followers {
            let mut own = exits.iter().filter(|copy| copy.follower == *account);
            let id = (account.clone(), update.key.clone());
            let exit = own.next();
            prop_assert!(own.next().is_none(), "two exits for one update");
            match exit {
                Some(copy) => self.check_exit(&id, copy, &change, *is_idle)?,
                None => self.check_no_exit(&id, &change, *is_idle)?,
            }
            let entries = self.entries.values_mut().filter(|entry| entry.id == id);
            for entry in entries {
                match exit {
                    Some(copy) => drop(entry.exits.insert(copy.id.clone())),
                    None => entry.take(&change.close),
                }
            }
        }
        let is_entry = |copy: &&Copy| matches!(copy.kind, CopyKind::Entry { .. });
        for copy in copies.iter().filter(is_entry) {
            let entry = Entry {
                id: (copy.follower.clone(), copy.key.clone()),
                order: copy.lead_order_id.clone(),
                of_one_lot: Decimal::ONE,
                exits: BTreeSet::new(),
            };
            self.entries.insert(copy.id.clone(), entry);
        }
        Ok(())
    }

    /// Units of an entry that had ended. What they close of the other side does
    /// not count for the shares.
    pub fn fill_late(&mut self, copy: &Copy, filled: i64) {
        let entry = &self.entries[&copy.id];
        let row = self.rows.entry(entry.id.clone()).or_default();
        let (side, lots) = (copy.side.sign(), filled / self.lot);
        let against = match row.lots.signum() == -side {
            true => lots.min(row.lots.abs()),
            false => 0,
        };
        if against > 0 && against == row.lots.abs() {
            row.shares.clear();
        }
        row.close(against);
        row.lots += side * (lots - against);
        let share = entry.of_one_lot * Decimal::from(lots - against);
        if share > Decimal::ZERO {
            *row.shares.entry(entry.order.clone()).or_default() += share;
        }
    }

    /// Checks what is owed after a late fill, or after the exit that it waited
    /// for.
    pub fn check_catch_up(&mut self, id: &Id, is_idle: bool, answer: &CatchUp) -> Checked {
        let row = self.rows.get(id);
        let (side, owed) = row.map_or((0, Decimal::ZERO), |row| {
            (row.lots.signum(), row.owed() + Decimal::from(row.due))
        });
        let is_later = self.is_leaving(id, side);
        let is_full = self.leads[&id.1].held_side() != side;
        let has_lot = row.is_some_and(|row| row.due > 0);
        let is_due = is_full || has_lot || owed >= Decimal::ONE;
        match answer {
            CatchUp::Later => prop_assert!(side != 0 && !is_idle && is_later),
            CatchUp::Nothing => {
                prop_assert!(side == 0 || is_idle || !is_later && !is_due, "owes {owed}");
            }
            CatchUp::Exit(due) => {
                prop_assert!(side != 0 && !is_idle && !is_later && is_due, "owes {owed}");
                let copy = &due.1;
                prop_assert_eq!(copy.side, if side > 0 { Side::Sell } else { Side::Buy });
                let close = Close {
                    order: String::new(),
                    side,
                    taken: BTreeMap::new(),
                    is_full,
                };
                self.open.insert(copy.id.clone(), (id.clone(), close));
            }
        }
        Ok(())
    }

    fn change(&mut self, update: &LeadOrder) -> Change {
        let order = update.order_id.clone().unwrap();
        let seen = self.seen.entry(order.clone()).or_default();
        let new = (update.filled_units / self.lot - *seen).max(0);
        *seen += new;
        let lead = self.leads.entry(update.key.clone()).or_default();
        let before = lead.clone();
        for _ in 0..new {
            lead.trade(&order, update.side.sign());
        }
        let is_against = before.held_side() == -update.side.sign();
        let orders: BTreeSet<_> = before.lots.iter().filter(|lot| !lot.is_empty()).collect();
        let is_side_over = lead.held_side() != before.held_side();
        let taken = orders.into_iter().filter_map(|order| {
            let (then, now) = (before.count(order), lead.count(order));
            let left = if is_side_over { 0 } else { now };
            (is_against && left < then).then(|| (order.clone(), (then - left, then)))
        });
        let side = -update.side.sign();
        let has_closed = new > 0 && is_against;
        if has_closed {
            self.closing.insert(order.clone());
        }
        Change {
            close: Close {
                order: order.clone(),
                side,
                taken: taken.collect(),
                is_full: lead.held_side() != side,
            },
            has_filled: new > 0,
            has_closed,
            is_ending: update.state.is_final() && self.done.insert(order),
            lead_before: before.held_side(),
            lead: lead.held_side(),
        }
    }

    /// True while a full exit from `side` is not settled.
    pub fn is_leaving(&self, id: &Id, side: i64) -> bool {
        let mut open = self.open.values();
        open.any(|(open, close)| open == id && close.is_full && close.side == side)
    }

    /// True when the follower holds a side where the lead has nothing, or had
    /// nothing before the fill, and no full exit is on its way.
    fn is_left_behind(&self, id: &Id, change: &Change) -> bool {
        let held = self.rows.get(id).map_or(0, |row| row.lots.signum());
        let is_left = held != change.lead || held != change.lead_before;
        change.has_filled && held != 0 && is_left && !self.is_leaving(id, held)
    }

    fn check_exit(&mut self, id: &Id, copy: &Copy, change: &Change, is_idle: bool) -> Checked {
        let CopyKind::Exit { share } = &copy.kind else {
            return Ok(());
        };
        prop_assert!(!is_idle, "an exit while copying is off");
        let side = -copy.side.sign();
        let held = self.rows.get(id).map_or(0, |row| row.lots.signum());
        let is_left_behind = self.is_left_behind(id, change);
        let expected = if is_left_behind {
            held
        } else {
            change.close.side
        };
        prop_assert_eq!(side, expected, "an exit of the wrong side");
        let close = Close {
            side,
            is_full: is_left_behind || change.lead != side,
            ..change.close.clone()
        };
        prop_assert_eq!(share.is_flat, close.is_full);
        prop_assert_eq!(&parts(share, self.lot), &close.taken);
        self.open.insert(copy.id.clone(), (id.clone(), close));
        Ok(())
    }

    /// Without an exit the shares are cut at once. Then nothing may be left
    /// that asks for one.
    fn check_no_exit(&mut self, id: &Id, change: &Change, is_idle: bool) -> Checked {
        let is_left_behind = self.is_left_behind(id, change);
        let is_leaving = self.is_leaving(id, change.close.side);
        let row = self.rows.entry(id.clone()).or_default();
        if is_idle && row.lots.signum() == change.close.side {
            return Ok(());
        }
        if change.has_closed {
            row.take(&change.close);
        }
        if is_idle || row.lots == 0 {
            return Ok(());
        }
        prop_assert!(!is_left_behind, "keeps units the lead has left");
        let is_against = row.lots.signum() == change.close.side;
        let is_owing = is_against && change.has_closed && row.owed() >= Decimal::ONE;
        prop_assert!(!is_owing, "owes {}, but has no exit", row.owed());
        let order = &change.close.order;
        let is_first = row.took.contains(order) && !row.exited.contains(order);
        // An exit of an order that only opened was for what was left behind. When
        // it fails, the end of the order gives no other one.
        let is_closing = self.closing.contains(order);
        let is_end = change.is_ending && !change.has_filled && is_against && is_closing;
        prop_assert!(!is_end || !is_first || is_leaving, "no exit at the end");
        Ok(())
    }

    /// Checks the units of an exit and counts what filled.
    pub fn settle_exit(&mut self, copy: &Copy, sent: i64, filled: i64) -> Checked {
        let (id, close) = self.open.remove(&copy.id).unwrap();
        for entry in self.entries.values_mut() {
            if entry.exits.remove(&copy.id) {
                entry.take(&close);
            }
        }
        let is_done = self.done.contains(&close.order);
        let lead = &self.leads[&id.1];
        let row = self.rows.entry(id).or_default();
        row.take(&close);
        let (earlier, own) = match row.lots.signum() == close.side {
            true => (row.due, row.exit(&close, is_done)),
            false => (0, 0),
        };
        let expected = earlier + own;
        prop_assert_eq!(sent, expected * self.lot, "owes {}", row.owed());
        if own > 0 {
            row.exited.insert(close.order);
        }
        row.close(filled / self.lot);
        if filled > 0 && row.lots == 0 {
            row.shares.retain(|order, _| lead.count(order) > 0);
        }
        Ok(())
    }

    pub fn settle_entry(&mut self, copy: &Copy, filled: i64) {
        if filled == 0 {
            return;
        }
        let lots = filled / self.lot;
        let id = (copy.follower.clone(), copy.key.clone());
        let row = self.rows.entry(id).or_default();
        row.lots += copy.side.sign() * lots;
        let share = row.shares.entry(copy.lead_order_id.clone()).or_default();
        *share += Decimal::from(lots);
    }

    /// The day is over, and every order with it.
    pub fn end_orders(&mut self) {
        self.done.extend(self.seen.keys().cloned());
    }

    /// The stack, the held units and the shares are the same in the book.
    pub fn compare(&self, book: &Book) -> Checked {
        for (key, lead) in &self.leads {
            let mut stack: Vec<(&str, i64)> = Vec::new();
            for lot in &lead.lots {
                match stack.last_mut() {
                    Some((order, units)) if order == lot => *units += self.lot,
                    _ => stack.push((lot, self.lot)),
                }
            }
            let layers = book.lead_layers.iter().filter(|layer| layer.key == *key);
            let layers: Vec<_> = layers
                .map(|layer| (layer.order_id.as_str(), layer.units))
                .collect();
            prop_assert_eq!(layers, stack);
            let net = lead.side * lead.lots.len() as i64 * self.lot;
            prop_assert_eq!(crate::common::net(book, key), net);
        }
        for held in &book.held {
            let id = (held.account.clone(), held.key.clone());
            let empty = Row::default();
            let row = self.rows.get(&id).unwrap_or(&empty);
            prop_assert_eq!(held.units, row.lots * self.lot);
            prop_assert_eq!(held.lot_due, row.due * self.lot);
            prop_assert_eq!(held.shares.len(), row.shares.len());
            for (order, units) in &held.shares {
                let share = row.shares.get(order).copied().unwrap_or_default();
                let gap = *units / Decimal::from(self.lot) - share;
                prop_assert!(gap.round_dp(DECIMALS).is_zero(), "{units} for {share}");
            }
        }
        Ok(())
    }
}

/// The book's parts in lots: closed and before, per lead order.
fn parts(share: &Share, lot: i64) -> BTreeMap<String, (i64, i64)> {
    let parts = share.parts.iter().map(|part| {
        let lots = (part.closes / lot, part.units_before / lot);
        (part.order_id.clone(), lots)
    });
    parts.collect()
}
