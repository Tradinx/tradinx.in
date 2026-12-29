//! What the alerts about open units say.

use tradinx_core::{AccountId, Copy, PositionKey, Side};

use super::{is_from_before, Cause};
use crate::alerts::{Alert, AlertKind};

/// TradinX does not see what is exited by hand, so only this ends the alert.
const MARK: &str = "Mark this as done once you have exited them.";
/// For every text that names units which an earlier alert can have named: nobody
/// but the user knows that they are the same ones.
pub const EXITED: &str = "If you have exited them yourself already, only mark this as done.";
/// The alert before can have named fewer of them.
pub const EXITED_SOME: &str = "If you have exited some of them, exit only the others.";

/// Why nothing may be exited by hand in a setup that is on.
pub const UNSEEN: &str = "this service does not see what you exit, and would otherwise exit as \
                          many again later, also units of your own.";

/// For every text after which a user may exit units by hand. `which` setups, with
/// "is" or "are". Turning a setup on again begins a new book, and its alert names
/// what the old one still had.
pub fn off_first(which: &str) -> String {
    format!("make sure first that {which} turned off: {UNSEEN}")
}

/// An order from before can still be open at the broker, and it would exit as many
/// again.
pub const CANCEL_AND_EXIT: &str =
    "If you do not want them, first cancel every open order for them in \
                            your broker's app, and then exit them there.";

/// For units that nothing exits any more.
fn only_by_the_user() -> String {
    format!("{EXITED} {EXITED_SOME} {CANCEL_AND_EXIT} {MARK}")
}

/// `units` of the instrument in the account. With a sign they are sold ones.
pub fn units_at(account: &AccountId, key: &PositionKey, units: i64) -> String {
    let name = match units.abs() {
        1 => "unit",
        _ => "units",
    };
    let side = if units < 0 { SOLD } else { "" };
    format!(
        "{} {name} of {} in account {}{side}",
        units.abs(),
        key.instrument.0,
        account.0
    )
}

/// After the number of units of a short position.
pub const SOLD: &str = " (sold, to be bought back)";

/// Units that nothing closes.
#[derive(Clone, Copy)]
pub(super) struct Left {
    pub units: i64,
    /// Those of them that go only when the user asks for it.
    pub by_hand: i64,
}

/// A position in one setup.
#[derive(Clone, Copy)]
pub struct Place<'a> {
    pub setup_id: &'a str,
    pub account: &'a AccountId,
    pub key: &'a PositionKey,
    /// False when the account gets no exits any more.
    pub is_copying: bool,
}

impl Place<'_> {
    /// True for what is told about this position in the book of now.
    pub(super) fn is_of(&self, alert: &Alert) -> bool {
        !is_from_before(alert)
            && alert.setup_id.as_deref() == Some(self.setup_id)
            && alert.account.as_ref() == Some(self.account)
            && alert.key.as_ref() == Some(self.key)
    }

    fn units(&self, units: i64) -> String {
        units_at(self.account, self.key, units)
    }

    fn alert(
        &self,
        kind: AlertKind,
        copy_id: Option<String>,
        units: Option<i64>,
        text: String,
    ) -> Alert {
        Alert {
            kind,
            setup_id: Some(self.setup_id.to_string()),
            account: Some(self.account.clone()),
            key: Some(self.key.clone()),
            copy_id,
            text: if units == Some(0) {
                String::new()
            } else {
                text
            },
            units,
            cause: None,
            unsaved: Vec::new(),
        }
    }

    pub(super) fn left(&self, cause: Cause, left: Left, copy_id: Option<String>) -> Alert {
        let open = self.units(left.units);
        let is_all = left.by_hand >= left.units;
        let kind = match &cause {
            Cause::Late(_) => AlertKind::LateFillNotExited,
            Cause::Failed(_)
            | Cause::HeldBack
            | Cause::Stopped
            | Cause::NoExit
            | Cause::StillHeld(_) => AlertKind::ExitNeeded,
        };
        let text = match &cause {
            Cause::HeldBack => held_back(&open),
            Cause::Failed(why) if is_all => failed_by_hand(&open, why),
            // Nothing exits the others either.
            Cause::Failed(why) if !self.is_copying => failed_at_last(&open, why),
            Cause::NoExit | Cause::StillHeld(_) if is_all => only_by_hand(&open),
            Cause::Failed(why) => failed(&open, why) + &some_by_hand(left.by_hand),
            Cause::NoExit | Cause::StillHeld(_) => no_exit(&open) + &some_by_hand(left.by_hand),
            Cause::Stopped => stopped(&open),
            Cause::Late(_) => late(&open),
        };
        Alert {
            cause: Some(cause),
            ..self.alert(kind, copy_id, Some(left.units), text)
        }
    }

    /// Nobody knows whether the exit has closed these.
    pub(super) fn in_doubt(&self, copy_id: &str, units: i64) -> Alert {
        let next = match self.is_copying {
            true => {
                "They may still have to be exited. The orders are looked for until the end of the \
                 day, and once it is clear that there were none, the units are exited by \
                 themselves. If you do not want to wait for that, check the position and the open \
                 orders in your broker's app before you exit anything there."
                    .to_string()
            }
            false => format!(
                "They may still be open, and nothing exits them now, because copying was stopped. \
                 Check the position in your broker's app. {}",
                only_by_the_user()
            ),
        };
        let text = format!(
            "Nobody answered what became of the exit of {}. {next} But {}",
            self.units(units),
            off_first("the setup is")
        );
        let (kind, copy_id) = (AlertKind::UnknownResult, Some(copy_id.to_string()));
        self.alert(kind, copy_id, Some(units), text)
    }

    /// `units` from before the setup was turned on again, None when nobody has
    /// worked them out. The lead still held `not_due` of them.
    pub(super) fn behind(&self, copy_id: Option<&str>, units: Option<i64>, not_due: i64) -> Alert {
        let open = match units {
            Some(units) => format!("{} are still open", self.units(units)),
            None => format!(
                "Copied units of {} in account {} may still be open",
                self.key.instrument.0, self.account.0
            ),
        };
        let held = match not_due {
            0 => String::new(),
            units => format!(" The lead still held {units} of them then."),
        };
        let text = format!(
            "The setup was turned on again or deleted before everything was exited. {open}, and \
             nothing exits them, because the setup does not know them any more.{held} {EXITED} \
             {EXITED_SOME} Otherwise check the position in your broker's app and exit them there if \
             you do not want them. {MARK}"
        );
        let copy_id = copy_id.map(str::to_string);
        self.alert(AlertKind::LeftBehind, copy_id, units, text)
    }

    /// The same of an exit that nobody knows the end of.
    pub(super) fn behind_in_doubt(&self, copy_id: &str, units: i64) -> Alert {
        let text = format!(
            "The setup was turned on again or deleted, and nobody knows what became of an exit from \
             before. {} may still be open, and nothing exits them. {EXITED} {EXITED_SOME} Otherwise \
             check the position in your broker's app and exit them there if they are open and you do \
             not want them. {MARK}",
            self.units(units)
        );
        let copy_id = Some(copy_id.to_string());
        self.alert(AlertKind::LeftBehind, copy_id, Some(units), text)
    }

    /// `units` that the user was told to exit, and that an order has closed after all.
    pub(super) fn closed_late(&self, exit: &Copy, units: i64, sale: Sale) -> Alert {
        let ((_, done, _), units_at) = (acts(exit), self.units(units));
        let what = match sale {
            Sale::Lost => format!(
                "An order of an exit that seemed never to have reached the broker has filled \
                 late: it has {done} {units_at}. They were named as still open."
            ),
            Sale::Earlier => format!(
                "An order from before the setup was turned on again or deleted has filled late: \
                 it has {done} {units_at}. They were named as still open."
            ),
            Sale::Stopped => format!(
                "An exit had already left when copying was stopped, and it has {done} {units_at}."
            ),
        };
        let text = format!(
            "{what} If you had already exited them yourself, these were units of your own. \
             Compare that with the position in your broker's app, and mark this as done."
        );
        let copy_id = Some(exit.id.clone());
        self.alert(AlertKind::LeftBehindClosed, copy_id, Some(units), text)
    }
}

/// Which order has closed units although the user was told to exit them.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sale {
    /// One that seemed never to have been placed. The book still had them.
    Lost,
    /// One from before the setup was turned on again or deleted.
    Earlier,
    /// One that had left when the follower was stopped, the setup turned off or the
    /// access removed. Nobody can call that back.
    Stopped,
}

/// Units that an exit has closed and that were not to be exited any more.
#[derive(Clone, Copy)]
pub struct TooMany {
    pub certain: i64,
    /// The account was seen empty, so its order may have filled before that.
    /// When it has filled only now, it closed units that were bought later. So
    /// may one have that was open when its day ended. An exit that was settled as
    /// never placed may have closed the ones that it was for.
    pub maybe: i64,
    /// True when the certain ones come off no book, so nothing knows that they
    /// are gone.
    pub are_uncounted: bool,
    /// False once it is deleted. No exit follows then.
    pub has_setup: bool,
}

/// One alert for all of them, also when they fill one after the other.
pub fn too_much(exit: &Copy, units: TooMany) -> Alert {
    let (act, ..) = acts(exit);
    let uncounted = units.certain > 0 && units.are_uncounted && units.has_setup;
    let what = [
        Some(match units.certain {
            0 => "An old order of an exit has filled or may have filled.".to_string(),
            certain => closed_too_many(exit, certain),
        }),
        uncounted.then(|| {
            format!("The setup does not count them, so the next exit can {act} as many again.")
        }),
        (units.maybe > 0).then(|| maybe_too_many(exit, units)),
        Some("Compare that with the position in your broker's app.".to_string()),
    ];
    let what: Vec<String> = what.into_iter().flatten().collect();
    exited_too_much(exit, what.join(" "))
}

/// What the exit does, what it has done, and what had been done before with the
/// units that it was not for.
fn acts(exit: &Copy) -> (&'static str, &'static str, &'static str) {
    match exit.side {
        Side::Sell => ("sell", "sold", "bought"),
        Side::Buy => ("buy", "bought", "sold"),
    }
}

fn closed_too_many(exit: &Copy, units: i64) -> String {
    let of = |units| units_at(&exit.follower, &exit.key, units);
    // Everything else had filled before it was taken for never placed.
    let after_all = exit.filled_units - (exit.units - exit.never_placed);
    match exit.never_placed {
        0 => format!(
            "An order of an exit filled after its units had been exited or were gone. {} were \
             closed that should have stayed.",
            of(units)
        ),
        _ => format!(
            "An exit that seemed never to have reached the broker has filled after all: {}. Some \
             or all of them had been exited already or were not copied.",
            of(after_all)
        ),
    }
}

/// Nobody knows here how many of them are still held.
fn maybe_too_many(exit: &Copy, units: TooMany) -> String {
    let (_, done, before) = acts(exit);
    let next = match units.has_setup {
        true => format!(" Those that still count as held would be {done} again by the next exit."),
        false => String::new(),
    };
    let open = units_at(&exit.follower, &exit.key, units.maybe);
    let were_gone = exit.is_written_off || exit.found_gone > 0;
    let what = match were_gone {
        true => format!(
            " that were {before} later, and nobody can say when they filled or whether they did"
        ),
        false => ", and nobody can say whether they were".to_string(),
    };
    format!("{open} may have been {done} by it{what}.{next}")
}

fn exited_too_much(exit: &Copy, text: String) -> Alert {
    Alert {
        kind: AlertKind::ExitedTooMuch,
        setup_id: Some(exit.setup_id.clone()),
        account: Some(exit.follower.clone()),
        key: Some(exit.key.clone()),
        copy_id: Some(exit.id.clone()),
        text,
        units: None,
        cause: None,
        unsaved: Vec::new(),
    }
}

/// `why` is a whole sentence, often from Cirrus.
fn failed(open: &str, why: &str) -> String {
    format!(
        "The exit did not go through: {} {open} are still to be exited. They are tried again by \
         themselves: with the next exit of the lead, when the market opens next, or after a new \
         connection to Cirrus. If you do not want to wait for that, exit them in your broker's \
         app. But {}",
        sentence(why),
        off_first("the setup is")
    )
}

/// The same once nothing tries it again.
fn failed_at_last(open: &str, why: &str) -> String {
    format!(
        "The exit did not go through: {} {open} are still to be exited, and nothing exits them \
         now, because copying was stopped. {} But {}",
        sentence(why),
        only_by_the_user(),
        off_first("the setup is")
    )
}

fn held_back(open: &str) -> String {
    format!(
        "{open} are still to be exited, and an order of an earlier exit that is still open at the \
         broker can close them. Cancel it in your broker's app. The units are then exited by \
         themselves, so do not exit them as well."
    )
}

fn failed_by_hand(open: &str, why: &str) -> String {
    format!(
        "The exit did not go through: {} {open} are still to be exited, and it is not tried again \
         by itself. Choose \"Exit now\" again, or exit them in your broker's app.",
        sentence(why)
    )
}

fn only_by_hand(open: &str) -> String {
    format!(
        "The position of the lead has changed without a trade that could be copied. {open} are \
         still open, and nothing exits them by itself. Choose \"Exit now\", or exit them in your \
         broker's app."
    )
}

/// Added to a text that tells the user to wait for the others.
fn some_by_hand(units: i64) -> String {
    match units {
        0 => String::new(),
        _ => format!(
            " {units} of them go only with \"Exit now\", because the position of the lead has \
             changed without a trade that could be copied."
        ),
    }
}

fn stopped(open: &str) -> String {
    format!(
        "Copying was stopped before everything was exited. {open} are still to be exited, and \
         nothing exits them now. {} But {}",
        only_by_the_user(),
        off_first("the setup is")
    )
}

fn no_exit(open: &str) -> String {
    format!(
        "{open} are still to be exited, and no exit is on its way for them. They go with a later \
         one, at the latest when the lead closes all that it holds of it. If you do not want to \
         wait for that, exit them in your broker's app. But {}",
        off_first("the setup is")
    )
}

fn late(open: &str) -> String {
    format!(
        "{open} are still open after this account has stopped copying, because an order filled \
         late. Nothing exits them now. {} But {}",
        only_by_the_user(),
        off_first("the setup is")
    )
}

fn sentence(why: &str) -> String {
    let why = why.trim();
    match why {
        "" => "There was no reason given.".to_string(),
        why if why.ends_with(['.', '!', '?']) => why.to_string(),
        why => format!("{why}."),
    }
}
