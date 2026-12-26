//! The exit for units that a follower should no longer hold, without a fill of
//! the lead that asks for one.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;

use crate::book::{Book, Held};
use crate::copy::{Copy, CopyKind, CopyState};
use crate::exit::Share;
use crate::exposure::is_leaving;
use crate::held::{closing_side, owes_an_exit};
use crate::setup::{FollowerState, Setup, SetupState};
use crate::step::{has_left, with_exit};
use crate::types::{AccountId, PositionKey, Side};

/// The exit that is due now, and the book with it. A full one when the lead
/// holds nothing on the side that the follower holds, or else one for the units
/// that are owed, when that is a lot or more. Send it like the exit of a lead
/// fill. It belongs to no fill and no lead order, so both IDs are empty.
///
/// None for a follower that does not copy, and while a full exit is on its way.
/// Units that came after that exit was worked out are not in it, so ask again
/// when it has ended. `id` must be new each time.
pub fn catch_up(
    book: &Book,
    setup: &Setup,
    follower: &AccountId,
    key: &PositionKey,
    id: &str,
    now: DateTime<Utc>,
) -> Option<(Book, Copy)> {
    let mut followers = setup.followers.iter();
    let found = followers.find(|row| row.account == *follower)?;
    if setup.state == SetupState::Off || found.state == FollowerState::Stopped {
        return None;
    }
    let side = closing_side(book, follower, key)?;
    if is_leaving(book, follower, key, side) {
        return None;
    }
    let held = book.held_by(follower, key)?;
    let is_flat = has_left(book.net(key), side);
    if !is_flat && !owes_an_exit(book, follower, key, side, held.lot_size) {
        return None;
    }
    let copy = exit(setup, held, side, is_flat, id, now);
    Some((with_exit(book, &copy), copy))
}

fn exit(
    setup: &Setup,
    held: &Held,
    side: Side,
    is_flat: bool,
    id: &str,
    now: DateTime<Utc>,
) -> Copy {
    let share = Share {
        parts: Vec::new(),
        is_flat,
    };
    Copy {
        id: id.to_string(),
        setup_id: setup.id.clone(),
        fill_id: String::new(),
        lead_order_id: String::new(),
        follower: held.account.clone(),
        key: held.key.clone(),
        kind: CopyKind::Exit { share },
        side,
        units: 0,
        lot_size: held.lot_size,
        state: CopyState::Pending,
        reason: None,
        message: None,
        client_tag: None,
        order_ids: Vec::new(),
        refused: Vec::new(),
        filled_units: 0,
        average_price: None,
        attempt: 0,
        created_at: now,
        sent_at: None,
    }
}

/// The part of a late fill that the follower should still hold. `to_come` are
/// exits that have not been worked out: what the lead closed for them still
/// counts, because they take it from the share themselves.
pub(crate) fn late_share(book: &Book, entry: &Copy, units: i64, to_come: &[Copy]) -> Decimal {
    let order_id = &entry.lead_order_id;
    let opened = book
        .progress(order_id)
        .map_or(0, |saved| saved.opened_units);
    if opened <= 0 {
        return Decimal::ZERO;
    }
    let layers = book.lead_layers.iter();
    let layers = layers.filter(|layer| layer.key == entry.key && layer.order_id == *order_id);
    let held: i64 = layers.map(|layer| layer.units).sum();
    let closing: i64 = to_come.iter().map(|exit| closes_of(exit, entry)).sum();
    let left = Decimal::from((held + closing).min(opened));
    let (units, opened) = (Decimal::from(units), Decimal::from(opened));
    match units.checked_mul(left) {
        Some(product) => product / opened,
        // Too large to multiply first, which is the more exact way.
        None => units * (left / opened),
    }
}

/// Units of the entry's lead order that the lead closed for this exit.
fn closes_of(exit: &Copy, entry: &Copy) -> i64 {
    let CopyKind::Exit { share } = &exit.kind else {
        return 0;
    };
    if exit.follower != entry.follower || exit.key != entry.key {
        return 0;
    }
    let parts = share.parts.iter();
    let parts = parts.filter(|part| part.order_id == entry.lead_order_id);
    parts.map(|part| part.closes).sum()
}
