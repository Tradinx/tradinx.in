//! Copied units that go only when the user asks for it.
//!
//! The lead's position can change without an order that could be counted. The
//! user looks at it and says so, and the book takes the new position over. What
//! followers then hold too much is put aside: no fill, login, start or market
//! that opens may sell it. So it is not in `Book::held`, which the rules work
//! out all exits from, but in `Book::by_hand`.
//!
//! An exit that the user asks for leaves its units there until they have
//! filled. So when it fails they wait for the user again.

use std::fmt;

use chrono::{DateTime, NaiveDate, Utc};

use crate::book::{Book, Held, LeadOrder};
use crate::catch_up::exit;
use crate::copy::Copy;
use crate::doubt;
use crate::exit::Share;
use crate::held::{plan_exit, shares_left, shares_sum, units_against, without_shares};
use crate::layers::{closed, with_own};
use crate::lot_due::units_with_lot;
use crate::step::{has_left, with_exit};
use crate::types::{AccountId, PositionKey, Side};

/// Why the lead's position cannot be taken over now. Nobody knows yet what a
/// follower will hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotYet {
    /// An entry is on its way, or an exit that sells more than is due.
    OnItsWay,
    /// Nobody knows what became of an exit, and it may have sold units that are
    /// not due.
    InDoubt,
    /// An order of the lead has filled and can't be told from others yet.
    UnknownOrder,
}

impl fmt::Display for NotYet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NotYet::OnItsWay => write!(
                f,
                "An order for this position can still fill. Try again shortly, or cancel it in your \
                 broker's app."
            ),
            NotYet::InDoubt => write!(
                f,
                "The result of an exit of this position is not known. Choose \"Done\" for that exit first."
            ),
            NotYet::UnknownOrder => write!(
                f,
                "An order of the lead for this position could not be read completely. Try again shortly."
            ),
        }
    }
}

/// The book once the user has seen that the lead really holds `net` units, with
/// their sign. Units of followers that the lead does not hold any more go only
/// by hand, except those that are owed already. Units that the lead has in
/// addition are its own, like those from before the start.
///
/// Part of a lot is not put aside. It goes with the next close of the rest.
///
/// `orders` are the lead's orders at the moment when it held `net`. Count those
/// that can be counted first. What the others have filled is in `net`, so it is
/// saved as seen. Otherwise it would count again when they are heard, and
/// followers would get orders for a position that the lead does not have.
pub fn take_lead_position(
    book: &Book,
    key: &PositionKey,
    net: i64,
    orders: &[LeadOrder],
    today: NaiveDate,
) -> Result<Book, NotYet> {
    if let Some(reason) = not_yet(book, key) {
        return Err(reason);
    }
    // Those of other positions are still to be copied.
    let orders = || orders.iter().filter(|order| order.key == *key);
    if orders().any(is_nameless) {
        return Err(NotYet::UnknownOrder);
    }
    let before = book.net(key);
    let left = match before.signum() == net.signum() {
        true => before.abs().min(net.abs()),
        false => 0,
    };
    let (layers, parts) = closed(&book.lead_layers, key, before.abs() - left);
    let after = Book {
        lead_layers: with_own(&layers, key, net.abs() - left),
        ..book.with_closed(key, &parts, &[]).with_net(key, net)
    };
    let after = after.with_seen(orders().filter(|order| is_ahead(book, order)));
    // Without this, the last day of an older contract with the same number could take
    // out what the lead holds now.
    let after = match net == 0 {
        true => after,
        false => after.with_day_traded(&key.instrument, today),
    };
    let share = Share {
        parts,
        is_flat: left == 0,
    };
    let rows = book.held.iter().filter(|row| row.key == *key);
    Ok(rows.fold(after, |after, row| {
        let side = side_against(row);
        if row.units == 0 {
            // It can be ahead of its share, and then it still has one.
            return after.with_held(with_less_shares(row, &share));
        }
        match (has_left(before, side), has_left(net, side)) {
            (false, _) => with_less_of_the_lead(book, &after, row, &share),
            // All of it is owed, and the lead's own units do not change that.
            (true, false) => after.with_held(without_shares(row)),
            (true, true) => after,
        }
    }))
}

/// It has filled, and can't be recognised once it gets its ID.
fn is_nameless(order: &LeadOrder) -> bool {
    order.filled_units > 0 && order.order_id.as_deref().unwrap_or_default().is_empty()
}

/// It has filled more than was counted. Nothing changes for the others: what is
/// due when they end is still to come.
fn is_ahead(book: &Book, order: &LeadOrder) -> bool {
    let id = order.order_id.as_deref();
    let saved = id.and_then(|id| book.progress(id));
    order.filled_units > saved.map_or(0, |saved| saved.filled_units)
}

/// `after` with the row, which the lead holds less of now. `book` is the one
/// before.
fn with_less_of_the_lead(book: &Book, after: &Book, row: &Held, share: &Share) -> Book {
    let less = with_less_shares(row, share);
    let units = owed(after, &less) - owed(book, row);
    after.with_aside(&less, units)
}

fn with_less_shares(row: &Held, share: &Share) -> Held {
    Held {
        shares: shares_left(&row.shares, share),
        missed: shares_left(&row.missed, share),
        ..row.clone()
    }
}

fn not_yet(book: &Book, key: &PositionKey) -> Option<NotYet> {
    let is_too_much = |id: &str| book.due_of(id).is_some_and(|exit| exit.not_due > 0);
    let mut waiting = book.waiting.iter();
    let mut exiting = book.exiting.iter().filter(|exit| exit.key == *key);
    let mut in_doubt = book.in_doubt.iter().filter(|lost| lost.key == *key);
    if waiting.any(|entry| entry.key == *key) || exiting.any(|exit| is_too_much(&exit.copy_id)) {
        return Some(NotYet::OnItsWay);
    }
    let is_unclear = in_doubt.any(|lost| is_too_much(&lost.copy_id));
    is_unclear.then_some(NotYet::InDoubt)
}

/// What exits take or will take from the row, once those on their way have
/// taken their part of the shares.
fn owed(book: &Book, row: &Held) -> i64 {
    let held = row.units.abs();
    if has_left(book.net(&row.key), side_against(row)) {
        return held;
    }
    let kept = shares_sum(&book.with_closes_to_come(row));
    units_with_lot(held, row.lot_due, kept, row.lot_size)
}

pub(crate) fn side_against(row: &Held) -> Side {
    match row.units > 0 {
        true => Side::Sell,
        false => Side::Buy,
    }
}

/// "Exit now": the book with the exit in it, and the exit. Send it like any
/// other, also when the follower or the setup is stopped. `id` must be new each
/// time. None when there is nothing to exit, or while such an exit is on its
/// way.
pub fn exit_by_hand(
    book: &Book,
    account: &AccountId,
    key: &PositionKey,
    id: &str,
    now: DateTime<Utc>,
) -> Option<(Book, Copy)> {
    let row = book.aside(account, key)?;
    let side = side_against(row);
    let mut exits = book.exits_by_hand(account, key);
    if exits.next().is_some() || closable_by_hand(book, account, key, side) == 0 {
        return None;
    }
    let copy = exit(&book.setup_id, row, side, false, id, now);
    Some((with_exit(book, &copy).marked_by_hand(id), copy))
}

/// The book with the units of an exit that `exit_by_hand` gave, and how many they are:
/// no more than the `most` that the account holds, and then whole lots. The others stay
/// and go only by hand, as before: they can be there all the same, when units of the
/// user's own on the other side hide them.
pub fn plan_exit_within(book: &Book, exit: &Copy, most: i64) -> (Book, i64) {
    let (planned, units) = plan_exit(book, exit);
    if units <= most || !book.is_by_hand(&exit.id) {
        return (planned, units);
    }
    let units = most.max(0) / exit.lot_size.max(1) * exit.lot_size.max(1);
    (book.with_exit_planned(&exit.id, units, 0), units)
}

/// The user has taken care of them. At what price is not known, so no profit or
/// loss is booked. Those that an exit is selling, or may have sold, stay until
/// that is known.
pub fn done_by_hand(book: &Book, account: &AccountId, key: &PositionKey) -> Book {
    let left = crate::open::open_by_hand(book, account, key).left;
    let all = units_by_hand(book, account, key).abs();
    book.with_less_aside(account, key, all - left)
}

/// The units that go only by hand. Above 0 for long, below 0 for short.
pub fn units_by_hand(book: &Book, account: &AccountId, key: &PositionKey) -> i64 {
    book.aside(account, key).map_or(0, |row| row.units)
}

/// Those that an order of `side` would close, without their sign.
pub(crate) fn by_hand_against(
    book: &Book,
    account: &AccountId,
    key: &PositionKey,
    side: Side,
) -> i64 {
    (-units_by_hand(book, account, key) * side.sign()).max(0)
}

/// Units of the rules' exits in doubt that are more than the rules hold, by the ID
/// of the exit. If they are sold, they were some of those by hand.
pub(crate) fn doubted_beyond(
    book: &Book,
    account: &AccountId,
    key: &PositionKey,
    side: Side,
) -> Vec<(String, i64)> {
    let lost = book.in_doubt.iter().filter(|lost| !lost.is_by_hand);
    let lost = lost.filter(|lost| lost.side == side);
    let own = lost.filter(|lost| lost.account == *account && lost.key == *key);
    beyond(own, units_against(book, account, key, side))
}

/// Units of the user's exits in doubt that are more than those that go only by hand,
/// by the ID of the exit. Something else has closed those meanwhile. If they are sold,
/// they were some of those that the rules hold.
pub(crate) fn doubted_beyond_by_hand(
    book: &Book,
    account: &AccountId,
    key: &PositionKey,
    side: Side,
) -> Vec<(String, i64)> {
    let lost = book.lost_by_hand(account, key);
    let own = lost.filter(|lost| lost.side == side);
    beyond(own, by_hand_against(book, account, key, side))
}

/// What the exits are for without the first `there` units.
fn beyond<'a>(lost: impl Iterator<Item = &'a doubt::InDoubt>, there: i64) -> Vec<(String, i64)> {
    let (_, beyond) = lost.fold((there, Vec::new()), |(there, mut beyond), lost| {
        let units = lost.units - lost.units.min(there);
        beyond.extend((units > 0).then(|| (lost.copy_id.clone(), units)));
        (there - lost.units.min(there), beyond)
    });
    beyond
}

/// Those that an order of `side` may close now, because they are not in doubt.
///
/// An exit of the rules in doubt is for units that they hold. When a late order
/// has closed those, it may have sold some of these instead.
pub(crate) fn closable_by_hand(
    book: &Book,
    account: &AccountId,
    key: &PositionKey,
    side: Side,
) -> i64 {
    let lost = book.lost_by_hand(account, key);
    let lost = lost.filter(|lost| lost.side == side);
    let doubted: i64 = lost.map(|lost| lost.units).sum();
    let others = doubted_beyond(book, account, key, side).into_iter();
    let others: i64 = others.map(|(_, units)| units).sum();
    (by_hand_against(book, account, key, side) - doubted - others).max(0)
}
