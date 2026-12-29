//! A sold option without the bought one that a follower has missed.

use tradinx_core::{CopyState, Side, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::daily_loss::{turn_off, turn_on_again};
use crate::house::*;

/// The new book of a setup must not forget it.
#[tokio::test]
async fn what_was_missed_counts_after_off_and_on() {
    let house = House::new("cover_off_on", &["F1"]).await;
    for name in [INSTRUMENT, OTHER] {
        house.fake().change_instrument(name, |found| {
            found.underlying_symbol = Some("X".into());
            found.option_type = Some("CE".into());
            found.expiry = Some("2027-01-28".into());
        });
    }
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    let code = "invalid_request";
    house
        .fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    house.lead_of("L1", OTHER, Side::Buy, 75);
    let is_refused = || async {
        let entries = house.entries("F1").await;
        entries.len() == 1 && entries[0].state == CopyState::Rejected
    };
    house.until("it was not refused", is_refused).await;

    turn_off(&house).await;
    turn_on_again(&house, &service).await;
    house.lead(Side::Sell, 75);

    let is_over = || async {
        let entries = house.entries("F1").await;
        let mut left = entries.iter().filter_map(|copy| copy.reason);
        left.any(|reason| reason == SkipReason::CoverMissed)
    };
    house.until("it was not left out", is_over).await;
    assert_eq!(house.position("F1"), 0);
}
