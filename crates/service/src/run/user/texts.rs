//! What alerts say about the login and the feed.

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
