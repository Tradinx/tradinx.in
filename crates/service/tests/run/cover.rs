//! A sold option without the bought one that a follower has missed.

use tradinx::alerts::AlertKind;
use tradinx::run::Seen;
use tradinx_core::{Copy, CopyState, Side, Size, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::daily_loss::{turn_off, turn_on_again};
use crate::exit_now::{exit_seen, units};
use crate::house::*;
use crate::pausing::{changed, What};

/// The broker says no to the next order.
const REJECT: Behaviour = Behaviour::RefuseSlice {
    reason: "broker_rejected",
};

/// Two calls of one series, and the setup is off.
async fn with_calls(name: &str) -> House {
    let house = House::new(name, &["F1"]).await;
    for name in [INSTRUMENT, OTHER] {
        house.fake().change_instrument(name, |found| {
            found.underlying_symbol = Some("X".into());
            found.option_type = Some("CE".into());
            found.expiry = Some("2027-01-28".into());
        });
    }
    house
}

/// The setup is on, and F1 has copied the call that the lead has sold.
async fn with_a_sold_call(name: &str, units: i64) -> (House, Service) {
    let house = with_calls(name).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    house.lead(Side::Sell, units);
    house.until_held("F1", -units).await;
    (house, service)
}

/// The last entry of F1, once there are so many and it has ended.
async fn ended_entry(house: &House, count: usize) -> Copy {
    let is_over = || async {
        let entries = house.entries("F1").await;
        let is_open = |copy: &Copy| matches!(copy.state, CopyState::Pending | CopyState::Sent);
        entries.len() == count && !entries.iter().any(is_open)
    };
    house.pass_until("the entry has not ended", is_over).await;
    house.entries("F1").await.pop().unwrap()
}

async fn until_no_alert(house: &House) {
    let is_none = || async { house.alerts().await.is_empty() };
    house.pass_until("an alert is still open", is_none).await;
}

/// The lead sold first, and its bought option does not come through at F1.
#[tokio::test]
async fn sold_units_without_their_cover_are_told_once() {
    let (house, mut service) = with_a_sold_call("cover_refused", 75).await;
    house.fake().script(REJECT);
    house.lead_of("L1", OTHER, Side::Buy, 75);
    assert_eq!(ended_entry(&house, 2).await.state, CopyState::Rejected);

    house.pass_with_looks(3).await;

    let told = house.until_alert(AlertKind::CoverMissing).await.alert;
    for part in ["75 units of I1 in account F1", "Buy the cover", "Exit now"] {
        assert!(told.text.contains(part), "{}", told.text);
    }
    assert_eq!((told.units, told.is_sold), (Some(75), true));
    // Another one that is missed is the same problem.
    house.fake().script(REJECT);
    house.lead_of("L1", OTHER, Side::Buy, 75);
    ended_entry(&house, 3).await;
    house.pass_with_looks(3).await;
    assert_eq!(house.alerts().await.len(), 1);
    assert_eq!(service.told(), [AlertKind::CoverMissing]);
    // Nothing is exited because of it.
    assert_eq!(
        (house.exits("F1").await.len(), house.position("F1")),
        (0, -75)
    );

    // The user buys the cover.
    house.lead_of("F1", OTHER, Side::Buy, 75);

    until_no_alert(&house).await;
    house.pass_with_looks(3).await;
    assert_eq!(house.alerts().await, []);
}

/// Cirrus still shows the account as it was before the sold units came.
#[tokio::test]
async fn sold_units_without_cover_are_told_while_the_positions_are_old() {
    let house = with_calls("cover_old").await;
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
    house.looked_at().await;
    house.fake().lag_positions("F1");
    house.lead(Side::Sell, 75);
    house.until_held("F1", -75).await;
    house.fake().script(REJECT);
    house.lead_of("L1", OTHER, Side::Buy, 75);
    ended_entry(&house, 3).await;

    house.pass_with_looks(3).await;

    assert!(house.alert(AlertKind::CoverMissing).await.is_some());
}

/// It was skipped, and the service was not there when that could be told.
#[tokio::test]
async fn cover_that_was_skipped_is_told_after_a_restart_until_the_lead_buys_back() {
    let (house, service) = with_a_sold_call("cover_skipped", 75).await;
    changed(&house, &service, What::Pause).await;
    house.lead_of("L1", OTHER, Side::Buy, 75);
    let entry = ended_entry(&house, 2).await;
    assert_eq!(entry.reason, Some(SkipReason::FollowerPaused));
    service.kill();
    house.world.time.pass(LEASE);
    let service = house.start().await;
    in_charge(&service).await;

    let is_told = || async { house.alert(AlertKind::CoverMissing).await.is_some() };
    house.pass_until("it was not told", is_told).await;
    house.lead(Side::Buy, 75);

    until_no_alert(&house).await;
    assert_eq!(house.position("F1"), 0);
}

/// Of 150 units 75 have come. "Exit now" buys back what they do not cover.
#[tokio::test]
async fn exit_now_buys_back_the_units_without_cover() {
    let (house, service) = with_a_sold_call("cover_partly", 150).await;
    house.fake().script(Behaviour::FillPart(75));
    house.lead_of("L1", OTHER, Side::Buy, 150);
    assert_eq!(ended_entry(&house, 2).await.state, CopyState::PartlyCopied);
    let is_told = || async { house.alert(AlertKind::CoverMissing).await.is_some() };
    house.pass_until("it was not told", is_told).await;
    let told = house.until_alert(AlertKind::CoverMissing).await;
    assert_eq!(told.alert.units, Some(75));

    let asked = exit_seen(&service, &Seen::from(&told), Vec::new());
    let answer = house.answered(asked).await;

    assert_eq!(units(&answer), Some(-75), "{answer:?}");
    until_no_alert(&house).await;
    assert_eq!(house.position("F1"), -75);
    house.lead(Side::Buy, 150);
    house.until_held_of("F1", INSTRUMENT, 0).await;
    assert_eq!(house.position("F1"), 0);
}

/// The lead buys the cover in one order and sells in two. Each is one lot for F1, so only
/// the lead is covered.
#[tokio::test]
async fn sold_units_without_cover_because_of_the_size_are_told() {
    let house = with_calls("cover_rounded").await;
    house
        .change_setup(|setup| setup.followers[0].size = Size::FixedLots(1))
        .await;
    let mut service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    house.lead_of("L1", OTHER, Side::Buy, 150);
    house.until_held_of("F1", OTHER, 75).await;
    house.lead(Side::Sell, 75);
    house.until_held_of("F1", INSTRUMENT, -75).await;
    house.pass_with_looks(3).await;
    assert_eq!(house.alerts().await, []);

    house.lead(Side::Sell, 75);

    house.until_held_of("F1", INSTRUMENT, -150).await;
    house.pass_with_looks(3).await;
    let told = house.until_alert(AlertKind::CoverMissing).await.alert;
    assert_eq!(told.units, Some(75));
    assert!(told.text.contains("the size"), "{}", told.text);
    assert_eq!(service.told(), [AlertKind::CoverMissing]);
}

/// A lead that sells without cover is copied as it trades.
#[tokio::test]
async fn nothing_is_told_when_the_lead_has_no_cover_either() {
    let (house, _service) = with_a_sold_call("cover_none", 75).await;
    house.pass_with_looks(3).await;
    assert_eq!(house.alerts().await, []);
}

/// F1 never had it, so nothing was missed since the setup is on.
#[tokio::test]
async fn cover_from_before_the_start_counts() {
    let house = with_calls("cover_before").await;
    house.lead_of("L1", OTHER, Side::Buy, 75);
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;

    house.lead(Side::Sell, 75);

    let entry = ended_entry(&house, 1).await;
    assert_eq!(entry.reason, Some(SkipReason::CoverMissed));
    assert_eq!(house.position("F1"), 0);
}

/// The new book of a setup must not forget it.
#[tokio::test]
async fn what_was_missed_counts_after_off_and_on() {
    let house = with_calls("cover_off_on").await;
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
