//! Units that a setup held before it was turned on again or deleted. The book of
//! now does not know them, so the alerts and the exits themselves are all there
//! is.

use tradinx_core::{open_units, Book, Copy, CopyKind, CopyState, Halt, Side};

use super::late::units_left;
use super::texts::{too_much, Place, Sale, TooMany};
use super::{
    copied_units, is_about_the_same, is_change, is_from_before, of_the_book, place, places, Cause,
};
use crate::alerts::{Alert, AlertKind};

/// Units that an earlier book has left open without an exit.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Behind {
    /// The lead had closed its own, so an order that shows up late can be for
    /// these.
    due: i64,
    /// The lead still held its own.
    not_due: i64,
}

/// Whoever buys back had sold.
fn place_of(exit: &Copy) -> Place<'_> {
    let is_sold = exit.side == Side::Buy;
    place(&exit.setup_id, &exit.follower, &exit.key, is_sold)
}

/// One alert for all of them.
fn alert_of(place: &Place<'_>, units: Behind) -> Alert {
    let cause = (units.not_due > 0).then_some(Cause::StillHeld(units.not_due));
    Alert {
        cause,
        ..place.behind(None, Some(units.due + units.not_due), units.not_due)
    }
}

/// The book begins anew, or its setup is deleted. What the followers still hold
/// gets alerts that no save of a new book ends. That is also what the lead still
/// holds: nobody exits it for them any more.
pub fn of_the_book_before(before: &Book, open: &[Alert]) -> Vec<Alert> {
    // A setup that is turned on was off, so nobody was copying.
    let last = of_the_book(before, None, open, None);
    let told = open.iter().filter(|alert| {
        !is_from_before(alert) && !last.iter().any(|new| is_about_the_same(new, alert))
    });
    let owed: Vec<&Alert> = last
        .iter()
        .chain(told)
        .filter(|alert| !alert.is_over())
        .collect();
    let places = places(before, open);
    let left = places.iter().filter_map(|place| {
        let is_named = |alert: &&&Alert| alert.cause.is_some() && place.is_of(alert);
        let named = owed.iter().filter(is_named);
        let due = named.filter_map(|alert| alert.units).sum();
        let not_due = not_due(before, place, due);
        let told = earlier(place, open);
        let all = Behind {
            due: told.due + due,
            not_due: told.not_due + not_due,
        };
        (all != told).then(|| alert_of(place, all))
    });
    let in_doubt = owed.iter().filter(|alert| alert.cause.is_none());
    let in_doubt = in_doubt.filter_map(|alert| {
        let place = place(
            &before.setup_id,
            alert.account.as_ref()?,
            alert.key.as_ref()?,
            alert.is_sold,
        );
        Some(place.behind_in_doubt(alert.copy_id.as_deref()?, alert.units?))
    });
    let ended = open.iter().filter(|alert| !is_from_before(alert));
    let ended = ended.map(Alert::ended);
    ended.chain(left).chain(in_doubt).collect()
}

/// Units that were in no exit and that no alert names, because the lead still
/// holds its own. `due` are those that were to be exited.
fn not_due(book: &Book, place: &Place<'_>, due: i64) -> i64 {
    let units = open_units(book, None, place.account, place.key);
    let in_doubt: i64 = units.in_doubt.iter().map(|(_, units)| *units).sum();
    let held = copied_units(book, place.account, place.key).abs();
    (held - in_doubt - units.exiting - due).max(0)
}

/// What an open alert names already.
fn earlier(place: &Place<'_>, open: &[Alert]) -> Behind {
    let same = alert_of(place, Behind::default());
    let told = open.iter().find(|alert| is_about_the_same(&same, alert));
    let units = told.and_then(|alert| alert.units).unwrap_or(0);
    let not_due = match told.and_then(|alert| alert.cause.as_ref()) {
        Some(Cause::StillHeld(units)) => *units,
        _ => 0,
    };
    Behind {
        due: units - not_due,
        not_due,
    }
}

/// Units of the position of this exit that were to be exited when its setup was
/// turned on again, and that an alert still names.
pub fn due_behind(exit: &Copy, open: &[Alert]) -> i64 {
    earlier(&place_of(exit), open).due
}

/// An exit that no book has has filled `units` that no exit had, see
/// `super::late`. What was to be exited when the setup was turned on again has one
/// alert for all. Beyond that it was too much, also while units are left that the
/// lead still held: no exit was for those. `unclear` are units
/// that it may have closed before the others were bought.
///
/// Whatever comes off the alert is told: when the user has exited by hand what it
/// names, the order has closed units of their own.
pub fn of_units_beyond(
    exit: &Copy,
    (units, unclear): (i64, i64),
    has_setup: bool,
    open: &[Alert],
) -> Vec<Alert> {
    let place = place_of(exit);
    let earlier = earlier(&place, open);
    let told = earlier.due;
    let left = (told > 0 && units > 0).then(|| {
        let left = Behind {
            due: (told - units).max(0),
            ..earlier
        };
        alert_of(&place, left)
    });
    let too_many = TooMany {
        certain: exit.closed_too_many - units.min(told),
        maybe: exit.maybe_too_many,
        has_setup,
    };
    let is_over = units > told || unclear > 0;
    let over = is_over.then(|| too_much(exit, too_many));
    let sold = closed_after_all(&place, exit, (units.min(told), Sale::Earlier), open);
    left.into_iter().chain(sold).chain(over).collect()
}

/// An exit of an earlier book has changed. What it did not close is named by an
/// alert of its own, once it is over.
///
/// `sale` says why the book of now does not have its units.
pub fn of_an_earlier_exit(before: &Copy, after: &Copy, sale: Sale, open: &[Alert]) -> Vec<Alert> {
    let place = place_of(after);
    let new = closed(after) - closed(before);
    let was = behind(before);
    // The alert can name fewer than the exit had: the others were not open.
    let own = own_alert(after, open);
    let told = own.and_then(|own| own.units);
    let is = behind(after).map(|units| told.map_or(units, |told| units.min((told - new).max(0))));
    let alert = match after.state {
        CopyState::Unknown => place.behind_in_doubt(&after.id, is.unwrap_or(0)),
        _ => place.behind(Some(&after.id), is, 0),
    };
    // One that the user has solved comes back only for more units.
    let is_more = is.unwrap_or(i64::MAX) > was.unwrap_or(i64::MAX);
    let is_news = (own.is_some() || is_more) && is_change(&alert, open);
    let taken = match own {
        Some(_) => told.map_or(new, |told| told - is.unwrap_or(0)),
        // It was named and is not any more: the user has marked it as done, or the
        // account was seen empty.
        None => was.unwrap_or(new),
    };
    let sold = closed_after_all(&place, after, (taken.min(new), sale), open);
    is_news.then_some(alert).into_iter().chain(sold).collect()
}

/// How many units that were due an exit of the book of now has closed late: it
/// was settled as never placed, and an order of it has filled. What it closed
/// too much is told apart.
pub fn closed_late(before: &Copy, after: &Copy) -> i64 {
    if before.never_placed == 0 || before.is_written_off {
        return 0;
    }
    closed_as_due(before, after)
}

/// How many of them any other exit of the book of now has closed although copying was
/// stopped since it was given, or since the user asked for it. Its request had left
/// before. `halt` is None when the setup was deleted.
pub fn closed_after_stop(before: &Copy, after: &Copy, halt: Option<Halt>) -> i64 {
    let is_exit = matches!(after.kind, CopyKind::Exit { .. });
    let is_meant = halt.is_some_and(|halt| halt <= after.asked_while.unwrap_or(Halt::No));
    if !is_exit || is_meant || before.never_placed > 0 || before.is_written_off {
        return 0;
    }
    closed_as_due(before, after)
}

fn closed_as_due(before: &Copy, after: &Copy) -> i64 {
    let too_many = after.closed_too_many - before.closed_too_many;
    after.filled_units - before.filled_units - too_many
}

/// So many of those the user had been told to exit. They may have done that, and
/// then the order has closed units of their own.
pub fn of_named_units(exit: &Copy, sold: (i64, Sale), open: &[Alert]) -> Option<Alert> {
    let place = place_of(exit);
    closed_after_all(&place, exit, sold, open)
}

/// `new` units that a late order has closed and that an alert had named, with
/// those that were told of this exit before. None when there are none.
fn closed_after_all(
    place: &Place<'_>,
    exit: &Copy,
    (new, sale): (i64, Sale),
    open: &[Alert],
) -> Option<Alert> {
    let told = open.iter().find(|alert| {
        let is_own = alert.copy_id.as_ref() == Some(&exit.id);
        alert.kind == AlertKind::LeftBehindClosed && is_own
    });
    let told = told.and_then(|alert| alert.units).unwrap_or(0);
    (new > 0).then(|| place.closed_late(exit, told + new, sale))
}

fn own_alert<'a>(exit: &Copy, open: &'a [Alert]) -> Option<&'a Alert> {
    let mut open = open.iter();
    open.find(|alert| {
        alert.kind == AlertKind::LeftBehind && alert.copy_id.as_ref() == Some(&exit.id)
    })
}

/// By its own orders and by late ones of others.
fn closed(exit: &Copy) -> i64 {
    exit.filled_units + exit.closed_late
}

/// Units that the exit of an earlier book leaves open. None when that was never
/// worked out.
fn behind(exit: &Copy) -> Option<i64> {
    let is_open = matches!(exit.state, CopyState::Pending | CopyState::Sent);
    let is_own = exit.state == CopyState::Unknown || exit.is_left_behind;
    if is_open || !is_own || exit.is_written_off {
        return Some(0);
    }
    (exit.units > 0).then(|| units_left(exit, exit.units))
}
