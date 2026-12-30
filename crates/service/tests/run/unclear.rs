//! While the alert about the position of a lead is open, its entries in that
//! contract are not copied. Exits always go.

use tradinx::alerts::{Alert, AlertKind};
use tradinx_core::{Copy, CopyState, SetupState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::house::*;
use crate::lead_position::{change_lead, changed, until_told};
use crate::world::USER;

/// The next entry of F1 is there, and was not sent.
async fn is_skipped(house: &House, before: usize) {
    house
        .pass_until("the entry was not looked at", || async {
            house.entries("F1").await.len() > before
        })
        .await;
    let entry = house.entries("F1").await.remove(before);
    let state = |copy: &Copy| (copy.state, copy.reason);
    let unclear = Some(SkipReason::LeadPositionUnclear);
    assert_eq!(state(&entry), (CopyState::Skipped, unclear));
}

/// The lead has 75 less than its orders say, sells past flat and buys back.
/// Nobody may follow it into a position that it does not have.
#[tokio::test]
async fn a_lead_that_goes_past_flat_and_back_gives_no_entry() {
    let (house, _service) = House::holding("unclear_flat", &["F1"], 150).await;
    change_lead(&house, -75);
    until_told(&house, true).await;

    // It holds 75 now, so this is a sale past flat.
    house.lead(Side::Sell, 150);
    house.until_held("F1", 0).await;
    house.lead(Side::Buy, 75);

    is_skipped(&house, 1).await;
    assert_eq!((house.position("L1"), house.position("F1")), (0, 0));
}

/// The text says what is not copied, and it is so.
#[tokio::test]
async fn only_entries_of_the_contract_in_question_are_not_copied() {
    let (house, _service) = House::holding("unclear_other", &["F1"], 75).await;
    change_lead(&house, 25);
    until_told(&house, true).await;
    let text = changed(&house).await.unwrap().alert.text;
    let said = "Until then no new entries of I1 are copied. Exits go on.";
    assert!(text.contains(said), "{text}");

    house.lead_of("L1", OTHER, Side::Buy, 75);
    house
        .pass_until("the other contract is not copied", || async {
            house.entries("F1").await.len() == 2 && house.open_copies().await.is_empty()
        })
        .await;
    assert_eq!(house.entries("F1").await[1].state, CopyState::Copied);
    house.lead_of("L1", OTHER, Side::Sell, 75);
    house.until_held("F1", 75).await;

    house.lead(Side::Buy, 75);
    is_skipped(&house, 2).await;
    house.lead(Side::Sell, 150);
    house.until_held("F1", 0).await;

    // It closes by itself, and then entries go on.
    change_lead(&house, -25);
    until_told(&house, false).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
}

/// Only this service knows of it then.
#[tokio::test]
async fn entries_are_not_copied_while_the_alert_cannot_be_saved_either() {
    let (house, mut service) = House::holding("unclear_unsaved", &["F1"], 75).await;
    house.world.db.refuse_inserts("alerts", true).await;
    change_lead(&house, -25);
    house.pass_with_looks(40).await;
    assert_eq!(service.told(), [AlertKind::PositionChanged]);

    house.lead(Side::Buy, 75);

    is_skipped(&house, 1).await;
    assert_eq!(changed(&house).await, None);
}

/// After a start the difference is measured anew, and that takes a while.
#[tokio::test]
async fn entries_are_not_copied_right_after_a_start_either() {
    let (house, service) = House::holding("unclear_start", &["F1"], 75).await;
    change_lead(&house, -25);
    until_told(&house, true).await;
    service.stop().await;

    let service = house.start().await;
    in_charge(&service).await;
    house.lead(Side::Buy, 75);

    is_skipped(&house, 1).await;
    assert_eq!(house.held("F1").await, 75);
}

/// It was given while nothing was known of a difference, and it is sent only after
/// the alert.
#[tokio::test]
async fn an_entry_that_waits_is_looked_at_again_before_it_is_sent() {
    let (house, service) = House::holding("unclear_waits", &["F1"], 150).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRequest(gate.clone()));
    house.lead(Side::Sell, 75);
    gate.reached().await;
    // It waits for the exit before it.
    house.lead(Side::Buy, 75);
    house
        .until("the entry is not saved", || async {
            house.entries("F1").await.len() == 2
        })
        .await;
    service.kill();
    change_lead(&house, -25);
    let alert = Alert {
        kind: AlertKind::PositionChanged,
        setup_id: Some("S1".into()),
        account: Some(account("L1")),
        key: Some(key(INSTRUMENT)),
        copy_id: None,
        text: "x".into(),
        units: None,
        is_sold: false,
        lead_holds: None,
        uncounted: 0,
        cause: None,
        unsaved: Vec::new(),
    };
    house.store().raise_alert(USER, &alert).await.unwrap();
    gate.open();

    house.world.time.pass(LEASE);
    let service = house.start().await;
    in_charge(&service).await;

    house
        .pass_until("something is still open", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    is_skipped(&house, 1).await;
    assert_eq!((house.held("F1").await, house.position("F1")), (75, 75));
}

/// The new book begins with what the lead really holds.
#[tokio::test]
async fn nothing_is_in_question_once_the_setup_is_turned_on_again() {
    let (house, service) = House::on("unclear_again", &["F1"]).await;
    change_lead(&house, 75);
    until_told(&house, true).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    house.turn_on(&service, "S1").await;

    house.lead(Side::Buy, 75);

    house.until_held("F1", 75).await;
}
