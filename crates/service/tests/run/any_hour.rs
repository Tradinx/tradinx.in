//! Accounts with real money while the market is closed: the broker decides.

use tradinx::alerts::AlertKind;
use tradinx_core::{CopyState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, FakeInstrument};

use crate::exit_now::{pressed, refused};
use crate::house::*;
use crate::world::{DAY, HOUR, MINUTE};

/// F1 holds 75 of a stock, and it is 19:30 on a Friday in India.
async fn in_the_evening(name: &str) -> (House, Service) {
    let house = House::new(name, &["F1"]).await;
    house.change_account("F1", |row| row.broker = Some("some-broker".into()));
    let change = |found: &mut FakeInstrument| {
        found.exchange = "NSE".into();
        found.kind = Some("EQUITY".into());
    };
    house.fake().change_instrument(INSTRUMENT, change);
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.world.time.pass(9 * HOUR);
    in_charge(&service).await;
    house.looked_at().await;
    (house, service)
}

async fn until_over(house: &House) {
    let is_over = || async { house.open_copies().await.is_empty() };
    house.pass_until("a copy is not over", is_over).await;
}

#[tokio::test]
async fn everything_is_copied_in_the_evening() {
    let (house, _service) = in_the_evening("evening").await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 150).await;
    house.lead(Side::Sell, 150);
    house.until_held("F1", 0).await;
    assert_eq!(house.alerts().await, []);
}

/// Such an order would fill the next morning, at any price.
#[tokio::test]
async fn an_entry_that_the_broker_keeps_is_cancelled_and_says_why() {
    let (house, _service) = in_the_evening("evening_kept").await;
    house.fake().script(Behaviour::RestUnfilled);
    house.lead(Side::Buy, 75);
    let is_there = || async { house.entries("F1").await.len() == 2 };
    house.until("there is no entry", is_there).await;
    until_over(&house).await;

    let entry = house.entries("F1").await.remove(1);
    let why = (entry.state, entry.reason);
    assert_eq!(why, (CopyState::Skipped, Some(SkipReason::MarketClosed)));
    let mut orders = house.orders_of("F1").into_iter();
    assert!(orders.all(|order| order.state.is_final()));
    assert_eq!(house.position("F1"), 75);
}

#[tokio::test]
async fn the_user_can_exit_in_the_evening() {
    let (house, service) = in_the_evening("evening_asked").await;
    house.fake().script(refused());
    house.lead(Side::Sell, 75);
    house
        .pass_until("the user is not told", || async {
            house.alert(AlertKind::ExitNeeded).await.is_some()
        })
        .await;
    until_over(&house).await;
    house.pass(MINUTE).await;
    house.fake().clear_script();

    assert_eq!(pressed(&house, &service).await.map(drop), Ok(()));

    house.until_held("F1", 0).await;
    assert_eq!(house.position("F1"), 0);
}

#[tokio::test]
async fn an_exit_that_the_broker_refused_is_sent_again_when_the_market_opens() {
    let (house, service) = in_the_evening("evening_refused").await;
    house.fake().script(refused());
    house.lead(Side::Sell, 75);
    house
        .pass_until("the user is not told", || async {
            house.alert(AlertKind::ExitNeeded).await.is_some()
        })
        .await;
    until_over(&house).await;
    house.pass(MINUTE).await;
    let sent = house.sends();
    house.pass(5 * MINUTE).await;
    assert_eq!((house.sends(), house.position("F1")), (sent, 75));

    house.fake().clear_script();
    // Monday, 9:30 in India.
    house.world.time.pass(2 * DAY + 13 * HOUR + 55 * MINUTE);
    in_charge(&service).await;
    house
        .pass_until("the exit was not sent again", || async {
            house.position("F1") == 0
        })
        .await;
    house.until_held("F1", 0).await;
    assert!(house.alert(AlertKind::ExitNeeded).await.is_none());
}
