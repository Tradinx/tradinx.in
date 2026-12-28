//! What alerts say about the login and the feed.

use tradinx_core::{AccountId, PositionKey, Setup};

use crate::alerts::{Alert, AlertKind};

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

fn of_the_lead(setup: &Setup, text: String) -> Alert {
    Alert {
        setup_id: Some(setup.id.clone()),
        account: Some(setup.lead.clone()),
        ..of_the_user(AlertKind::CopyingFailed, text)
    }
}

pub fn feed_lost() -> Alert {
    let text = "There is no live connection to Cirrus. Until it is back, nothing that the lead \
                does is copied, and that includes exits. Check your positions in your broker's app."
        .to_string();
    of_the_user(AlertKind::FeedLost, text)
}
