//! The user takes the access back, and logs in again.

use tradinx::alerts::AlertKind;
use tradinx::run::TurnOnError;
use tradinx_core::{SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::house::*;
use crate::unreadable::until_open;
use crate::world::USER;

#[tokio::test]
async fn access_removed_turns_setups_off() {
    let (house, mut service) = House::holding("removed", &["F1", "F2"], 75).await;
    service.told();
    house.fake().script(Behaviour::RevokeAccess);

    let alert = house.until_alert(AlertKind::AccessRemoved).await.alert;

    assert_eq!(house.setup().await.state, SetupState::Off);
    for follower in ["F1", "F2"] {
        assert!(alert.text.contains(follower), "{}", alert.text);
    }
    assert!(alert.text.contains("75 units"), "{}", alert.text);
    assert_eq!(service.refusal("S1").await, TurnOnError::AccessRemoved);
    let (before, streams) = (house.fake().requests().len(), house.streams());
    for _ in 0..30 {
        house.pass(10).await;
    }
    assert_eq!(service.told(), [AlertKind::AccessRemoved]);
    // Nothing is asked without a login.
    let after = house.fake().requests().len();
    assert_eq!((after, house.streams()), (before, streams));

    // The next login turns nothing on. The alert ends with the old book.
    house.world.logged_in(USER).await;
    house
        .pass_until("nobody says that the login works", || async {
            let alert = house.alert(AlertKind::AccessRemoved).await.unwrap();
            alert.alert.text.contains("accepts the login again")
        })
        .await;
    assert_eq!(house.setup().await.state, SetupState::Off);
    house.answered(service.begin(true)).await.unwrap();
    until_open(&house, AlertKind::AccessRemoved, false).await;
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house.until_held("F1", 75).await;
}

/// What waits is ended, because nothing can send it any more.
#[tokio::test]
async fn copies_that_wait_end_with_the_access() {
    let (house, _service) = House::holding("waits", &["F1"], 75).await;
    house.change_account("F1", |row| row.status = "login_required");
    house.lead(Side::Sell, 75);
    house
        .pass_until("the exit does not wait", || async {
            house.alert(AlertKind::LoginNeeded).await.is_some()
        })
        .await;
    house.fake().script(Behaviour::RevokeAccess);
    house.until_alert(AlertKind::AccessRemoved).await;
    house
        .pass_until("the exit is still open", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    assert_eq!((house.held("F1").await, house.position("F1")), (75, 75));
    // The user is told that the units are still there.
    let owed = house.until_alert(AlertKind::ExitNeeded).await;
    assert!(owed.alert.text.contains("75 units"), "{}", owed.alert.text);
}

#[tokio::test]
async fn the_next_login_ends_the_alert_when_no_copied_units_are_open() {
    let (house, _service) = House::on("nothing_open", &["F1"]).await;
    house.fake().script(Behaviour::RevokeAccess);
    until_open(&house, AlertKind::AccessRemoved, true).await;

    house.world.logged_in(USER).await;

    until_open(&house, AlertKind::AccessRemoved, false).await;
    assert_eq!(house.setup().await.state, SetupState::Off);
}
