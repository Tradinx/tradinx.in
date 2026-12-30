//! The stop of a follower that has lost too much today, and its end.

use std::collections::BTreeMap;

use chrono::{Days, NaiveDate};
use rust_decimal::Decimal;

use crate::setup::{Follower, FollowerState, Setup, SetupState};
use crate::types::AccountId;

impl Follower {
    pub(crate) fn has_lost_its_limit(&self, day_pnl: Decimal) -> bool {
        self.daily_loss.is_some_and(|loss| day_pnl <= -loss)
    }

    fn with_state(&self, state: FollowerState) -> Follower {
        Follower {
            state,
            ..self.clone()
        }
    }
}

/// Pauses each follower until tomorrow that has reached its daily loss, and
/// names those that were not paused before. Exits go on. A pause that the user
/// chose has no end, so it stays as it is. An account that is not in `day_pnl`
/// has lost nothing.
pub fn stop_for_loss(
    setup: &Setup,
    day_pnl: &BTreeMap<AccountId, Decimal>,
    today: NaiveDate,
) -> (Setup, Vec<AccountId>) {
    let until = Some(today + Days::new(1));
    changed(setup, |follower| {
        let pnl = day_pnl.get(&follower.account)?;
        let is_on = follower.state == FollowerState::On || is_wait_over(follower, today);
        let is_hit = setup.state != SetupState::Off && is_on && follower.has_lost_its_limit(*pnl);
        is_hit.then_some(FollowerState::Paused { until })
    })
}

/// Turns each follower on again whose pause has reached its day, and names them.
pub fn resume(setup: &Setup, today: NaiveDate) -> (Setup, Vec<AccountId>) {
    changed(setup, |follower| {
        is_wait_over(follower, today).then_some(FollowerState::On)
    })
}

fn is_wait_over(follower: &Follower, today: NaiveDate) -> bool {
    matches!(follower.state, FollowerState::Paused { until: Some(day) } if day <= today)
}

/// The setup with the new states, and the accounts that got one.
fn changed(
    setup: &Setup,
    state: impl Fn(&Follower) -> Option<FollowerState>,
) -> (Setup, Vec<AccountId>) {
    let new = setup
        .followers
        .iter()
        .map(|follower| match state(follower) {
            Some(state) => (follower.with_state(state), true),
            None => (follower.clone(), false),
        });
    let new: Vec<(Follower, bool)> = new.collect();
    let named = new.iter().filter(|(_, is_new)| *is_new);
    let accounts = named.map(|(follower, _)| follower.account.clone());
    let accounts = accounts.collect();
    let setup = Setup {
        followers: new.into_iter().map(|(follower, _)| follower).collect(),
        ..setup.clone()
    };
    (setup, accounts)
}
