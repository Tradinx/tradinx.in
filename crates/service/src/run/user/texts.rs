//! What alerts say about the login and the feed.

use std::collections::BTreeSet;

use tradinx_core::{AccountId, Book, Follower, LeadDiffers, PositionKey, Setup};

use super::access_back::LeftOver;
use crate::alerts::{Alert, AlertKind};
use crate::open::{copied_units, off_first, units_at, SOLD, UNSEEN};

/// About the whole account, so there is one however many exits wait.
pub fn exit_waits(account: &AccountId, key: &PositionKey) -> Alert {
    let text = format!(
        "The broker needs a new login for account {}. An exit of {} waits for it. Log in to the \
         broker in Cirrus. After that it is sent by itself while the setup that copies to this \
         account is on. If you cannot log in, exit the copied units in your broker's app. But {}",
        account.0,
        key.instrument.0,
        off_first("the setup that copies to this account is")
    );
    Alert {
        account: Some(account.clone()),
        ..of_the_user(AlertKind::LoginNeeded, text)
    }
}

/// About every account of the user.
fn of_the_user(kind: AlertKind, text: String) -> Alert {
    Alert {
        kind,
        setup_id: None,
        account: None,
        key: None,
        copy_id: None,
        text,
        units: None,
        is_sold: false,
        lead_holds: None,
        uncounted: 0,
        cause: None,
        unsaved: Vec::new(),
    }
}

pub fn access_removed(left: &LeftOver) -> Alert {
    let off = match left.not_off.is_empty() {
        true => "so all setups were turned off.".to_string(),
        false => format!("so copying has stopped. {}", not_off(left)),
    };
    let open = match left.open.is_empty() {
        true => NOTHING_OPEN.to_string(),
        false => format!(
            "These copied units still count as open, and nothing closes them now: {}. \
             {CLOSE_THERE}",
            left.open.join(", ")
        ),
    };
    let text = format!(
        "Cirrus does not accept the login any more, {off} {open} Log in with Cirrus again before \
         you turn a setup on. After that you can say here that you have taken care of the units."
    );
    about_the_access(left, text)
}

/// The next login.
pub fn access_is_back(left: &LeftOver) -> Alert {
    let off = match left.not_off.is_empty() {
        true => String::new(),
        false => format!(" {}", not_off(left)),
    };
    let open = match left.open.is_empty() {
        true => NOTHING_OPEN.to_string(),
        false => format!(
            "These copied units still count as open, and nothing closes them now: {}. Compare them \
             with the positions of the leads in your broker's app. {CLOSE_THERE} Choose \"Done\" \
             once you have taken care of all of them: then the setups do not count them any more. \
             A setup that you turn on again does not know them any more either, and never exits \
             them.",
            left.open.join(", ")
        ),
    };
    let text = format!(
        "{BACK}, but the setups that were turned off with the old login stay off.{off} What their \
         leads did meanwhile was not copied, and that includes exits. {open}"
    );
    about_the_access(left, text)
}

/// The setups in `unsaved` are what the next service must know.
fn about_the_access(left: &LeftOver, text: String) -> Alert {
    Alert {
        unsaved: left.ids().into_iter().map(|id| (id, 0)).collect(),
        ..of_the_user(AlertKind::AccessRemoved, text)
    }
}

const NOTHING_OPEN: &str = "No copied units are open.";

fn not_off(left: &LeftOver) -> String {
    let names: Vec<&str> = left.not_off.values().map(String::as_str).collect();
    format!(
        "These setups could not be saved as turned off: {}. They copy and exit nothing all the \
         same, and it is tried again by itself. Until then this alert comes back.",
        names.join(", ")
    )
}

/// Whoever closes what an exit of before has closed trades units of their own. For
/// bought and sold units at once.
const CLOSE_THERE: &str =
    "Those that you have closed yourself already need nothing more. If you do not want the \
     others, first cancel every open order for them in your broker's app. Then look how many are \
     still there, because an exit that had begun before may have closed some, and close them: \
     exit those that were bought, and buy back those that were sold.";

const BACK: &str = "Cirrus accepts the login again";

pub fn is_told_as_back(alert: &Alert) -> bool {
    alert.kind == AlertKind::AccessRemoved && alert.text.starts_with(BACK)
}

pub fn copying_failed(setup: &Setup) -> Alert {
    let text = format!(
        "Copying from account {} has stopped working, because a trade of this lead could not be \
         saved. It is tried again by itself. Until then nothing that this lead does is copied, \
         and that includes exits. Check the positions of the followers in your broker's app. If \
         you exit something there, {}",
        setup.lead.0,
        off_first("this setup is")
    );
    of_the_lead(setup, text)
}

/// Copying goes on, but a trade from before was never saved.
pub fn exit_may_be_missing(setup: &Setup) -> Alert {
    let text = format!(
        "A trade of account {} could not be copied, so an exit may be missing in its followers. \
         New trades are copied again. Compare the positions of the followers with those of this \
         lead in your broker's app, exit there what should not be open any more, and then choose \
         \"Done\". But {}",
        setup.lead.0,
        off_first("this setup is")
    );
    of_the_lead(setup, text)
}

/// `lead` is None when that cannot be read either.
pub fn setup_unreadable(setup_id: &str, lead: Option<&AccountId>) -> Alert {
    let what = match lead {
        Some(lead) => format!("The setup of lead account {}", lead.0),
        None => format!("The setup {setup_id}"),
    };
    let text = format!(
        "{what} cannot be read in the database of this service, so nothing that its lead does is \
         copied, and that includes exits. It is tried again by itself. Check the positions of its \
         followers in your broker's app, and tell whoever runs this service. If you exit something \
         there, tell them that too, so that the setup is repaired as one that is turned off: \
         {UNSEEN}"
    );
    Alert {
        setup_id: Some(setup_id.to_string()),
        account: lead.cloned(),
        ..of_the_user(AlertKind::CopyingFailed, text)
    }
}

/// Nobody can say whether this follower has reached its daily loss.
pub fn day_unreadable(account: &AccountId) -> Alert {
    let text = format!(
        "What account {} has lost today cannot be read in the database of this service, so \
         nobody knows whether it has reached its daily loss. It gets no new copies until that can \
         be read again or the day is over. Exits go on. Tell whoever runs this service.",
        account.0
    );
    Alert {
        account: Some(account.clone()),
        ..of_the_user(AlertKind::CopyingFailed, text)
    }
}

pub fn copy_unreadable(setup_id: Option<&str>, followers: &BTreeSet<&AccountId>) -> Alert {
    let names: Vec<&str> = followers.iter().map(|name| name.0.as_str()).collect();
    let of = match names.is_empty() {
        true => String::new(),
        false => format!(" in {}", names.join(", ")),
    };
    let text = format!(
        "A copied order{of} cannot be read in the database of this service, so nobody follows it: \
         it can still fill, and an exit may be missing. Compare your positions in your broker's app \
         with those of the lead, and tell whoever runs this service. If you exit something there, \
         {}",
        off_first(match setup_id {
            Some(_) => "this setup is",
            None => "your setups are",
        })
    );
    Alert {
        setup_id: setup_id.map(String::from),
        ..of_the_user(AlertKind::CopyUnreadable, text)
    }
}

pub fn copying_stopped() -> Alert {
    let text = format!(
        "Copying has stopped working for all of your setups, because this service fails again and \
         again. Until it works, nothing that a lead does is copied, and that includes exits. It is \
         tried again by itself. Check the positions of your followers in your broker's app. If you \
         exit something there, {}",
        off_first("your setups are")
    );
    of_the_user(AlertKind::CopyingStopped, text)
}

/// `accounts` says which followers to compare with which lead. With `is_out` the
/// access is gone, so nothing is copied whatever works.
pub fn copying_works_again(accounts: &[String], is_out: bool) -> Alert {
    let what = if is_out { WORKS_WITHOUT } else { WORKS_AGAIN };
    let text = format!(
        "{what} Copying had stopped on an earlier day, and nobody can see any more what the \
         leads did until then. So an exit may be missing. Compare the positions in \
         your broker's app: {}. Exit there what should not be open any more, and then choose \
         \"Done\". But {}",
        accounts.join("; "),
        off_first("the setups of these leads are")
    );
    of_the_user(AlertKind::CopyingStopped, text)
}

const WORKS_AGAIN: &str = "Copying works again.";
/// Also true after the next login, when the alert is still open.
const WORKS_WITHOUT: &str = "This service runs again, and all setups were turned off because \
                             Cirrus did not accept the login any more.";

pub fn is_told_as_working(alert: &Alert) -> bool {
    let is_working = |text: &&str| alert.text.starts_with(text);
    alert.kind == AlertKind::CopyingStopped && [WORKS_AGAIN, WORKS_WITHOUT].iter().any(is_working)
}

fn of_the_lead(setup: &Setup, text: String) -> Alert {
    Alert {
        setup_id: Some(setup.id.clone()),
        account: Some(setup.lead.clone()),
        ..of_the_user(AlertKind::CopyingFailed, text)
    }
}

pub fn daily_loss(setup: &Setup, follower: &Follower) -> Alert {
    let of = follower.daily_loss;
    let of = of.map_or_else(String::new, |loss| format!(" of {}", loss.normalize()));
    let text = format!(
        "Account {} has reached its daily loss{} with copied trades. It gets no new copies \
         until tomorrow, and its open entries are cancelled. Exits go on.",
        follower.account.0, of
    );
    Alert {
        setup_id: Some(setup.id.clone()),
        account: Some(follower.account.clone()),
        ..of_the_user(AlertKind::DailyLoss, text)
    }
}

fn of_a_position(units: i64) -> String {
    let side = if units < 0 { SOLD } else { "" };
    format!("{}{side}", units.abs())
}

/// The lead does not hold what its orders say.
pub fn position_changed(setup: &Setup, book: &Book, differs: &LeadDiffers) -> Alert {
    let (lead, key) = (&setup.lead, &differs.key);
    let units = setup.followers.iter().map(|follower| {
        let units = copied_units(book, &follower.account, key);
        (&follower.account, units)
    });
    let held = units.filter(|(_, units)| *units != 0);
    let held: Vec<String> = held
        .map(|(account, units)| units_at(account, key, units))
        .collect();
    let open = match held.is_empty() {
        true => "No follower holds copied units of it.".to_string(),
        false => format!(
            "These copied units stay open, and no exit was sent for them: {}.",
            held.join(", ")
        ),
    };
    let text = format!(
        "Lead account {} holds {} of {} at the broker, but {} by the orders that were copied. \
         Something changed the position without a trade that could be copied. {open} Compare the \
         positions in your broker's app, and then choose \"Done\" to go on from what the lead \
         holds now. Until then no new entries of {} are copied. Exits go on.",
        lead.0,
        of_a_position(differs.held),
        key.instrument.0,
        of_a_position(differs.expected),
        key.instrument.0
    );
    Alert {
        setup_id: Some(setup.id.clone()),
        account: Some(lead.clone()),
        key: Some(key.clone()),
        lead_holds: Some(differs.held),
        ..of_the_user(AlertKind::PositionChanged, text)
    }
}

pub fn feed_lost() -> Alert {
    let text = format!(
        "There is no live connection to Cirrus. Until it is back, nothing that the lead does is \
         copied, and that includes exits. Check your positions in your broker's app. If you exit \
         something there, {}",
        off_first("your setups are")
    );
    of_the_user(AlertKind::FeedLost, text)
}

#[cfg(test)]
mod tests {
    use tradinx_core::{InstrumentId, Product, SetupState};

    use super::*;

    #[test]
    fn a_lead_that_has_sold_short_is_told_without_a_sign() {
        let account = |name: &str| AccountId(name.into());
        let setup = Setup {
            id: "S1".into(),
            user: "U1".into(),
            lead: account("L"),
            state: SetupState::On,
            followers: Vec::new(),
            combine_ms: None,
        };
        let differs = LeadDiffers {
            key: PositionKey {
                instrument: InstrumentId("I1".into()),
                product: Product::Mis,
            },
            expected: 25,
            held: -75,
        };
        let text = position_changed(&setup, &Book::begin("S1", &[], &[]), &differs).text;
        let said = "holds 75 (sold, to be bought back) of I1 at the broker, but 25 by the orders";
        assert!(text.contains(said), "{text}");
    }

    /// The alert stays until the login, also when the setup is turned off.
    #[test]
    fn an_exit_that_waits_is_sent_by_itself_only_while_the_setup_is_on() {
        let key = PositionKey {
            instrument: InstrumentId("I1".into()),
            product: Product::Mis,
        };
        let text = exit_waits(&AccountId("F".into()), &key).text;
        let when = "sent by itself while the setup that copies to this account is on.";
        assert!(text.contains(when), "{text}");
    }

    /// See the same test of the alerts about open units.
    #[test]
    fn whoever_may_exit_units_is_told_to_turn_the_setups_off_first() {
        let account = AccountId("F".into());
        let key = PositionKey {
            instrument: InstrumentId("I1".into()),
            product: Product::Mis,
        };
        let setup = Setup {
            id: "S1".into(),
            user: "U1".into(),
            lead: AccountId("L".into()),
            followers: Vec::new(),
            state: SetupState::On,
            combine_ms: None,
        };
        let names = BTreeSet::from([&account]);
        let texts = [
            exit_waits(&account, &key),
            copying_failed(&setup),
            exit_may_be_missing(&setup),
            copy_unreadable(Some("S1"), &names),
            copy_unreadable(None, &names),
            copying_stopped(),
            copying_works_again(&["F".into()], false),
            copying_works_again(&["F".into()], true),
            feed_lost(),
            setup_unreadable("S1", None),
        ];
        for alert in texts {
            let text = alert.text;
            assert!(
                text.contains("turned off: this service does not see"),
                "{text}"
            );
        }
    }
}
