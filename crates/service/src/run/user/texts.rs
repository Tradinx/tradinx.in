//! What alerts say about the login and the feed.

use std::collections::BTreeSet;

use tradinx_core::{AccountId, Book, Follower, LeadDiffers, PositionKey, Setup};

use crate::alerts::{Alert, AlertKind};
use crate::open::{copied_units, units_at};

/// About the whole account, so there is one however many exits wait.
pub fn exit_waits(account: &AccountId, key: &PositionKey) -> Alert {
    let text = format!(
        "The broker needs a new login for account {}. An exit of {} waits for it. Log in to the \
         broker in Cirrus, or close the position in your broker's app.",
        account.0, key.instrument.0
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
        cause: None,
        unsaved: Vec::new(),
    }
}

/// `held` names the copied units that are open.
pub fn access_removed(held: &[String]) -> Alert {
    let open = match held.is_empty() {
        true => "No copied units are open.".to_string(),
        false => format!(
            "These copied units are still open, and nothing closes them now: {}. Close them in \
             your broker's app.",
            held.join(", ")
        ),
    };
    let text = format!(
        "Cirrus does not accept the login any more, so all setups were turned off. {open} Log in \
         with Cirrus again before you turn a setup on."
    );
    of_the_user(AlertKind::AccessRemoved, text)
}

pub fn copying_failed(setup: &Setup) -> Alert {
    let text = format!(
        "Copying from account {} has stopped working, because a trade of this lead could not be \
         saved. It is tried again by itself. Until then nothing that this lead does is copied, \
         and that includes exits. Check the positions of the followers in your broker's app.",
        setup.lead.0
    );
    of_the_lead(setup, text)
}

/// Copying goes on, but a trade from before was never saved.
pub fn exit_may_be_missing(setup: &Setup) -> Alert {
    let text = format!(
        "A trade of account {} could not be copied, so an exit may be missing in its followers. \
         New trades are copied again. Compare the positions of the followers with those of this \
         lead in your broker's app, close what should not be open any more, and then mark this as \
         done.",
        setup.lead.0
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
         followers in your broker's app, and tell whoever runs this service."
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
         with those of the lead, and tell whoever runs this service."
    );
    Alert {
        setup_id: setup_id.map(String::from),
        ..of_the_user(AlertKind::CopyUnreadable, text)
    }
}

pub fn copying_stopped() -> Alert {
    let text = "Copying has stopped working for all of your setups, because this service fails \
                again and again. Until it works, nothing that a lead does is copied, and that \
                includes exits. It is tried again by itself. Check the positions of your followers \
                in your broker's app."
        .to_string();
    of_the_user(AlertKind::CopyingStopped, text)
}

/// `accounts` says which followers to compare with which lead.
pub fn copying_works_again(accounts: &[String]) -> Alert {
    let text = format!(
        "{WORKS_AGAIN} But it had stopped on an earlier day, and nobody can see any more what the \
         leads did until it worked again. So an exit may be missing. Compare the positions in \
         your broker's app: {}. Close what should not be open any more, and then mark this as \
         done.",
        accounts.join("; ")
    );
    of_the_user(AlertKind::CopyingStopped, text)
}

const WORKS_AGAIN: &str = "Copying works again.";

pub fn is_told_as_working(alert: &Alert) -> bool {
    alert.kind == AlertKind::CopyingStopped && alert.text.starts_with(WORKS_AGAIN)
}

fn of_the_lead(setup: &Setup, text: String) -> Alert {
    Alert {
        setup_id: Some(setup.id.clone()),
        account: Some(setup.lead.clone()),
        ..of_the_user(AlertKind::CopyingFailed, text)
    }
}

pub fn daily_loss(setup: &Setup, follower: &Follower) -> Alert {
    let text = format!(
        "Account {} has reached its daily loss of {} with copied trades. It gets no new copies \
         until tomorrow, and its open entries are cancelled. Exits go on.",
        follower.account.0,
        follower.daily_loss.normalize()
    );
    Alert {
        setup_id: Some(setup.id.clone()),
        account: Some(follower.account.clone()),
        ..of_the_user(AlertKind::DailyLoss, text)
    }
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
         holds now.",
        lead.0, differs.held, key.instrument.0, differs.expected
    );
    Alert {
        setup_id: Some(setup.id.clone()),
        account: Some(lead.clone()),
        key: Some(key.clone()),
        ..of_the_user(AlertKind::PositionChanged, text)
    }
}

pub fn feed_lost() -> Alert {
    let text = "There is no live connection to Cirrus. Until it is back, nothing that the lead \
                does is copied, and that includes exits. Check your positions in your broker's app."
        .to_string();
    of_the_user(AlertKind::FeedLost, text)
}
