//! What a stop has left open, and what the lead did meanwhile.

use tradinx::alerts::AlertKind;
use tradinx_core::{CopyState, SetupState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::house::*;

/// First what is open already, then what is new, and each once.
#[tokio::test]
async fn fills_of_the_time_without_the_service() {
    let (house, service) = House::holding("without", &["F1", "F2"], 150).await;
    service.kill();
    house.lead(Side::Sell, 75);
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house.world.time.pass(65);

    let _next = house.start().await;

    for follower in ["F1", "F2"] {
        house.until_held(follower, 75).await;
        let exits = house.exits(follower).await;
        assert_eq!(exits.len(), 1, "{exits:#?}");
        let entry = house.entries(follower).await.remove(1);
        let why = (entry.state, entry.reason);
        assert_eq!(why, (CopyState::Skipped, Some(SkipReason::TooLate)));
        assert_eq!(house.orders_of(follower).len(), 2);
    }
}

/// The same set of snapshots again and again makes nothing new.
#[tokio::test]
async fn starting_again_changes_nothing() {
    let (house, mut service) = House::holding("nothing_new", &["F1", "F2"], 150).await;
    house.lead(Side::Sell, 75);
    for follower in ["F1", "F2"] {
        house.until_held(follower, 75).await;
    }
    let before = (house.book().await, house.sends(), house.copies("F1").await);
    for _ in 0..3 {
        service.stop().await;
        service = house.start().await;
        in_charge(&service).await;
        let streams = house.streams();
        house.new_stream().await;
        assert!(house.streams() > streams);
        house.pass(5).await;
    }
    let after = (house.book().await, house.sends(), house.copies("F1").await);
    assert_eq!(after, before);
    house.caught_up().await;
}

/// The setup is off, so nothing asks for the user but the open exit.
#[tokio::test]
async fn an_exit_of_a_user_without_a_setup_that_is_on() {
    let (house, service) = House::holding("is_off", &["F1"], 75).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRequest(gate.clone()));
    house.lead(Side::Sell, 75);
    gate.reached().await;
    service.kill();
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    let _next = house.start().await;
    house.world.time.pass(LEASE);
    gate.open();
    house
        .pass_until("the exit is not over", || async {
            house.open_copies().await.is_empty() && house.held("F1").await == 0
        })
        .await;
    assert_eq!(house.position("F1"), 0);
}

/// An exit that was never begun has nobody who works on it when the login is
/// gone at the start.
#[tokio::test]
async fn an_exit_that_was_open_when_the_access_was_taken_back() {
    let (house, service) = House::holding("no_access", &["F1"], 150).await;
    let _gate = house.exit_behind_an_exit().await;
    service.kill();
    house.fake().script(Behaviour::RevokeAccess);

    let _next = house.start().await;
    house.world.time.pass(LEASE);
    let alert = house.until_alert(AlertKind::AccessRemoved).await.alert;

    assert!(alert.text.contains("150 units"), "{}", alert.text);
    assert_eq!(house.setup().await.state, SetupState::Off);
    house
        .pass_until("the second exit is still open", || async {
            let open = house.open_copies().await;
            open.iter().all(|copy| copy.state != CopyState::Pending)
        })
        .await;
    assert_eq!((house.held("F1").await, house.position("F1")), (150, 150));
}
