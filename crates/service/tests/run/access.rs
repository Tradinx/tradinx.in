//! The user takes the access back, and logs in again.

use tradinx::alerts::AlertKind;
use tradinx::run::TurnOnError;
use tradinx_core::{SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::house::*;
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
    assert_eq!(service.turn_on("S1").await, Err(TurnOnError::AccessRemoved));
    let (before, streams) = (house.fake().requests().len(), house.streams());
    for _ in 0..30 {
        house.pass(10).await;
    }
    assert_eq!(service.told(), [AlertKind::AccessRemoved]);
    // Nothing is asked without a login.
    let after = house.fake().requests().len();
    assert_eq!((after, house.streams()), (before, streams));

    // The next login ends the alert, and turns nothing on.
    house.world.logged_in(USER).await;
    house
        .until("the alert stays", || async {
            house.alert(AlertKind::AccessRemoved).await.is_none()
        })
        .await;
    assert_eq!(house.setup().await.state, SetupState::Off);
    house.world.time.pass(10);
    let on = in_time(service.runner.turn_on(USER, "S1", true)).await;
    on.unwrap();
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
