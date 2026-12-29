//! What the alerts say as soon as a follower gets no exits any more. The next
//! save of the book can be days away, and until then nobody may be told to wait
//! for an exit.

use tradinx_core::Setup;

use super::texts::Left;
use super::{is_from_before, place, Cause, Place};
use crate::alerts::{Alert, AlertKind};

/// `setup` as it is from now on, and `open` all its open alerts that were worked
/// out here. Units and copies stay what they are.
pub fn of_a_stop(setup: &Setup, open: &[Alert]) -> Vec<Alert> {
    let worked_out = open.iter().filter(|alert| !is_from_before(alert));
    let stopped = worked_out.filter_map(|alert| {
        let new = after_a_stop(setup, alert)?;
        (new.text != alert.text).then_some(new)
    });
    stopped.collect()
}

fn after_a_stop(setup: &Setup, alert: &Alert) -> Option<Alert> {
    let (account, key) = (alert.account.as_ref()?, alert.key.as_ref()?);
    if setup.is_copying(account) {
        return None;
    }
    let place: Place<'_> = place(&setup.id, account, key);
    match alert.kind {
        AlertKind::ExitNeeded => {
            // The text is the same for units that go only by hand.
            let left = Left {
                units: alert.units?,
                by_hand: 0,
            };
            Some(place.left(Cause::Stopped, left, alert.copy_id.clone()))
        }
        AlertKind::UnknownResult => Some(place.in_doubt(alert.copy_id.as_deref()?, alert.units?)),
        _ => None,
    }
}
