//! Units in the account of a follower that are not copied. An entry never closes them.

use mongodb::bson::{doc, DateTime, Document};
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

/// The lead turns its position, and F1 has the delay that a user starts with. The broker
/// shows the old units also when it is read anew.
#[tokio::test]
async fn an_entry_after_an_exit_goes_while_the_broker_is_late() {
    copies_at_once("own_behind", true).await;
}

/// The same, and Cirrus does not read the broker again at all.
#[tokio::test]
async fn an_entry_after_an_exit_does_not_wait_for_a_new_reading() {
    copies_at_once("own_no_reading", false).await;
}

async fn copies_at_once(name: &str, is_read: bool) {
    let (house, mut service) = House::holding(name, &["F1"], 75).await;
    shows_the_old_position(&house).await;
    service.told();

    house.lead(Side::Sell, 150);

    let entry = ended_while_late(&house, is_read).await;
    assert_eq!((entry.state, entry.reason), (CopyState::Copied, None));
    assert_eq!(house.position("F1"), -75);
    house.pass_with_looks(3).await;
    assert_eq!((house.alerts().await, service.told()), (vec![], vec![]));
}

/// The same, and 75 more units are the user's own.
#[tokio::test]
async fn own_units_next_to_an_exit_are_not_closed() {
    let (house, _service) = House::holding("own_next", &["F1"], 75).await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    shows_the_old_position(&house).await;

    house.lead(Side::Sell, 150);

    let entry = ended_while_late(&house, true).await;
    assert_eq!(entry.reason, Some(SkipReason::HoldsOtherSide));
    assert_eq!((house.position("F1"), house.held("F1").await), (75, 0));
    let told = house.until_alert(AlertKind::EntryLeftOut).await.alert.text;
    assert!(told.contains("shows 75 units of I1"), "{told}");
}

/// F1 has long had 75 units of the user, and 75 are copied. The account does not show those
/// when they are exited, so the 75 that it shows then are the user's own.
#[tokio::test]
async fn own_units_are_not_taken_for_late_ones() {
    own_units_stay("own_hidden", false, 0).await;
}

#[tokio::test]
async fn own_units_are_not_taken_for_late_ones_a_while_later() {
    own_units_stay("own_hidden_40", false, 40).await;
}

#[tokio::test]
async fn own_units_are_not_taken_for_late_ones_after_a_restart() {
    own_units_stay("own_hidden_restart", true, 0).await;
}

#[tokio::test]
async fn own_units_are_not_taken_for_late_ones_a_while_after_a_restart() {
    own_units_stay("own_hidden_restart_40", true, 40).await;
}

/// The lead turns at once, or it exits and sells again after so many seconds.
async fn own_units_stay(name: &str, has_restart: bool, seconds: u64) {
    let (house, service) = House::on(name, &["F1"]).await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    shows_the_old_position(&house).await;
    house.lead(Side::Buy, 75);
    house.until_held_of("F1", INSTRUMENT, 75).await;
    let _service = match has_restart {
        true => started_again(&house, service).await,
        false => service,
    };

    if seconds == 0 {
        house.lead(Side::Sell, 150);
    } else {
        house.lead(Side::Sell, 75);
        house.until_held_of("F1", INSTRUMENT, 0).await;
        house.pass_with_looks(seconds).await;
        house.lead(Side::Sell, 75);
    }

    let entry = ended_while_late(&house, true).await;
    assert_eq!(entry.reason, Some(SkipReason::HoldsOtherSide));
    assert_eq!(house.position("F1"), 75);
    let told = house.until_alert(AlertKind::EntryLeftOut).await.alert.text;
    assert!(told.contains("shows 75 units of I1"), "{told}");
}

/// The copied units came long ago, so what the account shows before the exit is right.
#[tokio::test]
async fn an_entry_after_an_exit_goes_at_once_after_a_restart_too() {
    let (house, service) = House::holding("own_restart", &["F1"], 75).await;
    shows_the_old_position(&house).await;
    let _service = started_again(&house, service).await;

    house.lead(Side::Sell, 150);

    let entry = ended_while_late(&house, true).await;
    assert_eq!((entry.state, entry.reason), (CopyState::Copied, None));
    assert_eq!(house.position("F1"), -75);
    assert_eq!(house.alerts().await, []);
}

/// The orders say that they filled long ago, but that was counted only now.
#[tokio::test]
async fn what_was_counted_just_now_may_not_be_shown_yet() {
    let (house, _service) = House::holding("own_counted", &["F1"], 75).await;
    shows_the_old_position(&house).await;
    let copies = house.world.db.raw.collection::<Document>("copies");
    let now = house.world.db.clock.now().timestamp_millis();
    let change = doc! { "$set": { "filled_at": DateTime::from_millis(now) } };
    copies.update_many(doc! {}, change).await.unwrap();

    house.lead(Side::Sell, 150);

    let entry = ended_while_late(&house, true).await;
    assert_eq!(entry.reason, Some(SkipReason::HoldsOtherSide));
}

async fn started_again(house: &House, service: Service) -> Service {
    service.stop().await;
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    service
}

/// From now on Cirrus knows only what F1 holds now. The last trade there is long ago.
async fn shows_the_old_position(house: &House) {
    house
        .change_setup(|setup| setup.followers[0].max_delay_secs = Some(10))
        .await;
    house.pass_with_looks(120).await;
    house.fake().lag_positions("F1");
    house.fake().script(Behaviour::LoseRefresh { times: 999 });
}

/// The entry of a lead that has turned. With `is_read` the old position is told as new
/// again and again.
async fn ended_while_late(house: &House, is_read: bool) -> Copy {
    let is_over = || async {
        if is_read {
            let now = house.world.db.clock.now();
            house.fake().stamp_positions("F1", now);
        }
        has_ended(house, 2).await
    };
    house.pass_until("the entry has not ended", is_over).await;
    house.entries("F1").await.pop().unwrap()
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
        .change_setup(|setup| setup.followers[0].max_delay_secs = Some(60))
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
