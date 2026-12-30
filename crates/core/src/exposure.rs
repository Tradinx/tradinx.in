//! What a follower has open already, as far as it counts for an entry.

use rust_decimal::prelude::ToPrimitive;

use crate::book::Book;
use crate::by_hand::by_hand_against;
use crate::copy::Copy;
use crate::entry::Exposure;
use crate::held::{closing_side, holds_other_side};
use crate::types::{AccountId, PositionKey, Side};

/// True while a full exit of `side` is on its way.
pub(crate) fn is_leaving(book: &Book, account: &AccountId, key: &PositionKey, side: Side) -> bool {
    let mut exiting = book.exiting.iter();
    exiting.any(|row| row.is_flat && row.side == side && row.account == *account && row.key == *key)
}

/// What counts against a new entry of `side`. Units of the key that a full
/// exit is taking out are as good as gone, and so are entries that wait on the
/// other side then. `is_within_maximum` checks again before the entry is sent.
pub(crate) fn exposure(
    book: &Book,
    account: &AccountId,
    key: &PositionKey,
    side: Side,
) -> Exposure {
    let is_reversing = is_leaving(book, account, key, side);
    let is_held_leaving = closing_side(book, account, key)
        .is_some_and(|closing| is_leaving(book, account, key, closing));
    let held = book.held.iter().filter(|row| row.account == *account);
    let held = held.filter(|row| !(is_held_leaving && row.key == *key));
    let by_hand = book.by_hand.iter().filter(|row| row.account == *account);
    let waiting = book.waiting.iter().filter(|row| row.account == *account);
    let waiting = waiting.filter(|row| !(is_reversing && row.key == *key && row.side != side));
    let open_lots = total(
        held.chain(by_hand)
            .map(|row| lots_of(row.units, row.lot_size))
            .chain(waiting.map(|row| lots_of(row.units, row.lot_size))),
    );
    Exposure {
        open_lots: open_lots.to_u32().unwrap_or(u32::MAX),
        // No full exit takes those that go only by hand.
        holds_other_side: match is_reversing {
            true => by_hand_against(book, account, key, side) > 0,
            false => holds_other_side(book, account, key, side),
        },
    }
}

/// True when an entry still fits the follower's maximum. Call it just before
/// the entry is sent, like `holds_other_side`, and drop the entry when it is
/// false: an exit that should have made room did not fill. Everything held
/// counts, and so do the entries given before this one.
pub fn is_within_maximum(book: &Book, entry: &Copy, max_lots: Option<u32>) -> bool {
    let Some(max_lots) = max_lots else {
        return true;
    };
    let held = book.held.iter().chain(&book.by_hand);
    let held = held.filter(|row| row.account == entry.follower);
    let earlier = book
        .waiting
        .iter()
        .take_while(|row| row.copy_id != entry.id);
    let earlier = earlier.filter(|row| row.account == entry.follower);
    let lots = total(
        held.map(|row| lots_of(row.units, row.lot_size))
            .chain(earlier.map(|row| lots_of(row.units, row.lot_size)))
            .chain([lots_of(entry.units, entry.lot_size)]),
    );
    lots <= u64::from(max_lots)
}

fn total(lots: impl Iterator<Item = u64>) -> u64 {
    lots.fold(0, u64::saturating_add)
}

/// Lots of a position. Part of a lot counts as one.
fn lots_of(units: i64, lot_size: i64) -> u64 {
    units
        .unsigned_abs()
        .div_ceil(lot_size.max(1).unsigned_abs())
}
