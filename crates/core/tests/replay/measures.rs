//! What odd histories do to a follower although every rule holds.

use std::collections::{BTreeMap, BTreeSet};

use crate::history::{History, Update};
use crate::lead::Lead;
use crate::player::Given;

/// Counted by lead order, for one follower.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Unlucky {
    /// Orders that were copied as entries.
    pub entered: usize,
    /// Of these, the ones that closed a position by the broker's times. They were
    /// heard before its open, so they looked like opening ones.
    pub turned: usize,
    /// The broker's last word is that less has filled than was counted, whether
    /// or not it was copied.
    pub taken_back: usize,
}

pub fn unlucky(history: &History, given: &[Given], follower: &str) -> Unlucky {
    let entries = given
        .iter()
        .filter(|copy| copy.is_entry && copy.reason.is_none() && copy.follower.0 == follower);
    let entered: BTreeSet<&str> = entries.map(|copy| copy.lead_order_id.as_str()).collect();
    let heard = opened(history, history.updates.iter());
    let mut by_time: Vec<&Update> = history.updates.iter().collect();
    by_time.sort_by_key(|update| update.order.broker_updated_at.unwrap_or(update.at));
    let really = opened(history, by_time.into_iter());
    let is_turned = |id: &&&str| really.get(**id) < heard.get(**id);
    let mut most: BTreeMap<&str, i64> = BTreeMap::new();
    let mut last: BTreeMap<&str, i64> = BTreeMap::new();
    for update in &history.updates {
        if let Some(id) = &update.order.order_id {
            let units = update.order.filled_units;
            most.entry(id)
                .and_modify(|most| *most = units.max(*most))
                .or_insert(units);
            last.insert(id, units);
        }
    }
    Unlucky {
        entered: entered.len(),
        turned: entered.iter().filter(is_turned).count(),
        taken_back: most
            .iter()
            .filter(|(id, units)| last[*id] < **units)
            .count(),
    }
}

/// Units that each order has opened when the updates come in this order.
fn opened<'a>(
    history: &History,
    updates: impl Iterator<Item = &'a Update>,
) -> BTreeMap<String, i64> {
    let mut lead = Lead::new(&history.earlier);
    let mut opened = BTreeMap::new();
    for update in updates {
        let heard = lead.hear(&update.order);
        if let Some(id) = &update.order.order_id {
            opened.insert(id.clone(), heard.opened);
        }
    }
    opened
}
