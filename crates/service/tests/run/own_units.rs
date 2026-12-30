//! Units in the account of a follower that are not copied. An entry never closes them.

use tradinx::alerts::AlertKind;
use tradinx_core::{Copy, CopyState, Side, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::daily_loss::turn_on_again;
use crate::exit_now::until_position;
use crate::exit_seen::in_another_setup;
use crate::house::*;
use crate::repeats::turn_off;

async fn ended_entry(house: &House, count: usize) -> Copy {
    let is_over = || has_ended(house, count);
    house.pass_until("the entry has not ended", is_over).await;
    house.entries("F1").await.pop().unwrap()
}

async fn has_ended(house: &House, count: usize) -> bool {
    let entries = house.entries("F1").await;
    let is_open = |copy: &Copy| matches!(copy.state, CopyState::Pending | CopyState::Sent);
    entries.len() == count && !entries.iter().any(is_open)
}

#[tokio::test]
async fn an_entry_does_not_close_units_of_the_user() {
    let (house, mut service) = House::on("own_other_side", &["F1", "F2"]).await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    house.looked_at().await;

    house.lead(Side::Sell, 75);

    let entry = ended_entry(&house, 1).await;
    assert_eq!(entry.reason, Some(SkipReason::HoldsOtherSide));
    assert_eq!((house.position("F1"), house.held("F1").await), (75, 0));
    house.until_held_of("F2", INSTRUMENT, -75).await;
    let told = house.until_alert(AlertKind::EntryLeftOut).await.alert;
    let part = "75 units of I1 in account F1";
    assert!(told.text.contains(part), "{}", told.text);
    assert_eq!(service.told(), [AlertKind::EntryLeftOut]);
}

/// Own units on the same side are not in the way, and nobody asks for them.
#[tokio::test]
async fn units_of_the_user_on_the_same_side_change_nothing() {
    let (house, _service) = House::on("own_same_side", &["F1"]).await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    house.looked_at().await;
    let reads = house.requests_to("GET", "/v1/accounts/F1/positions").len();

    house.lead(Side::Buy, 75);

    assert_eq!(ended_entry(&house, 1).await.state, CopyState::Copied);
    assert_eq!(house.position("F1"), 150);
    let after = house.requests_to("GET", "/v1/accounts/F1/positions").len();
    assert_eq!(after, reads);
}

/// The setup was turned off and on, and an alert names the units that were left.
#[tokio::test]
async fn an_entry_does_not_close_units_that_were_left_behind() {
    let (house, service) = House::holding("own_left", &["F1"], 75).await;
    turn_off(&house).await;
    turn_on_again(&house, &service).await;
    house.until_alert(AlertKind::LeftBehind).await;
    house.looked_at().await;

    house.lead(Side::Sell, 150);

    let entry = ended_entry(&house, 2).await;
    assert_eq!(entry.reason, Some(SkipReason::HoldsOtherSide));
    assert_eq!(house.position("F1"), 75);
    house.until_alert(AlertKind::LeftBehind).await;
}

/// The lead turns its position. F1 has exited, and the feed still shows the old units.
#[tokio::test]
async fn units_that_an_exit_has_just_closed_are_not_in_the_way() {
    let (house, _service) = House::holding("own_late", &["F1"], 75).await;
    house.looked_at().await;
    house.fake().lag_positions("F1");

    house.lead(Side::Sell, 150);

    let entry = ended_entry(&house, 2).await;
    assert_eq!((entry.state, entry.reason), (CopyState::Copied, None));
    house.until_held_of("F1", INSTRUMENT, -75).await;
    assert_eq!(house.position("F1"), -75);
    assert_eq!(house.alerts().await, []);
}

/// The user has sold more than the copied units, and an alert says that nothing closes
/// those. The next entry is left out, and that has an alert of its own.
#[tokio::test]
async fn an_entry_that_was_left_out_replaces_no_other_alert() {
    let (house, _service) = House::holding("own_both", &["F1"], 75).await;
    house.lead_of("F1", INSTRUMENT, Side::Sell, 150);
    house.looked_at().await;
    house.lead(Side::Sell, 75);
    let turned = house.until_alert(AlertKind::PositionTurned).await.alert;

    house.lead(Side::Buy, 75);

    let entry = ended_entry(&house, 2).await;
    assert_eq!(entry.reason, Some(SkipReason::HoldsOtherSide));
    house.until_alert(AlertKind::EntryLeftOut).await;
    let still = house.alert(AlertKind::PositionTurned).await.unwrap().alert;
    assert_eq!(still, turned);
}

/// It goes as it would without own units.
#[tokio::test]
async fn an_entry_goes_when_the_positions_cannot_be_read() {
    let (house, _service) = House::on("own_unread", &["F1"]).await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    house.looked_at().await;
    house.fake().lag_positions("F1");
    house
        .change_setup(|setup| setup.followers[0].max_delay_secs = 60)
        .await;
    let code = "service_unavailable";
    house
        .fake()
        .script(Behaviour::RefuseRefresh { code, times: 999 });

    house.lead(Side::Sell, 75);

    assert_eq!(ended_entry(&house, 1).await.state, CopyState::Copied);
}

/// They are copied units, and the other setup does not know of them.
#[tokio::test]
async fn units_that_another_setup_has_copied_are_not_those_of_the_user() {
    let (house, _service) = in_another_setup("own_other", Side::Buy).await;
    house.looked_at().await;

    house.lead_of("L2", INSTRUMENT, Side::Sell, 225);

    until_position(&house, 0).await;
    let entries = house.entries("F1").await;
    let left_out = entries.iter().filter_map(|copy| copy.reason);
    assert_eq!(left_out.count(), 0);
}
