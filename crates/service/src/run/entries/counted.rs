//! What a new state of its orders changes in an entry and in the book.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use tradinx_core::{
    catch_up, check_state, on_average_changed, on_copy_ended, on_copy_filled, on_late_fill,
    owed_units, AccountId, Book, CatchUp, Copy, CopyState, FollowerState, Setup, SetupState,
    SkipReason,
};

use super::super::texts;
use super::answer::merged;
use super::matching::EntryProgress;
use super::save::is_waiting;
use crate::alerts::{AlertChanges, AlertKind, Solved};
use crate::india;

const PRICE_MOVED: &str = "Price moved";

/// Everything that was read for one entry.
pub struct Situation<'a> {
    pub copy: &'a Copy,
    pub book: &'a Book,
    /// False when the setup was turned on again after the entry was given.
    pub is_of_this_book: bool,
    /// None when it was deleted.
    pub setup: Option<&'a Setup>,
    /// The factor of the contract's price.
    pub multiplier: Decimal,
    pub now: DateTime<Utc>,
}

pub struct Change {
    pub copy: Copy,
    /// None when it stays as it is.
    pub book: Option<Book>,
    pub exit: Option<Copy>,
    /// True when more of it filled after it had ended.
    pub is_late: bool,
    pub alerts: AlertChanges,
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
/// the orders say. An entry that is over changes only when more filled, or when
/// the broker corrects the price.
pub fn updated(copy: &Copy, progress: &EntryProgress, why: SkipReason) -> Copy {
    let is_more = progress.filled_units > copy.filled_units;
    let filled_units = progress.filled_units.max(copy.filled_units);
    // A stand-in never takes the place of a price from the broker.
    let is_corrected = progress.is_priced && progress.filled_units == copy.filled_units;
    let average_price = match is_more || is_corrected {
        true => progress.average_price,
        false => copy.average_price,
    };
    if is_over(copy.state) && !is_more {
        return Copy {
            average_price,
            ..copy.clone()
        };
    }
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
            None => self.corrected(&after),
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
            alerts: AlertChanges {
                solved: self.solved(&after),
                raised: Vec::new(),
            },
            copy: after,
            book,
            exit: None,
            is_late: false,
        }
    }

    /// Once its orders are known and over, nothing about them is open.
    fn solved(&self, after: &Copy) -> Vec<Solved> {
        if is_over(self.copy.state) || !is_over(after.state) {
            return Vec::new();
        }
        vec![Solved {
            kinds: vec![AlertKind::UnknownResult, AlertKind::StillOpen],
            account: after.follower.clone(),
            key: Some(after.key.clone()),
            setup_id: Some(after.setup_id.clone()),
            copy_id: Some(after.id.clone()),
        }]
    }

    fn filled(&self, after: &Copy, average: Decimal) -> Book {
        let (units, day) = (after.filled_units, india::day(self.now));
        on_copy_filled(self.book, self.copy, units, average, self.multiplier, day)
    }

    /// The book with another average of the units that it has counted. A book
    /// that began after the entry has not counted them.
    fn corrected(&self, after: &Copy) -> Option<Book> {
        let average = after.average_price?;
        if after.average_price == self.copy.average_price || !self.is_of_this_book {
            return None;
        }
        let day = india::day(self.copy.sent_at.unwrap_or(self.copy.created_at));
        Some(on_average_changed(self.book, self.copy, average, day))
    }

    /// It has ended in the book, so no exit of the lead's closes since then
    /// knew of these units. The exit for them is given here.
    fn late(&self, after: Copy, average: Decimal) -> Change {
        let (units, day) = (after.filled_units, india::day(self.now));
        let late = on_late_fill(self.book, self.copy, units, average, self.multiplier, day);
        // A second late fill can follow, so the units are in the ID.
        let id = format!("{}:late:{units}", after.id);
        let due = self.setup.map_or(CatchUp::Nothing, |setup| {
            catch_up(
                &late.book,
                setup,
                &after.follower,
                &after.key,
                &id,
                self.now,
            )
        });
        let setup = self.setup;
        let is_copying = setup.is_some_and(|setup| is_copying(setup, &after.follower));
        let new_units = after.filled_units - self.copy.filled_units;
        let less = late.holds_less.iter();
        let owed = owed_units(&late.book, &after.follower, &after.key);
        let raised = match is_copying {
            true => less.map(|less| texts::holds_less(&after, less)).collect(),
            false => vec![texts::left_open(&after, owed.max(new_units))],
        };
        let book = late.book;
        let (book, exit) = match due {
            CatchUp::Exit(due) => (due.0, Some(due.1)),
            CatchUp::Nothing => (book, None),
            // The units are in the book. Whoever ends the exit that is on its
            // way asks `catch_up` again.
            CatchUp::Later => (book, None),
        };
        Change {
            alerts: AlertChanges {
                solved: self.solved(&after),
                raised,
            },
            copy: after,
            book: Some(book),
            exit,
            is_late: true,
        }
    }
}

/// True when the follower still gets exits.
pub fn is_copying(setup: &Setup, follower: &AccountId) -> bool {
    let mut followers = setup.followers.iter();
    let found = followers.find(|row| row.account == *follower);
    setup.state != SetupState::Off
        && found.is_some_and(|follower| follower.state != FollowerState::Stopped)
}
