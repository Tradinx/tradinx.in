//! What alerts say about exits.

use tradinx_core::Copy;

use super::super::texts::{alert, units_of};
use crate::alerts::{Alert, AlertKind};

fn open_units(copy: &Copy) -> i64 {
    copy.units - copy.filled_units
}

/// `why` is a whole sentence, often from Cirrus.
pub fn exit_needed(copy: &Copy, why: &str) -> Alert {
    let text = format!(
        "The exit did not go through: {} {} still to be exited. Exit them in your broker's app, \
         or wait: they are tried again with the next exit of the lead, or when the market \
         opens next.",
        sentence(why),
        units_of(copy, open_units(copy))
    );
    alert(copy, AlertKind::ExitNeeded, text)
}

pub fn login_needed(copy: &Copy, why: &str) -> Alert {
    let text = format!(
        "The broker needs a new login: {} {} still to be exited. Log in to the broker in \
         Cirrus, and they are tried again.",
        sentence(why),
        units_of(copy, open_units(copy))
    );
    alert(copy, AlertKind::LoginNeeded, text)
}

pub fn access_removed(copy: &Copy) -> Alert {
    let text = format!(
        "Cirrus does not accept the login any more. {} still to be exited. Log in with Cirrus \
         again, or exit them in your broker's app.",
        units_of(copy, open_units(copy))
    );
    alert(copy, AlertKind::AccessRemoved, text)
}

pub fn unknown_exit(copy: &Copy) -> Alert {
    let text = format!(
        "Nobody answered what became of the exit of {}. {} of them are known to have filled. \
         Its orders are looked for until the end of the day. Check the position in your \
         broker's app before you exit anything.",
        units_of(copy, copy.units),
        copy.filled_units
    );
    alert(copy, AlertKind::UnknownResult, text)
}

pub fn turned(copy: &Copy, was_sent: bool) -> Alert {
    let (held, key) = (units_of(copy, open_units(copy)), &copy.key.instrument.0);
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

fn sentence(why: &str) -> String {
    let why = why.trim();
    match why {
        "" => "There was no reason given.".to_string(),
        why if why.ends_with(['.', '!', '?']) => why.to_string(),
        why => format!("{why}."),
    }
}
