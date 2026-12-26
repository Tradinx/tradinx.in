//! What alerts say: what happened, what is still open, and what the user can do.

use tradinx_core::{Copy, HoldsLess, Side};

use crate::alerts::{Alert, AlertKind};

/// `units` of the instrument in the account of this copy.
pub fn units_of(copy: &Copy, units: i64) -> String {
    let name = match units {
        1 => "unit",
        _ => "units",
    };
    format!(
        "{units} {name} of {} in account {}",
        copy.key.instrument.0, copy.follower.0
    )
}

pub fn alert(copy: &Copy, kind: AlertKind, text: String) -> Alert {
    Alert {
        kind,
        setup_id: Some(copy.setup_id.clone()),
        account: Some(copy.follower.clone()),
        key: Some(copy.key.clone()),
        copy_id: Some(copy.id.clone()),
        text,
    }
}

pub fn unknown_entry(copy: &Copy) -> Alert {
    let text = format!(
        "Cirrus did not say what became of the order for {}. {} of them are known to have \
         filled. The order is looked for until the end of the day. Check your broker\'s app.",
        units_of(copy, copy.units),
        copy.filled_units
    );
    alert(copy, AlertKind::UnknownResult, text)
}

pub fn still_open(copy: &Copy) -> Alert {
    let text = format!(
        "The order for {} could not be cancelled and can still fill. Cancel it in your \
         broker\'s app if you do not want it.",
        units_of(copy, copy.units - copy.filled_units)
    );
    alert(copy, AlertKind::StillOpen, text)
}

pub fn access_removed(copy: &Copy) -> Alert {
    let text = format!(
        "Cirrus does not accept the login any more, so the order for {} was not sent. Log in \
         with Cirrus again.",
        units_of(copy, copy.units)
    );
    alert(copy, AlertKind::AccessRemoved, text)
}

/// `units` filled late, and the follower had stopped copying by then.
pub fn left_open(copy: &Copy, units: i64) -> Alert {
    let text = format!(
        "{} are still open after this account has stopped copying, because an order filled \
         late. Nothing exits them. Exit them yourself if you do not want them.",
        units_of(copy, units)
    );
    alert(copy, AlertKind::LateFillNotExited, text)
}

pub fn holds_less(copy: &Copy, less: &HoldsLess) -> Alert {
    let side = match less.side {
        Side::Buy => "long",
        Side::Sell => "short",
    };
    let text = format!(
        "An order filled late and closed copied units. Account {} now holds {} {side} units of \
         {}, and its share would be {}. Nothing is bought back.",
        copy.follower.0,
        less.units,
        copy.key.instrument.0,
        less.share.round_dp(2).normalize()
    );
    alert(copy, AlertKind::HoldsLess, text)
}
