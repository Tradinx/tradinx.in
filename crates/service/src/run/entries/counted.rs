//! What a new state of its orders changes in an entry and in the book.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use tradinx_core::{
    catch_up, check_state, on_copy_ended, on_copy_filled, on_late_fill, AccountId, Book, Copy,
    CopyKind, CopyState, FollowerState, Setup, SetupState, SkipReason,
};

use super::answer::merged;
use super::matching::EntryProgress;
use super::save::is_waiting;
use crate::india;

const PRICE_MOVED: &str = "Price moved";

/// Everything that was read for one entry.
pub struct Situation<'a> {
    pub copy: &'a Copy,
    pub book: &'a Book,
    /// None when it was deleted.
    pub setup: Option<&'a Setup>,
    /// All copies of the user that are not finished.
    pub open: &'a [Copy],
    /// The factor of the contract's price.
    pub multiplier: Decimal,
    pub now: DateTime<Utc>,
}

pub struct Change {
    pub copy: Copy,
    /// None when it stays as it is.
    pub book: Option<Book>,
    pub exit: Option<Copy>,
    /// True when it filled after it had ended, for a follower that does not
    /// copy any more, so no exit follows.
    pub is_left_open: bool,
}

/// True when the entry is over. `Unknown` is not: its orders can still show up.
pub fn is_over(state: CopyState) -> bool {
    !matches!(
        state,
        CopyState::Pending | CopyState::Sent | CopyState::Unknown
    )
}

/// Why an entry ends that has not filled at all.
pub fn why_unfilled(copy: &Copy, setup: Option<&Setup>, now: DateTime<Utc>) -> SkipReason {
    let Some(setup) = setup else {
        return SkipReason::SetupPaused;
    };
    let mut followers = setup.followers.iter();
    match followers.find(|row| row.account == copy.follower) {
        Some(follower) => match check_state(setup, follower, now) {
            Err(reason) => reason,
            Ok(()) => SkipReason::PriceMoved,
        },
        None => SkipReason::FollowerStopped,
    }
}

/// The copy after its orders were read. Filled units never go down, whatever
/// the orders say, and an entry that is over changes only when more filled.
pub fn updated(copy: &Copy, progress: &EntryProgress, why: SkipReason) -> Copy {
    let is_more = progress.filled_units > copy.filled_units;
    if is_over(copy.state) && !is_more {
        return copy.clone();
    }
    let filled_units = progress.filled_units.max(copy.filled_units);
    let average_price = match is_more {
        true => progress.average_price,
        false => copy.average_price,
    };
    let state = state_of(copy, progress, filled_units);
    let is_skipped = state == CopyState::Skipped;
    let moved = is_skipped && why == SkipReason::PriceMoved;
    Copy {
        state,
        reason: is_skipped.then_some(why),
        message: match state {
            _ if moved => Some(PRICE_MOVED.to_string()),
            CopyState::Rejected => progress.message.clone(),
            _ => copy.message.clone(),
        },
        order_ids: merged(&copy.order_ids, &progress.order_ids),
        filled_units,
        average_price,
        ..copy.clone()
    }
}

fn state_of(copy: &Copy, progress: &EntryProgress, filled_units: i64) -> CopyState {
    if filled_units >= copy.units {
        return CopyState::Copied;
    }
    // One that was over and has filled more since is over again.
    let is_finished = progress.is_finished || is_over(copy.state);
    match filled_units {
        _ if !is_finished => copy.state,
        0 if progress.is_refused => CopyState::Rejected,
        0 => CopyState::Skipped,
        _ => CopyState::PartlyCopied,
    }
}

impl Situation<'_> {
    /// `after` is the copy with what is new.
    pub fn change(&self, after: Copy) -> Change {
        let is_waiting = is_waiting(self.book, self.copy);
        let is_more = after.filled_units > self.copy.filled_units;
        let counted = match after.average_price.filter(|_| is_more) {
            Some(average) if is_waiting => Some(self.filled(&after, average)),
            Some(average) => return self.late(after, average),
            None => None,
        };
        let is_ended = is_waiting && is_over(after.state);
        let book = match is_ended {
            true => Some(on_copy_ended(
                counted.as_ref().unwrap_or(self.book),
                &after.id,
            )),
            false => counted,
        };
        Change {
            copy: after,
            book,
            exit: None,
            is_left_open: false,
        }
    }

    fn filled(&self, after: &Copy, average: Decimal) -> Book {
        let (units, day) = (after.filled_units, india::day(self.now));
        on_copy_filled(self.book, self.copy, units, average, self.multiplier, day)
    }

    /// It has ended in the book, so no exit of the lead's closes since then
    /// knew of these units. The exit for them is given here.
    fn late(&self, after: Copy, average: Decimal) -> Change {
        let is_exit = |copy: &&Copy| {
            matches!(copy.kind, CopyKind::Exit { .. }) && copy.state == CopyState::Pending
        };
        let to_come: Vec<Copy> = self.open.iter().filter(is_exit).cloned().collect();
        let (units, day) = (after.filled_units, india::day(self.now));
        let book = on_late_fill(
            self.book,
            self.copy,
            units,
            average,
            self.multiplier,
            day,
            &to_come,
        );
        // A second late fill can follow, so the units are in the ID.
        let id = format!("{}:late:{units}", after.id);
        let exit = self
            .setup
            .and_then(|setup| catch_up(&book, setup, &after.follower, &after.key, &id, self.now));
        let is_left_open = !self
            .setup
            .is_some_and(|setup| is_copying(setup, &after.follower));
        let (book, exit) = match exit {
            Some((book, exit)) => (book, Some(exit)),
            None => (book, None),
        };
        Change {
            copy: after,
            book: Some(book),
            exit,
            is_left_open,
        }
    }
}

/// True when the follower still gets exits.
fn is_copying(setup: &Setup, follower: &AccountId) -> bool {
    let mut followers = setup.followers.iter();
    let found = followers.find(|row| row.account == *follower);
    setup.state != SetupState::Off
        && found.is_some_and(|follower| follower.state != FollowerState::Stopped)
}
