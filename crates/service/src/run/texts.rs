//! What alerts say: what happened, what is still open, and what the user can do.

use tradinx_core::{Copy, HoldsLess, Side};

use crate::alerts::{Alert, AlertKind};
use crate::open::units_at;

/// `units` of the instrument in the account of this copy.
pub fn units_of(copy: &Copy, units: i64) -> String {
    units_at(&copy.follower, &copy.key, units)
}

pub fn alert(copy: &Copy, kind: AlertKind, text: String) -> Alert {
    Alert {
        kind,
        setup_id: Some(copy.setup_id.clone()),
        account: Some(copy.follower.clone()),
        key: Some(copy.key.clone()),
        copy_id: Some(copy.id.clone()),
        text,
        units: None,
        is_sold: false,
        lead_holds: None,
        uncounted: 0,
        cause: None,
        unsaved: Vec::new(),
    }
}

pub fn unknown_entry(copy: &Copy) -> Alert {
    let text = format!(
        "Cirrus did not say what became of the order for {}. {} of them are known to have \
         filled. The order is looked for until the end of the day. Check your broker\'s app, and \
         then choose \"Done\".",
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

pub fn holds_less(copy: &Copy, less: &HoldsLess) -> Alert {
    let side = match less.side {
        Side::Buy => "long",
        Side::Sell => "short",
    };
    let text = format!(
        "An order filled late and closed copied units. Account {} now holds {} {side} units of \
         {}, and its share would be {}. Nothing corrects that. Choose \"Done\" when you \
         have seen it.",
        copy.follower.0,
        less.units,
        copy.key.instrument.0,
        less.share.round_dp(2).normalize()
    );
    alert(copy, AlertKind::HoldsLess, text)
}

/// The entry was left out because `units` that are not copied are on the other side.
pub fn own_units(copy: &Copy, units: i64) -> Alert {
    let text = format!(
        "An entry of {} was not copied. The account shows {} that this setup has not copied, and \
         the entry would have closed them. As long as it shows them, no entry on the other side \
         is copied. For a short time after an exit they can be units that the exit has closed: \
         some brokers show that late. It is best to follow with an account that has no positions of your own. \
         Choose \"Done\" when you have seen it.",
        units_of(copy, copy.side.sign() * copy.units),
        units_of(copy, -copy.side.sign() * units)
    );
    alert(copy, AlertKind::EntryLeftOut, text)
}
