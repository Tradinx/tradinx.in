//! What the alerts about open units say.

use tradinx_core::{AccountId, Copy, PositionKey, Side};

use super::words::{Words, NOT_AMONG, SOLD};
use super::{is_from_before, Cause};
use crate::alerts::{Alert, AlertKind};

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
    /// True for a short position.
    pub is_sold: bool,
    /// False when the account gets no exits any more.
    pub is_copying: bool,
    /// True while "Exit all" goes on.
    pub is_leaving: bool,
}

/// Units with the sign of their side.
fn signed(units: i64, is_sold: bool) -> i64 {
    match is_sold {
        true => -units,
        false => units,
    }
}

impl Place<'_> {
    /// True for what is told about this position in the book of now.
    pub(super) fn is_of(&self, alert: &Alert) -> bool {
        !is_from_before(alert)
            && alert.setup_id.as_deref() == Some(self.setup_id)
            && alert.account.as_ref() == Some(self.account)
            && alert.key.as_ref() == Some(self.key)
    }

    /// `units` without a sign.
    fn units(&self, units: i64) -> String {
        units_at(self.account, self.key, signed(units, self.is_sold))
    }

    fn words(&self) -> &'static Words {
        Words::of(self.is_sold)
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
            is_sold: self.is_sold,
            lead_holds: None,
            uncounted: 0,
            cause: None,
            unsaved: Vec::new(),
        }
    }

    pub(super) fn left(&self, cause: Cause, left: Left, copy_id: Option<String>) -> Alert {
        let (open, words) = (self.units(left.units), self.words());
        let is_all = left.by_hand >= left.units;
        let kind = match &cause {
            Cause::Late(_) => AlertKind::LateFillNotExited,
            Cause::Failed(_)
            | Cause::Rejected(_)
            | Cause::HeldBack
            | Cause::Stopped
            | Cause::NoExit
            | Cause::Asked
            | Cause::StillHeld(_) => AlertKind::ExitNeeded,
        };
        let text = match &cause {
            Cause::HeldBack => held_back(&open, left.by_hand, words, is_all),
            Cause::Rejected(why) if is_all && self.is_leaving => rejected(&open, why, words),
            Cause::Failed(why) | Cause::Rejected(why) if is_all => {
                failed_by_hand(&open, why, words)
            }
            // Nothing exits the others either.
            Cause::Failed(why) | Cause::Rejected(why) if !self.is_copying => {
                failed_at_last(&open, why, words)
            }
            Cause::NoExit | Cause::Asked | Cause::StillHeld(_) if is_all => {
                only_by_hand(&open, words)
            }
            Cause::Rejected(why) => rejected(&open, why, words) + &some_by_hand(left.by_hand),
            Cause::Failed(why) => failed(&open, why, words) + &some_by_hand(left.by_hand),
            Cause::NoExit | Cause::Asked | Cause::StillHeld(_) => {
                no_exit(&open, words) + &some_by_hand(left.by_hand)
            }
            Cause::Stopped => stopped(&open, words),
            Cause::Late(units) => late(&open, *units, words),
        };
        Alert {
            cause: Some(cause),
            ..self.alert(kind, copy_id, Some(left.units), text)
        }
    }

    /// Nobody knows whether the exit has closed these.
    pub(super) fn in_doubt(&self, copy_id: &str, units: i64) -> Alert {
        let words = self.words();
        let next = match self.is_copying {
            true => while_it_is_looked_for(words),
            false => format!(
                "They may still be open, and nothing {} now, because copying was stopped. Check \
                 the position in your broker's app. {}",
                words.exits,
                words.look_and_exit()
            ),
        };
        let text = format!(
            "Nobody answered what became of the exit of {}. {next}",
            self.units(units)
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
             nothing {}, because the setup does not know them any more.{held} {}",
            self.words().exits,
            self.words().exit_there("")
        );
        let copy_id = copy_id.map(str::to_string);
        self.alert(AlertKind::LeftBehind, copy_id, units, text)
    }

    /// The same of an exit that nobody knows the end of.
    pub(super) fn behind_in_doubt(&self, copy_id: &str, units: i64) -> Alert {
        let text = format!(
            "The setup was turned on again or deleted, and nobody knows what became of an exit from \
             before. {} may still be open, and nothing {}. {}",
            self.units(units),
            self.words().exits,
            self.words().exit_there("they are open and ")
        );
        let copy_id = Some(copy_id.to_string());
        self.alert(AlertKind::LeftBehind, copy_id, Some(units), text)
    }

    /// `units` that the user was told to exit, and that an order has closed after all.
    pub(super) fn closed_late(&self, exit: &Copy, units: i64, sale: Sale) -> Alert {
        let (_, done, _) = acts(exit);
        let units_at = units_at(self.account, self.key, units);
        // A short position ends with an order that buys.
        let own = match exit.side {
            Side::Sell => {
                "If you had already exited them yourself, these were units of your own."
            }
            Side::Buy => {
                "If you had already bought them back yourself, they were bought twice, and you hold \
                 that many more now."
            }
        };
        let what = match sale {
            Sale::Lost => format!(
                "An order of an exit that seemed never to have reached the broker has filled \
                 late: it has {done} {units_at}. They were named as still open."
            ),
            Sale::Earlier => format!(
                "An order from before the setup was turned on again or deleted has filled late: \
                 it has {done} {units_at}. They were named as still open."
            ),
            Sale::Done => format!(
                "An order of an exit without a known result has filled after you had chosen \
                 \"Done\" for it: it has {done} {units_at}."
            ),
            Sale::Stopped => format!(
                "An exit had already left when copying was stopped, and it has {done} {units_at}."
            ),
        };
        let text = format!(
            "{what} {own} Compare that with the position in your broker's app, and then choose \
             \"Done\"."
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
    /// One without a known result, whose units the user had said are done.
    Done,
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
    /// False once it is deleted. No exit follows then.
    pub has_setup: bool,
}

/// One alert for all of them, also when they fill one after the other.
pub fn too_much(exit: &Copy, units: TooMany) -> Alert {
    let too_many = exit.closed_too_many + units.maybe - exit.known_too_many;
    let uncounted = if units.has_setup { too_many.max(0) } else { 0 };
    let what = [
        Some(match units.certain {
            0 => "An old order of an exit has filled or may have filled.".to_string(),
            certain => closed_too_many(exit, certain),
        }),
        (units.maybe > 0).then(|| maybe_too_many(exit, units.maybe)),
        Some("Compare that with the position in your broker's app.".to_string()),
        Some(match uncounted {
            0 => "Then choose \"Done\".".to_string(),
            units => still_counted(exit, units),
        }),
    ];
    let what: Vec<String> = what.into_iter().flatten().collect();
    Alert {
        uncounted,
        ..exited_too_much(exit, what.join(" "))
    }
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
fn maybe_too_many(exit: &Copy, units: i64) -> String {
    let (_, done, before) = acts(exit);
    let open = units_at(&exit.follower, &exit.key, units);
    let were_gone = exit.is_written_off || exit.found_gone > 0;
    let what = match were_gone {
        true => format!(
            " that were {before} later, and nobody can say when they filled or whether they did"
        ),
        false => ", and nobody can say whether they were".to_string(),
    };
    format!("{open} may have been {done} by it{what}.")
}

/// No order says that these are gone, so only the user can.
fn still_counted(exit: &Copy, units: i64) -> String {
    let (act, done, _) = acts(exit);
    format!(
        "The setup still counts {} as held, so the next exit can {act} as many again. If they are \
         gone, choose \"Done\": then they count as {done}. If they are still there, close this \
         without a change.",
        units_at(&exit.follower, &exit.key, units)
    )
}

/// The account did not have the units of the exit any more, and they have left the book.
/// Orders that TradinX has not placed can explain all of them.
///
/// It names no open units: nobody knows whether they are.
pub fn gone_unseen(exit: &Copy, is_explained: bool) -> Alert {
    let gone = units_at(
        &exit.follower,
        &exit.key,
        -exit.side.sign() * exit.found_gone,
    );
    let (closed, closed_them, same) = match exit.side {
        Side::Sell => ("exited", "exited them", "sell"),
        Side::Buy => ("bought back", "bought them back", "buy"),
    };
    if is_explained {
        let text = format!(
            "{gone} were not there any more when they were to be {closed}: they were closed by an \
             order in your broker's app or in Cirrus. The setup does not count them any more. If \
             that is right, there is nothing to do but to choose \"Done\"."
        );
        return told_of(exit, AlertKind::ClosedElsewhere, text);
    }
    let text = format!(
        "The account held fewer units than were copied: {gone} were missing when they were to be \
         {closed}. The setup does not count them any more, and nothing closes them from now on. If \
         you have {closed_them} yourself, choose \"Done\". If you have not, compare this with the \
         orders in your broker's app. When no order there has closed them, units of your own on \
         the other side hide them: then they are still open. To close them, {same} as many there, \
         and then choose \"Done\"."
    );
    told_of(exit, AlertKind::HeldFewer, text)
}

fn exited_too_much(exit: &Copy, text: String) -> Alert {
    told_of(exit, AlertKind::ExitedTooMuch, text)
}

/// About one exit, without a number that is worked out.
fn told_of(exit: &Copy, kind: AlertKind, text: String) -> Alert {
    Alert {
        kind,
        setup_id: Some(exit.setup_id.clone()),
        account: Some(exit.follower.clone()),
        key: Some(exit.key.clone()),
        copy_id: Some(exit.id.clone()),
        text,
        units: None,
        is_sold: exit.side == Side::Buy,
        lead_holds: None,
        uncounted: 0,
        cause: None,
        unsaved: Vec::new(),
    }
}

/// The exit may still show up.
fn while_it_is_looked_for(words: &Words) -> String {
    format!(
        "The orders of it are looked for until the end of the day. Once it is clear that there were \
         none, the next exit follows by itself. Only when you had asked for this one with \"Exit \
         now\" you are told instead what is still open. If you do not want to wait for that, \
         choose \"Done\" first: then nothing here {} any more. After that check the position in \
         your broker's app, cancel every open order for them there, and {} as far as they are \
         still open. {NOT_AMONG}",
        words.exits, words.exit
    )
}

/// `why` is a whole sentence, often from Cirrus.
fn failed(open: &str, why: &str, words: &Words) -> String {
    format!(
        "The exit did not go through: {} {open} are still to be exited. It is tried again by \
         itself: with the next exit of the lead, when the market opens next, or after a new \
         connection to Cirrus. You do not have to wait for that. {}",
        sentence(why),
        words.choose()
    )
}

/// While one more try follows. The user must not be faster, or it could take units
/// of their own. When nothing came of it, this is still true.
fn rejected(open: &str, why: &str, words: &Words) -> String {
    format!(
        "The broker has rejected the exit: {} {open} are still to be exited. One more try follows \
         by itself within seconds. Do nothing by hand before it has ended. If this alert is still \
         open after two minutes: {}",
        sentence(why),
        words.choose()
    )
}

/// The same once nothing tries it again.
fn failed_at_last(open: &str, why: &str, words: &Words) -> String {
    format!(
        "The exit did not go through: {} {open} are still to be exited, and nothing {} now, \
         because copying was stopped. {}",
        sentence(why),
        words.exits,
        words.choose()
    )
}

/// While the order can still close them, "Exit now" waits for it too. The rules exit
/// the units after it, but not those that go only by hand.
fn held_back(open: &str, by_hand: i64, words: &Words, is_all: bool) -> String {
    let start = format!(
        "{open} are still to be exited, and an order of an earlier exit that is still open at the \
         broker can close them. Cancel it in your broker's app."
    );
    match (is_all, by_hand) {
        (true, _) => format!("{start} Once it is over, {}", lower(&words.choose())),
        (false, by_hand) => format!(
            "{start} After that the next exit follows by itself, so do not {} as well.{}",
            words.exit,
            some_by_hand(by_hand)
        ),
    }
}

fn lower(sentence: &str) -> String {
    let mut chars = sentence.chars();
    let first = chars.next().map(|first| first.to_ascii_lowercase());
    first.into_iter().chain(chars).collect()
}

fn failed_by_hand(open: &str, why: &str, words: &Words) -> String {
    format!(
        "The exit did not go through: {} {open} are still to be exited, and it is not tried again \
         by itself. {}",
        sentence(why),
        words.choose()
    )
}

fn only_by_hand(open: &str, words: &Words) -> String {
    format!(
        "{open} are still open, and nothing {} by itself: the position of the lead has changed \
         without a trade that could be copied, copying had stopped, or an exit that you asked \
         for has ended without them. {}",
        words.exits,
        words.choose()
    )
}

/// Added to a text that tells the user to wait for the others.
fn some_by_hand(units: i64) -> String {
    match units {
        0 => String::new(),
        1 => " 1 of them goes only with \"Exit now\".".to_string(),
        _ => format!(" {units} of them go only with \"Exit now\"."),
    }
}

fn stopped(open: &str, words: &Words) -> String {
    format!(
        "Copying was stopped before everything was exited. {open} are still to be exited, and \
         nothing {} now. {}",
        words.exits,
        words.choose()
    )
}

fn no_exit(open: &str, words: &Words) -> String {
    format!(
        "{open} are still to be exited, and no exit is on its way for them. They go with a later \
         one, at the latest when the lead closes all that it holds of it. You do not have to wait \
         for that. {}",
        words.choose()
    )
}

/// `units` have filled late. With 0 an order has only ended, without closing them.
fn late(open: &str, units: i64, words: &Words) -> String {
    let why = match units {
        0 => "",
        _ => ", because an order filled late",
    };
    format!(
        "{open} are still open after this account has stopped copying{why}. Nothing {} now. {}",
        words.exits,
        words.choose()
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
