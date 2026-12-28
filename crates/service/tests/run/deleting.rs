//! A setup is deleted while it still has something to do with an account.

use tradinx::alerts::{AlertKind, Solved};
use tradinx::store::StoreError;
use tradinx_core::{SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::house::*;
use crate::world::USER;

async fn delete(house: &House) {
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    let off = house.setup().await;
    let deleted = house.store().delete_setup(USER, &off, true).await;
    deleted.unwrap();
}

async fn until_named(house: &House, units: &str) {
    let what = format!("nothing names {units}");
    house
        .pass_until(&what, || async {
            let alert = house.alert(AlertKind::LeftBehind).await;
            alert.is_some_and(|row| row.alert.text.contains(units))
        })
        .await;
}

/// The lead still holds its own by then, so nothing was to be exited.
#[tokio::test]
async fn units_of_a_deleted_setup_stay_named() {
    let (house, service) = House::holding("deleted_holds", &["F1"], 75).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    let off = house.setup().await;
    let refused = house.store().delete_setup(USER, &off, false).await;
    assert_eq!(refused, Err(StoreError::HoldsCopied));
    delete(&house).await;
    until_named(&house, "75 units").await;

    house.lead(Side::Sell, 75);
    house.looked_at().await;
    service.stop().await;
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    until_named(&house, "75 units").await;
    assert_eq!(house.position("F1"), 75);
    let kinds: Vec<_> = house
        .alerts()
        .await
        .iter()
        .map(|row| row.alert.kind)
        .collect();
    assert_eq!(kinds, [AlertKind::LeftBehind]);
}

/// Cirrus has the request already.
#[tokio::test]
async fn an_exit_on_its_way_ends_well_after_its_setup() {
    let (house, _service) = House::holding("deleted_exit", &["F1"], 150).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRequest(gate.clone()));
    house.lead(Side::Sell, 75);
    gate.reached().await;
    delete(&house).await;
    // The exit takes care of the others.
    until_named(&house, "75 units").await;
    gate.open();
    house
        .pass_until("the exit is not over", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    assert_eq!(house.position("F1"), 75);
    until_named(&house, "75 units").await;
}

/// The broker refuses it, and nobody sends another one any more.
#[tokio::test]
async fn an_exit_that_fails_after_its_setup_was_deleted_is_named() {
    let (house, _service) = House::holding("deleted_refused", &["F1"], 150).await;
    house.fake().script(Behaviour::RestUnfilled);
    house.lead(Side::Sell, 75);
    let sell = || {
        let orders = house.orders_of("F1").into_iter();
        orders.rev().find(|order| order.side == Side::Sell)
    };
    house
        .until("there is no exit", || async { sell().is_some() })
        .await;
    delete(&house).await;
    // The empty book does not count what it does.
    let exit = house.exits("F1").await.remove(0);
    let is_counted = house.store().is_of_current_book(USER, &exit).await;
    assert_eq!(is_counted, Ok(false));
    house.fake().reject(&sell().unwrap().order_tag);
    house
        .pass_until("the exit is not over", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    assert_eq!(house.position("F1"), 150);
    let alerts = house.alerts().await;
    assert!(alerts
        .iter()
        .all(|row| row.alert.kind == AlertKind::LeftBehind));
    let units = alerts.iter().filter_map(|row| row.alert.units);
    assert_eq!(units.sum::<i64>(), 150);
}

#[tokio::test]
async fn an_entry_that_fills_after_its_setup_was_deleted_is_named() {
    let (house, _service) = House::on("deleted_entry", &["F1"]).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRequest(gate.clone()));
    house.lead(Side::Buy, 75);
    gate.reached().await;
    delete(&house).await;
    gate.open();
    house
        .pass_until("nothing is told", || async {
            let alerts = house.alerts().await;
            let mut texts = alerts.iter().map(|row| &row.alert.text);
            texts.any(|text| text.contains("75 units"))
        })
        .await;
    assert_eq!(house.position("F1"), 75);
}

/// The exit of 75 was settled as never placed, and the next one has sold them.
/// Then the setup is turned off or deleted, and the order shows up at the
/// broker, open. After a restart only the exit tells that this account matters.
#[tokio::test]
async fn an_open_order_of_a_settled_exit_is_cancelled_without_its_setup() {
    for (name, is_deleted) in [("off", false), ("restarted", true)] {
        let name = format!("deleted_open_{name}");
        let (house, service) = House::holding(&name, &["F1"], 150).await;
        house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
        house.fake().script(Behaviour::RestUnseen);
        house.fake().leave_out_orders();
        house.lead(Side::Sell, 75);
        let has_sold = || async { house.position("F1") == 150 };
        for _ in 0..12 {
            house.pass(60).await;
            house.looked_at().await;
        }
        house.pass_until("nothing was sold anew", has_sold).await;
        let is_counted = || async { house.held("F1").await == 75 };
        house
            .pass_until("the exit is not counted", is_counted)
            .await;
        match is_deleted {
            true => delete(&house).await,
            false => {
                house
                    .change_setup(|setup| setup.state = SetupState::Off)
                    .await
            }
        }
        // The user marks what they were told as done.
        let solved = Solved {
            kinds: house
                .alerts()
                .await
                .iter()
                .map(|row| row.alert.kind)
                .collect(),
            account: None,
            key: None,
            setup_id: None,
            copy_id: None,
        };
        house.store().solve_alerts(USER, &solved).await.unwrap();
        let old = || {
            let mut orders = house.orders_of("F1").into_iter();
            let old = orders.find(|row| row.side == Side::Sell && row.app.is_some());
            old.unwrap()
        };
        assert!(!old().state.is_final(), "{name}");
        let mut service = service;
        if is_deleted {
            service.stop().await;
            service = house.start().await;
            in_charge(&service).await;
        }

        house.fake().show_orders();

        let is_over = || async { old().state.is_final() };
        let what = format!("{name}: the order still rests");
        house.pass_until(&what, is_over).await;
        assert_eq!(house.position("F1"), 150, "{name}");
        service.stop().await;
    }
}
