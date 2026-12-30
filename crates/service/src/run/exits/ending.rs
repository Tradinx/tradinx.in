//! Why an exit ends, and what its copy says then.

use tradinx_core::{Book, Copy, CopyState, ExitTry, Halt, Setup, SkipReason};

use super::again::is_second;
use super::answer::{then, Then};
use super::progress::Progress;
use crate::alerts::{AlertKind, Cause};
use crate::open::{copied_units, units_left};

pub enum Ending {
    /// All of it filled.
    Done,
    /// No whole lot is due. Holds the book with the plan, which is not saved.
    NothingToSend(Box<Book>),
    /// Its units left the book before they were sent.
    ClosedBefore,
    /// The account holds nothing any more.
    Flat,
    /// The account holds the other side. Says whether something was sent.
    Turned { was_sent: bool },
    /// The follower or the setup was stopped before it was sent.
    Dropped(SkipReason),
    /// Nothing of it is on its way, and it is not tried again.
    Failed { kind: AlertKind, why: String },
    /// The same after the broker has rejected it. One more try follows.
    Rejected(String),
    /// An order of an exit before it could still close the units for too long.
    HeldBack,
    /// Nobody knows what became of it.
    Unknown,
}

const HELD_BACK: &str = "An order of an earlier exit is still open at the broker and can close \
                         these units too.";

impl Ending {
    pub fn failed(why: String) -> Ending {
        let kind = AlertKind::ExitNeeded;
        Ending::Failed { kind, why }
    }

    /// Why units of the position are open from now on, if nothing closes them.
    pub fn cause(&self) -> Option<Cause> {
        match self {
            Ending::Failed { why, .. } => Some(Cause::Failed(why.clone())),
            Ending::Rejected(why) => Some(Cause::Rejected(why.clone())),
            Ending::HeldBack => Some(Cause::HeldBack),
            Ending::Dropped(_) => Some(Cause::Stopped),
            // Its own units are in doubt, which is told apart from the others.
            Ending::Unknown => None,
            _ => Some(Cause::Late(0)),
        }
    }

    /// True when it says that the copied units are not in the account any more.
    pub fn are_units_gone(&self) -> bool {
        matches!(self, Ending::Flat | Ending::Turned { .. })
    }
}

pub fn is_exiting(book: &Book, copy: &Copy) -> bool {
    book.exiting.iter().any(|row| row.copy_id == copy.id)
}

/// How often a fill of its position was counted.
pub fn fills_of(book: &Book, copy: &Copy) -> u64 {
    let held = book.held_by(&copy.follower, &copy.key);
    held.map_or(0, |row| row.fills)
}

/// True when no fill was counted since the last try. Otherwise what Cirrus said
/// of the position then is not about all units that are in the book now.
///
/// An exit of an earlier book speaks only for its own units. They had filled
/// before it was sent, whatever the book of now has counted.
pub fn is_seen_as_now(book: &Book, copy: &Copy) -> bool {
    let last = copy.tries.last();
    let is_same = |last: &ExitTry| last.fills == fills_of(book, copy);
    !is_exiting(book, copy) || last.is_some_and(is_same)
}

/// Why the exits of this copy's follower are not sent any more. A pause only
/// stops entries. One that the user has asked for goes on as long as copying is
/// stopped no further than it was then.
pub fn why_dropped(copy: &Copy, setup: Option<&Setup>) -> Option<SkipReason> {
    let Some(halt) = setup.map(|setup| setup.halt_of(&copy.follower)) else {
        return Some(SkipReason::SetupPaused);
    };
    match halt {
        halt if halt <= copy.asked_while.unwrap_or(Halt::No) => None,
        Halt::Off => Some(SkipReason::SetupPaused),
        _ => Some(SkipReason::FollowerStopped),
    }
}

/// There is no third one.
fn rejected(copy: &Copy, why: String) -> Ending {
    match is_second(copy) {
        true => Ending::failed(why),
        false => Ending::Rejected(why),
    }
}

/// What the last try leads to, once its orders are over. None when there is
/// something left to try. `is_last` says that there is no other try after it,
/// and `is_seen_as_now` see there.
pub fn after_try(
    copy: &Copy,
    progress: &Progress,
    is_last: bool,
    is_seen_as_now: bool,
) -> Option<Ending> {
    if copy.filled_units >= copy.units {
        return Some(Ending::Done);
    }
    if !progress.is_finished {
        return Some(Ending::Unknown);
    }
    if let Some(why) = &progress.rejected {
        return Some(rejected(copy, why.clone()));
    }
    let why = || copy.message.clone().unwrap_or_default();
    let failed = |kind| Some(Ending::Failed { kind, why: why() });
    let last = copy.tries.last()?;
    let refused = match last.refusal.as_deref().map(then) {
        None | Some(Then::TryAgain) => None,
        Some(Then::Rejected) => Some(rejected(copy, why())),
        Some(Then::GiveUp | Then::Closed) => failed(AlertKind::ExitNeeded),
        Some(Then::LogIn) => failed(AlertKind::LoginNeeded),
        Some(Then::AskForAccess) => failed(AlertKind::AccessRemoved),
        // Nothing is known of the units that were counted since.
        Some(Then::Flat | Then::Turned { .. }) if !is_seen_as_now => None,
        Some(Then::Flat) => Some(Ending::Flat),
        Some(Then::Turned { was_sent }) => Some(Ending::Turned { was_sent }),
        Some(Then::NobodyKnows) => Some(Ending::Unknown),
    };
    let spent = || match last.refusal {
        Some(_) => why(),
        None => format!("It did not fill in {} tries.", copy.tries.len()),
    };
    refused.or_else(|| is_last.then(|| Ending::failed(spent())))
}

/// The copy with its end.
fn ended(copy: &Copy, ending: &Ending) -> Copy {
    let is_partly = copy.filled_units > 0;
    let unsent = match ending {
        Ending::Failed { .. } | Ending::Rejected(_) | Ending::HeldBack => CopyState::Rejected,
        _ => CopyState::Skipped,
    };
    Copy {
        state: match ending {
            Ending::Unknown => CopyState::Unknown,
            Ending::Done => CopyState::Copied,
            _ if is_partly => CopyState::PartlyCopied,
            _ => unsent,
        },
        reason: match ending {
            Ending::NothingToSend(_) => Some(SkipReason::BelowOneLot),
            Ending::ClosedBefore => Some(SkipReason::ClosedBefore),
            Ending::Flat => Some(SkipReason::AlreadyFlat),
            Ending::Turned { .. } => Some(SkipReason::PositionTurned),
            Ending::Dropped(reason) => Some(*reason),
            Ending::Done
            | Ending::Failed { .. }
            | Ending::Rejected(_)
            | Ending::HeldBack
            | Ending::Unknown => None,
        },
        message: match ending {
            Ending::Failed { why, .. } | Ending::Rejected(why) => Some(why.clone()),
            Ending::HeldBack => Some(HELD_BACK.to_string()),
            _ => copy.message.clone(),
        },
        ..copy.clone()
    }
}

/// The same with what leaves `book`, which has it. When the account was seen
/// without its units, all that is held of the position goes.
pub fn ended_in_book(copy: &Copy, ending: &Ending, book: &Book) -> Copy {
    let copy = ended(copy, ending);
    if !ending.are_units_gone() {
        return copy;
    }
    let gone = copied_units(book, &copy.follower, &copy.key).abs();
    Copy {
        is_written_off: true,
        found_gone: gone,
        ..copy
    }
}

/// The same for an exit of an earlier book. The copy itself says what became of
/// its units, as no book does.
pub fn ended_without_book(copy: &Copy, ending: &Ending) -> Copy {
    // The account was seen without them.
    let are_gone = ending.are_units_gone();
    Copy {
        is_left_behind: !are_gone,
        is_written_off: copy.is_written_off || are_gone,
        found_gone: if are_gone {
            units_left(copy, copy.units)
        } else {
            0
        },
        ..ended(copy, ending)
    }
}

#[cfg(test)]
mod tests {
    use tradinx_core::ExitTry;

    use super::super::progress::progress;
    use super::super::samples::exit;
    use super::*;

    /// Units that were counted after the try may still be there.
    #[test]
    fn flat_and_turned_count_only_while_no_fill_was_counted_since() {
        for code in ["already_flat", "position_turned"] {
            let last = ExitTry {
                is_answered: true,
                refusal: Some(code.into()),
                ..ExitTry::default()
            };
            let copy = Copy {
                tries: vec![last],
                ..exit()
            };
            let ending = |is_last, is_seen_as_now| {
                after_try(&copy, &progress(&copy, &[]), is_last, is_seen_as_now)
            };
            assert!(ending(false, true).unwrap().are_units_gone(), "{code}");
            assert!(ending(false, false).is_none(), "{code} is asked again");
            let failed = ending(true, false).unwrap();
            assert!(matches!(failed, Ending::Failed { .. }), "{code}");
        }
    }

    #[test]
    fn units_of_an_earlier_book_are_left_behind_unless_they_are_gone() {
        let dropped = Ending::Dropped(SkipReason::TurnedOnAgain);
        for (ending, are_left) in [(Ending::Flat, false), (dropped, true)] {
            let after = ended_without_book(&exit(), &ending);
            let is = (after.is_left_behind, after.is_written_off);
            assert_eq!(is, (are_left, !are_left));
            assert_eq!(after.found_gone, if are_left { 0 } else { 150 });
        }
    }
}
