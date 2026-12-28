//! Units that a setup held before it was turned on again or deleted. The book of now does
//! not know them, so the alerts and the exits themselves are all there is.

use tradinx_core::{Book, Copy, CopyState};

use super::late::units_left;
use super::texts::{too_much, TooMany};
use super::{is_about_the_same, is_change, of_the_book, place};
use crate::alerts::{Alert, AlertKind};

/// The book begins anew. What the one before still owes gets alerts that no
/// save of the new book ends.
pub fn of_the_book_before(before: &Book, open: &[Alert]) -> Vec<Alert> {
    // A setup that is turned on was off, so nobody was copying.
    let last = of_the_book(before, None, open, None);
    let is_left = |alert: &&Alert| alert.cause.is_some();
    let told = open.iter().filter(|alert| {
        alert.kind != AlertKind::LeftBehind && !last.iter().any(|new| is_about_the_same(new, alert))
    });
    let owed: Vec<&Alert> = last
        .iter()
        .chain(told)
        .filter(|alert| !alert.is_over())
        .collect();
    let behind = owed.iter().filter_map(|alert| {
        let place = place(
            &before.setup_id,
            alert.account.as_ref()?,
            alert.key.as_ref()?,
        );
        let units = alert.units?;
        Some(match is_left(alert) {
            true => place.behind(None, Some(units + earlier(&place.behind(None, None), open))),
            false => place.behind_in_doubt(alert.copy_id.as_deref()?, units),
        })
    });
    let ended = open
        .iter()
        .filter(|alert| alert.kind != AlertKind::LeftBehind);
    ended.map(Alert::ended).chain(behind).collect()
}

/// Nobody copies the lead for these followers any more, so all that they hold is
/// open, also what the lead still holds.
pub fn of_a_deleted_setup(last: &Book, open: &[Alert]) -> Vec<Alert> {
    let without_the_lead = Book {
        lead_net: Vec::new(),
        ..last.clone()
    };
    of_the_book_before(&without_the_lead, open)
}

/// The units that an open alert names already.
fn earlier(same: &Alert, open: &[Alert]) -> i64 {
    let mut open = open.iter();
    let told = open.find(|alert| is_about_the_same(same, alert));
    told.and_then(|alert| alert.units).unwrap_or(0)
}

/// An exit that no book has has filled `units` that no exit had, see
/// `super::late`. What was open without an exit when the setup was turned on
/// again has one alert for all. Beyond that it was too much. `unclear` are units
/// that it may have closed before the others were bought.
pub fn of_units_beyond(exit: &Copy, (units, unclear): (i64, i64), open: &[Alert]) -> Vec<Alert> {
    let place = place(&exit.setup_id, &exit.follower, &exit.key);
    let told = earlier(&place.behind(None, None), open);
    let left = (told > 0 && units > 0).then(|| place.behind(None, Some((told - units).max(0))));
    let too_many = TooMany {
        certain: exit.closed_too_many - units.min(told),
        maybe: exit.maybe_too_many,
        are_uncounted: units > told,
    };
    let is_over = units > told || unclear > 0;
    let over = is_over.then(|| too_much(exit, too_many));
    left.into_iter().chain(over).collect()
}

/// An exit of an earlier book has changed. What it did not close is named by an
/// alert of its own, once it is over.
pub fn of_an_earlier_exit(before: &Copy, after: &Copy, open: &[Alert]) -> Vec<Alert> {
    let place = place(&after.setup_id, &after.follower, &after.key);
    let new = closed(after) - closed(before);
    let was = behind(before);
    // The alert can name fewer than the exit had: the others were not open.
    let own = own_alert(after, open);
    let told = own.and_then(|own| own.units);
    let is = behind(after).map(|units| told.map_or(units, |told| units.min((told - new).max(0))));
    let alert = match after.state {
        CopyState::Unknown => place.behind_in_doubt(&after.id, is.unwrap_or(0)),
        _ => place.behind(Some(&after.id), is),
    };
    // One that the user has solved comes back only for more units.
    let is_more = is.unwrap_or(i64::MAX) > was.unwrap_or(i64::MAX);
    let is_news = (own.is_some() || is_more) && is_change(&alert, open);
    is_news.then_some(alert).into_iter().collect()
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
