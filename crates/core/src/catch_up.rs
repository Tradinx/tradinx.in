//! The exit for units that a follower should no longer hold, without a fill of
//! the lead that asks for one.

use chrono::{DateTime, Utc};

use crate::book::{Book, Held};
use crate::copy::{Copy, CopyKind, CopyState};
use crate::doubt::closable;
use crate::exit::Share;
use crate::exposure::is_leaving;
use crate::held::{closing_side, owes_an_exit};
use crate::setup::Setup;
use crate::step::{has_left, with_exit};
use crate::types::{AccountId, PositionKey, Side};

/// What a follower owes now. Each answer needs another next step.
#[derive(Clone, Debug, PartialEq)]
pub enum CatchUp {
    Nothing,
    /// The book with the exit in it, and the exit. Send it like the exit of a
    /// lead fill. It belongs to no fill and no lead order, so both IDs are
    /// empty.
    Exit(Box<(Book, Copy)>),
    /// A full exit is on its way. Units that came after it was worked out are
    /// not in it, so ask again when it has ended.
    Later,
}

/// The exit that is due now: a full one when the lead holds nothing on the side
/// that the follower holds, or else one for the units that are owed, when that
/// is a lot or more. Units in doubt are left out: ask again when it is known
/// what became of them. A follower that does not copy owes nothing. `id` must
/// be new each time.
pub fn catch_up(
    book: &Book,
    setup: &Setup,
    follower: &AccountId,
    key: &PositionKey,
    id: &str,
    now: DateTime<Utc>,
) -> CatchUp {
    if !setup.is_copying(follower) {
        return CatchUp::Nothing;
    }
    let held = book.held_by(follower, key);
    let (Some(held), Some(side)) = (held, closing_side(book, follower, key)) else {
        return CatchUp::Nothing;
    };
    if closable(book, follower, key, side) == 0 {
        return CatchUp::Nothing;
    }
    if is_leaving(book, follower, key, side) {
        return CatchUp::Later;
    }
    let is_flat = has_left(book.net(key), side);
    if !is_flat && !owes_an_exit(book, follower, key, side, held.lot_size) {
        return CatchUp::Nothing;
    }
    let copy = exit(&setup.id, held, side, is_flat, id, now);
    CatchUp::Exit(Box::new((with_exit(book, &copy), copy)))
}

/// An exit that belongs to no fill and no lead order.
pub(crate) fn exit(
    setup_id: &str,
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
        setup_id: setup_id.to_string(),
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
        tries: Vec::new(),
        is_written_off: false,
        still_open: Vec::new(),
        found_gone: 0,
        closed_late: 0,
        never_placed: 0,
        closed_too_many: 0,
        maybe_too_many: 0,
        known_too_many: 0,
        is_left_behind: false,
        asked_while: None,
        filled_units: 0,
        average_price: None,
        attempt: 0,
        created_at: now,
        sent_at: None,
    }
}
