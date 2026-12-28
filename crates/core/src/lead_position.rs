//! Compares what the lead holds with what its orders say. They differ when
//! something changed the position without an order that could be counted.

use std::collections::BTreeSet;

use crate::book::{summed, Book};
use crate::types::PositionKey;

/// A position of the lead that is not what the book says. Above 0 is long,
/// below 0 is short.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LeadDiffers {
    pub key: PositionKey,
    /// By the orders that were counted.
    pub expected: i64,
    /// By the broker.
    pub held: i64,
}

/// Every position that differs, in the order of their keys. `positions` must be
/// all that the lead has: one that is not in it counts as flat. Never call it
/// when the positions are not known, or while an order may still be on its way
/// to the book.
///
/// Only products that are copied count. The others leave the positions
/// overnight, without an order.
pub fn lead_differs(book: &Book, positions: &[(PositionKey, i64)]) -> Vec<LeadDiffers> {
    let positions = summed(positions);
    let held = |key: &PositionKey| {
        let found = positions.iter().find(|(saved, _)| saved == key);
        found.map_or(0, |(_, net)| *net)
    };
    let keys = book.lead_net.iter().chain(&positions).map(|(key, _)| key);
    let keys: BTreeSet<&PositionKey> = keys.filter(|key| key.product.is_supported()).collect();
    let rows = keys.into_iter().map(|key| LeadDiffers {
        key: key.clone(),
        expected: book.net(key),
        held: held(key),
    });
    rows.filter(|row| row.expected != row.held).collect()
}
