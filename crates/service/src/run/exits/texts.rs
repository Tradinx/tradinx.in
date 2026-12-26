//! What alerts say about exits.

use tradinx_core::Copy;

use super::super::texts::{alert, units_of};
use crate::alerts::{Alert, AlertKind};

/// `units` are all that should have been exited by now, not only those of this
/// exit. `why` is a whole sentence, often from Cirrus.
pub fn exit_needed(copy: &Copy, units: i64, why: &str) -> Alert {
    let text = format!(
        "The exit did not go through: {} {} still to be exited. Exit them in your broker's app, \
         or wait: they are tried again with the next exit of the lead, or when the market \
         opens next.",
        sentence(why),
        units_of(copy, units)
    );
    alert(copy, AlertKind::ExitNeeded, text)
}

/// The follower or the setup was stopped before `units` were exited.
pub fn dropped(copy: &Copy, units: i64) -> Alert {
    let text = format!(
        "Copying was stopped before an exit was sent. {} still to be exited, and nothing exits \
         them now. Exit them in your broker's app if you do not want them.",
        units_of(copy, units)
    );
    alert(copy, AlertKind::ExitNeeded, text)
}

/// About the whole account.
pub fn login_needed(copy: &Copy) -> Alert {
    let text = format!(
        "The broker needs a new login for account {}. Until then nothing can be exited there. \
         Log in to the broker in Cirrus.",
        copy.follower.0
    );
    Alert {
        key: None,
        ..alert(copy, AlertKind::LoginNeeded, text)
    }
}

/// About the whole account.
pub fn access_removed(copy: &Copy) -> Alert {
    let text = format!(
        "Cirrus does not accept the login any more, so nothing can be exited in account {}. \
         Log in with Cirrus again.",
        copy.follower.0
    );
    Alert {
        key: None,
        ..alert(copy, AlertKind::AccessRemoved, text)
    }
}

/// `units` are all that should have been exited by now, with those of this
/// exit.
pub fn unknown_exit(copy: &Copy, units: i64) -> Alert {
    let text = format!(
        "Nobody answered what became of the exit of {} units. {} of them are known to have \
         filled. {} may still have to be exited. The orders are looked for until the end of the \
         day. Check the position in your broker's app before you exit anything.",
        copy.units,
        copy.filled_units,
        units_of(copy, units)
    );
    alert(copy, AlertKind::UnknownResult, text)
}

pub fn turned(copy: &Copy, was_sent: bool) -> Alert {
    let held = units_of(copy, copy.units - copy.filled_units);
    let key = &copy.key.instrument.0;
    let what = match was_sent {
        true => "The exit reached a position on the other side and may have closed units of it",
        false => "The position is on the other side now, so nothing was sent",
    };
    let text = format!(
        "{what}. The exit was for {held}, and they are not there any more. Check the position \
         in {key} in your broker's app."
    );
    alert(copy, AlertKind::PositionTurned, text)
}

pub fn protection_left(copy: &Copy) -> Alert {
    let text = format!(
        "{} was exited in account {}, but Cirrus could not remove a stop or target of it. It may \
         still be working and could open a new position. Remove it in Cirrus or at the broker.",
        copy.key.instrument.0, copy.follower.0
    );
    alert(copy, AlertKind::ProtectionLeft, text)
}

/// The order of a lost exit has shown up. `units` of it were not held from
/// copying any more.
pub fn exited_too_much(copy: &Copy, units: i64) -> Alert {
    let text = format!(
        "An order of an exit filled after its units were gone. {} were closed that were not \
         copied. Check the position in your broker's app.",
        units_of(copy, units)
    );
    alert(copy, AlertKind::ExitedTooMuch, text)
}

fn sentence(why: &str) -> String {
    let why = why.trim();
    match why {
        "" => "There was no reason given.".to_string(),
        why if why.ends_with(['.', '!', '?']) => why.to_string(),
        why => format!("{why}."),
    }
}
