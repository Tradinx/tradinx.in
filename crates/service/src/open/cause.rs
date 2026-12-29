//! Why units are open that nothing closes. The user is told it with them.

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cause {
    /// The last exit did not go through. Holds what was said about that.
    Failed(String),
    /// The broker has rejected the last exit, and one more follows within seconds.
    Rejected(String),
    /// An order of an earlier exit is still open and can close them. They are
    /// exited by themselves once it is over, so the user must not do it too.
    HeldBack,
    /// The follower does not copy any more, so it gets no exits.
    Stopped,
    /// The follower copies, and no exit is on its way for these. They were not
    /// in the last one, or the lead closed them while it was stopped.
    NoExit,
    /// So many units have filled after their entry was given up, and the
    /// follower had stopped by then.
    Late(i64),
    /// The user has asked for the exit of all that was named. It is only news, and in
    /// no alert.
    Asked,
    /// Only of `LeftBehind`. So many of the units were not to be exited yet,
    /// because the lead still held its own when the book ended.
    StillHeld(i64),
}

impl Cause {
    /// False when the user is told that the units are exited by themselves.
    pub(crate) fn is_for_the_user(&self) -> bool {
        *self != Cause::HeldBack
    }

    fn late_units(&self) -> Option<i64> {
        match self {
            Cause::Late(units) => Some(*units),
            _ => None,
        }
    }
}

/// True for what stays the reason while the follower copies.
fn is_of_an_exit(cause: &Cause) -> bool {
    matches!(
        cause,
        Cause::Failed(_) | Cause::Rejected(_) | Cause::HeldBack
    )
}

/// `new` is why the save that is made now leaves units open, and `told` what an
/// open alert says, with its number. `left` are the units that nothing closes, and `most` those
/// that are held besides the ones that an exit may close.
///
/// Late units of a follower that has stopped are open even while the lead still
/// holds its own: nobody asked for them any more.
pub fn cause_and_units(
    is_copying: bool,
    (new, told): (Option<&Cause>, Option<(&Cause, i64)>),
    (left, most): (i64, i64),
) -> (Cause, i64) {
    let ended = new.filter(|cause| is_of_an_exit(cause));
    let told_units = told.map(|(_, units)| units);
    let told = told.map(|(cause, _)| cause);
    if is_copying {
        let ended = ended.or(told.filter(|cause| is_of_an_exit(cause)));
        return (ended.cloned().unwrap_or(Cause::NoExit), left);
    }
    // Nothing exits them any more when the order is over.
    let failed = ended.filter(|cause| **cause != Cause::HeldBack);
    let late = [new, told].map(|cause| cause.and_then(Cause::late_units));
    match late {
        [None, None] => (failed.cloned().unwrap_or(Cause::Stopped), left),
        // Nothing has filled late, and it is known why these are open.
        [Some(0), None] if told_units == Some(left) => (
            told.filter(|told| !is_of_an_exit(told))
                .cloned()
                .unwrap_or(Cause::Stopped),
            left,
        ),
        [new, told] => {
            let late = new.unwrap_or(0) + told.unwrap_or(0);
            (Cause::Late(late), left.max(late.min(most)))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed() -> Cause {
        Cause::Failed("Why.".into())
    }

    #[test]
    fn a_follower_that_copies_is_told_why_the_last_exit_failed() {
        let why = |new: Option<&Cause>, told: Option<&Cause>| {
            let told = told.map(|told| (told, 75));
            cause_and_units(true, (new, told), (75, 150))
        };
        assert_eq!(why(Some(&failed()), None), (failed(), 75));
        assert_eq!(why(None, Some(&failed())), (failed(), 75));
        for other in [Cause::Late(75), Cause::Stopped, Cause::NoExit] {
            assert_eq!(why(Some(&other), None), (Cause::NoExit, 75));
            assert_eq!(why(None, Some(&other)), (Cause::NoExit, 75));
        }
    }

    #[test]
    fn units_that_an_order_holds_back_wait_only_while_the_follower_copies() {
        let held = Cause::HeldBack;
        let why = |is_copying, new: Option<&Cause>, told: Option<&Cause>| {
            let told = told.map(|told| (told, 75));
            cause_and_units(is_copying, (new, told), (75, 150)).0
        };
        assert_eq!(why(true, Some(&held), Some(&failed())), held);
        assert_eq!(why(true, Some(&Cause::Late(0)), Some(&held)), held);
        assert_eq!(why(true, Some(&failed()), Some(&held)), failed());
        assert_eq!(why(false, Some(&held), None), Cause::Stopped);
        assert_eq!(
            why(false, Some(&Cause::Late(0)), Some(&held)),
            Cause::Stopped
        );
    }

    #[test]
    fn a_follower_that_has_stopped_is_not_told_to_wait_for_an_exit() {
        let why = |new: Option<&Cause>, told: Option<&Cause>| {
            let told = told.map(|told| (told, 75));
            cause_and_units(false, (new, told), (75, 150))
        };
        assert_eq!(why(None, None), (Cause::Stopped, 75));
        assert_eq!(why(None, Some(&failed())), (Cause::Stopped, 75));
        assert_eq!(why(Some(&failed()), None), (failed(), 75));
    }

    #[test]
    fn late_units_add_up_and_are_never_more_than_are_held() {
        let units = |new, told, left, most| {
            let causes = (Some(&Cause::Late(new)), Some((&Cause::Late(told), told)));
            cause_and_units(false, causes, (left, most))
        };
        assert_eq!(units(75, 75, 0, 300), (Cause::Late(150), 150));
        assert_eq!(units(75, 75, 0, 75), (Cause::Late(150), 75));
        assert_eq!(units(0, 75, 150, 300), (Cause::Late(75), 150));
    }

    #[test]
    fn an_order_that_ends_only_changes_the_cause_with_the_number() {
        let units = |told, left| {
            let causes = (Some(&Cause::Late(0)), Some((&Cause::Stopped, told)));
            cause_and_units(false, causes, (left, 150))
        };
        assert_eq!(units(75, 75), (Cause::Stopped, 75));
        assert_eq!(units(75, 150), (Cause::Late(0), 150));
    }
}
