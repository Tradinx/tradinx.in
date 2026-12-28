//! What each follower should hold, worked out from the lead alone. It never
//! calls the rules that it checks.

use std::collections::{BTreeMap, BTreeSet};

use tradinx_core::{Copy, CopyKind, LeadOrder};

use crate::lead::Heard;
use crate::player::Id;

/// For the rounding of parts.
const NEARLY_NOTHING: f64 = 1e-6;

/// Units of one entry.
struct Entry {
    copy_id: String,
    order_id: String,
    units: i64,
    filled: i64,
    /// The part of them that the lead still holds.
    left: f64,
}

#[derive(Default)]
struct Position {
    entries: Vec<Entry>,
    lot_size: i64,
    /// Units when every copy fills at once. Below 0 for short ones.
    exact: i64,
    /// Lead orders that have closed units of which the follower has a part, and
    /// those that got an exit.
    closed_by: BTreeSet<String>,
    exited_for: BTreeSet<String>,
    /// An entry has closed units of the other side. So nobody can say any more
    /// which entry the units belong to.
    is_mixed: bool,
}

#[derive(Default)]
pub struct Positions(BTreeMap<Id, Position>);

impl Positions {
    /// The lead's closes. `net` is what the lead holds after the update.
    pub fn close(&mut self, order: &LeadOrder, heard: &Heard, net: i64) {
        let Some(order_id) = &order.order_id else {
            return;
        };
        let rows = self.0.iter_mut().filter(|((_, key), _)| *key == order.key);
        for (_, row) in rows {
            let side = order.side.sign();
            for (opened_by, closed, before) in &heard.closed {
                let entries = row.entries.iter_mut();
                for entry in entries.filter(|entry| entry.order_id == *opened_by) {
                    entry.left *= (before - closed) as f64 / *before as f64;
                    row.closed_by.insert(order_id.clone());
                }
            }
            let is_against = row.exact * side < 0;
            if is_against && (heard.is_ending || !heard.closed.is_empty()) {
                row.exit(order_id, heard, net * side >= 0, side);
            }
            row.entries.retain(|entry| entry.left > 0.0);
        }
    }

    /// A new entry that is to be sent.
    pub fn enter(&mut self, copy: &Copy) {
        let row = self.0.entry(id_of(copy)).or_default();
        row.lot_size = copy.lot_size;
        row.exact += copy.side.sign() * copy.units;
        row.entries.push(Entry {
            copy_id: copy.id.clone(),
            order_id: copy.lead_order_id.clone(),
            units: copy.units,
            filled: 0,
            left: 1.0,
        });
    }

    /// `total` units of the copy have filled. `held` is what the account held
    /// before that.
    pub fn fill(&mut self, copy: &Copy, total: i64, held: i64) {
        let is_entry = matches!(copy.kind, CopyKind::Entry { .. });
        let Some(row) = self.0.get_mut(&id_of(copy)).filter(|_| is_entry) else {
            return;
        };
        row.is_mixed |= total > copy.filled_units && held * copy.side.sign() < 0;
        let mut entries = row.entries.iter_mut();
        if let Some(entry) = entries.find(|entry| entry.copy_id == copy.id) {
            entry.filled = total;
        }
    }

    pub fn exact(&self, id: &Id) -> i64 {
        self.0.get(id).map_or(0, |row| row.exact)
    }

    /// An exit takes whole lots of what is owed, or one lot when the order would
    /// end without an exit. So less than one lot can be missing.
    pub fn is_enough(&self, id: &Id, held: i64) -> bool {
        self.0.get(id).is_none_or(|row| {
            let due = row.sum(|entry| entry.filled);
            row.is_mixed || held.abs() as f64 > due - row.lot() + NEARLY_NOTHING
        })
    }

    /// Less than one lot can be owed when nothing is open.
    pub fn is_too_much(&self, id: &Id, held: i64) -> bool {
        self.0.get(id).is_some_and(|row| {
            let due = match row.is_mixed {
                true => row.sum(|entry| entry.units),
                false => row.sum(|entry| entry.filled),
            };
            held.abs() as f64 >= due + row.lot() - NEARLY_NOTHING
        })
    }
}

fn id_of(copy: &Copy) -> Id {
    (copy.follower.clone(), copy.key.clone())
}

impl Position {
    fn lot(&self) -> f64 {
        self.lot_size as f64
    }

    fn sum(&self, units: impl Fn(&Entry) -> i64) -> f64 {
        let entries = self.entries.iter();
        entries.map(|entry| units(entry) as f64 * entry.left).sum()
    }

    /// Whole lots of what is owed go, and everything when the lead is out. An
    /// order that ends without an exit so far takes one lot, if anything is owed.
    fn exit(&mut self, order_id: &str, heard: &Heard, is_out: bool, side: i64) {
        let owed = self.exact.abs() as f64 - self.sum(|entry| entry.units);
        let lots = ((owed + NEARLY_NOTHING) / self.lot()).floor() as i64;
        let has_closed = self.closed_by.contains(order_id);
        let is_one_due = has_closed && heard.is_over && !self.exited_for.contains(order_id);
        let units = match lots {
            _ if is_out => self.exact.abs(),
            0 if is_one_due && owed > NEARLY_NOTHING => self.lot_size,
            lots => lots.max(0) * self.lot_size,
        };
        if units > 0 {
            self.exited_for.insert(order_id.to_string());
            self.exact += side * units;
        }
    }
}
