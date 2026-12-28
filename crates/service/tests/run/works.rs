//! The service works again after a stop, and not everything that was missed can
//! be made up for.

use tradinx::alerts::AlertKind;
use tradinx_core::SetupState;

use crate::failing::{holds, two_setups, without_the_last_order};
use crate::house::*;
use crate::unreadable::{sold_while_nothing_works, told_as_missed, until_open};
use crate::world::DAY;

/// Whoever works from now on has connected after this call.
async fn connected_anew(house: &House) {
    let sets = house.fake().snapshot_sets();
    house
        .pass_until("nobody connects again", || async {
            house.fake().snapshot_sets() > sets + 1
        })
        .await;
}

/// The lead sold while nothing worked, and must log in by the time it does
/// again. So nobody has read its orders.
async fn works_without_the_lead(name: &str, is_restarted: bool) -> (House, Service) {
    let (house, service) = sold_while_nothing_works(name).await;
    house.change_account("L1", |row| row.status = "login_required");
    let service = match is_restarted {
        true => {
            service.stop().await;
            house.world.time.break_nothing_off();
            house.start().await
        }
        false => {
            connected_anew(&house).await;
            house.world.time.break_nothing_off();
            service
        }
    };
    in_charge(&service).await;
    house.pass(180).await;
    let alert = house.alert(AlertKind::CopyingStopped).await;
    let text = alert.expect("the sale may still be missing").alert.text;
    assert!(text.starts_with("Copying has stopped"), "{text}");
    assert_eq!(service.runner.health().failing_users, 0, "it works");
    (house, service)
}

#[tokio::test]
async fn a_stop_is_over_once_the_orders_of_every_lead_were_read() {
    for (name, is_restarted) in [("lead_back", false), ("lead_back_restart", true)] {
        let (house, _service) = works_without_the_lead(name, is_restarted).await;

        house.change_account("L1", |_| {});

        holds(&house, "F1", 0).await;
        until_open(&house, AlertKind::CopyingStopped, false).await;
    }
}

/// Its order book of the next day does not have the sale.
#[tokio::test]
async fn a_stop_stays_told_when_the_orders_of_a_lead_were_not_read_that_day() {
    for (name, is_restarted) in [("lead_away", false), ("lead_away_restart", true)] {
        let (house, service) = works_without_the_lead(name, is_restarted).await;
        without_the_last_order(&house).await;
        house.world.time.pass(DAY);
        house.change_account("L1", |_| {});

        told_as_missed(&house).await;
        drop(service);
    }
}

/// S1 is off by then. It still holds what it has copied, so its lead counts.
#[tokio::test]
async fn the_lead_of_a_setup_that_is_off_counts_only_while_units_are_held() {
    let (house, service) = two_setups("off_leads").await;
    house.add(&setup("S3", "L3", &["F3"])).await;
    house.change_account("L3", |row| row.status = "login_required");
    house.world.time.break_off_always("UserLoop>::tick");
    until_open(&house, AlertKind::CopyingStopped, true).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    house.change_account("L1", |row| row.status = "login_required");
    connected_anew(&house).await;
    house.world.time.break_nothing_off();
    house.pass(180).await;
    assert!(house.alert(AlertKind::CopyingStopped).await.is_some());

    house.change_account("L1", |_| {});
    until_open(&house, AlertKind::CopyingStopped, false).await;
    drop(service);
}
