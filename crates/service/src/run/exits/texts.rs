//! What alerts say about exits.

use tradinx_core::{Copy, Side};

use super::super::texts::{alert, units_of};
use crate::alerts::{Alert, AlertKind};
use crate::open::units_at;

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

/// `copy` has ended, and every copied unit of the position has left the book with it.
/// Also those that the lead still holds: nobody can say whether they are in a position
/// on the other side, and an exit for them later could close units of the user's own.
pub fn turned(copy: &Copy, was_sent: bool) -> Alert {
    let what = match was_sent {
        true => "The exit reached a position on the other side and may have closed units of it",
        false => "The position is on the other side now, so nothing was sent",
    };
    let units = match copy.found_gone {
        0 => copy.units - copy.filled_units,
        gone => gone,
    };
    // An exit is on the other side of what it closes.
    let counted = units_at(&copy.follower, &copy.key, -copy.side.sign() * units);
    let (exits, exited, exit) = match copy.side {
        Side::Sell => ("exits", "exited", "exit"),
        Side::Buy => ("buys back", "bought back", "buy back"),
    };
    let text = format!(
        "{what}. The setup had still counted {counted}. It does not count them any more, also not \
         those that the lead still holds, and nothing {exits} any of them from now on. If you have \
         not {exited} them yourself, they are still a part of this position, together with \
         units of your own. Compare that with your broker's app, {exit} there what you do \
         not want, and then choose \"Done\"."
    );
    alert(copy, AlertKind::PositionTurned, text)
}

/// `units` can still fill, although the account had none of the copied units any
/// more.
pub fn still_open(copy: &Copy, units: i64) -> Alert {
    let text = format!(
        "An order of an exit is still open at the broker, although its units are not in the \
         account any more. It can still close {}, which would not be copied ones. It is \
         cancelled as soon as the broker allows that. Cancel it in your broker's app if you can.",
        units_of(copy, units)
    );
    alert(copy, AlertKind::UnknownResult, text)
}

/// The exit was settled as never placed, so its units may have been exited by
/// another one.
pub fn open_after_all(copy: &Copy, units: i64) -> Alert {
    let text = format!(
        "An exit that seemed never to have reached the broker has an order that is still open at \
         the broker. It can still close {}. They may have been exited again already, and then \
         these would be others. It is cancelled as soon as the broker allows that. Cancel it in \
         your broker's app if you can.",
        units_of(copy, units)
    );
    alert(copy, AlertKind::UnknownResult, text)
}

/// Nobody knows whether this exit has placed an order, and the account had none
/// of the copied units any more.
pub fn unseen(copy: &Copy) -> Alert {
    let what = match copy.side {
        Side::Sell => "sell units that were bought since",
        Side::Buy => "buy units that were sold since",
    };
    let text = format!(
        "Nobody answered an exit of {} in account {}, and its order was not found. The units it \
         was for are not in the account any more, so an order that is still open may still \
         {what}. Look for it in your broker's app and cancel it there.",
        copy.key.instrument.0, copy.follower.0
    );
    alert(copy, AlertKind::UnknownResult, text)
}

pub fn protection_left(copy: &Copy) -> Alert {
    let text = format!(
        "{} was exited in account {}, but Cirrus could not remove a stop or target of it. It may \
         still be working and could open a new position. Remove it in Cirrus or at the broker, and \
         then choose \"Done\".",
        copy.key.instrument.0, copy.follower.0
    );
    alert(copy, AlertKind::ProtectionLeft, text)
}
