//! Stocks that are held overnight. They are bought like everything else. The next day they
//! are holdings and no position, and they are always sold with a normal order.

use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx::run::{ExitNowError, Seen, Unfit};
use tradinx_core::{CopyState, FollowerState, PositionKey, Product, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::day::forget_orders;
use crate::exit_now::exit_seen;
use crate::house::*;
use crate::leaving::all_pressed;
use crate::world::{DAY, HOUR};

const SHARES: Product = Product::Delivery;

fn shares() -> PositionKey {
    PositionKey {
        product: SHARES,
        ..key(INSTRUMENT)
    }
}

/// `INSTRUMENT` is a stock from now on.
fn a_stock(house: &House) {
    house.fake().change_instrument(INSTRUMENT, |found| {
        found.kind = Some("EQ".into());
        found.lot_size = 1;
    });
}

async fn on(name: &str) -> (House, Service) {
    let (house, service) = House::on(name, &["F1"]).await;
    a_stock(&house);
    (house, service)
}

fn lead(house: &House, side: Side, units: i64) {
    let fake = house.fake();
    fake.lead_fill("L1", INSTRUMENT, SHARES, side, units, PRICE);
}

/// All that the account can sell: those of today and those from before.
fn owned(house: &House, account: &str) -> i64 {
    let fake = house.fake();
    fake.holding(account, INSTRUMENT) + fake.position(account, INSTRUMENT, SHARES).max(0)
}

async fn until_held(house: &House, units: i64) {
    house
        .pass_until(&format!("F1 does not hold {units}"), || async {
            house.held("F1").await == units && house.open_copies().await.is_empty()
        })
        .await;
}

/// F1 has copied 10 shares, and the next trading day has begun with them as holdings.
async fn overnight(name: &str) -> (House, Service) {
    let (house, service) = House::at_night(name, &["F1"]).await;
    a_stock(&house);
    lead(&house, Side::Buy, 10);
    until_held(&house, 10).await;
    house.until_tomorrow().await;
    // Monday, 10:00 in India.
    house.world.time.pass(2 * DAY + 10 * HOUR);
    forget_orders(&house);
    house.fake().deliver();
    house.fake().script(Behaviour::DropStream);
    house.looked_at().await;
    assert_eq!(house.fake().position("F1", INSTRUMENT, SHARES), 0);
    assert_eq!((house.held("F1").await, owned(&house, "F1")), (10, 10));
    (house, service)
}

#[tokio::test]
async fn shares_are_bought_and_sold_with_the_lead() {
    let (house, _service) = on("shares_day").await;
    lead(&house, Side::Buy, 10);
    until_held(&house, 10).await;
    assert_eq!(owned(&house, "F1"), 10);

    lead(&house, Side::Sell, 4);
    until_held(&house, 6).await;
    lead(&house, Side::Sell, 6);
    until_held(&house, 0).await;

    assert_eq!(owned(&house, "F1"), 0);
    let sold = house.exits("F1").await;
    let sold: Vec<_> = sold.iter().map(|row| (row.state, row.units)).collect();
    assert_eq!(sold, [(CopyState::Copied, 4), (CopyState::Copied, 6)]);
    // That call does not know holdings.
    assert_eq!(house.requests_to("POST", "/v1/positions/exit").len(), 0);
    assert_eq!(house.alerts().await, []);
}

/// First while the service runs all the time, and then after a stop.
#[tokio::test]
async fn shares_are_sold_on_another_day() {
    for is_new_start in [false, true] {
        let (house, service) = overnight(&format!("shares_night_{is_new_start}")).await;
        let _service = match is_new_start {
            true => {
                service.stop().await;
                let service = house.start().await;
                house.looked_at().await;
                service
            }
            false => service,
        };
        // Longer than a real difference takes to be told.
        house.pass(150).await;
        assert_eq!(house.alerts().await, [], "{is_new_start}");

        lead(&house, Side::Sell, 10);
        until_held(&house, 0).await;

        assert_eq!((owned(&house, "F1"), owned(&house, "L1")), (0, 0));
        assert_eq!(house.exits("F1").await[0].state, CopyState::Copied);
        house.pass(150).await;
        assert_eq!(house.alerts().await, [], "{is_new_start}");

        // The position of that day is below 0 in both accounts, and nobody is short.
        lead(&house, Side::Buy, 5);
        until_held(&house, 5).await;
        assert_eq!(house.entries("F1").await[1].state, CopyState::Copied);
    }
}

#[tokio::test]
async fn shares_that_the_lead_had_before_are_not_copied() {
    let (house, _service) = on("shares_before").await;
    house.fake().set_holding("L1", INSTRUMENT, 50);
    house.fake().set_holding("F1", INSTRUMENT, 20);

    lead(&house, Side::Sell, 30);
    lead(&house, Side::Buy, 10);
    until_held(&house, 10).await;
    assert_eq!(house.exits("F1").await, []);

    // 10 of these were copied.
    lead(&house, Side::Sell, 25);
    until_held(&house, 0).await;
    assert_eq!(owned(&house, "F1"), 20, "its own stay");
    assert_eq!(house.alerts().await, []);
}

/// It has no authorisation for a sale, or the user has sold them.
#[tokio::test]
async fn a_sale_that_the_broker_refuses_is_told_with_its_reason() {
    let (house, service) = overnight("shares_refused").await;
    house.fake().set_holding("F1", INSTRUMENT, 0);

    lead(&house, Side::Sell, 10);
    house
        .pass_until("the user is not told", || async {
            // A refused sale is tried once more.
            let is_second = house.exits("F1").await.len() == 2;
            let is_over = house.open_copies().await.is_empty();
            is_second && is_over && house.alert(AlertKind::ExitNeeded).await.is_some()
        })
        .await;

    let told = house.alert(AlertKind::ExitNeeded).await.unwrap();
    assert!(told.alert.text.contains("Insufficient holdings"));
    let exits = house.exits("F1").await;
    assert!(exits.iter().all(|row| row.state == CopyState::Rejected));
    assert_eq!(house.held("F1").await, 10, "they are still open");

    // It is read what is there, also what is no position.
    house.fake().set_holding("F1", INSTRUMENT, 4);
    let answer = exit_seen(&service, &Seen::from(&told), Vec::new());
    let holds_less = Unfit {
        account: account("F1"),
        key: shares(),
        holds: 4,
        would_count: 10,
        closed_by_others: 0,
    };
    let holds_less = ExitNowError::DoesNotFit(vec![holds_less]);
    assert_eq!(house.answered(answer).await, Err(holds_less));
    house.fake().set_holding("F1", INSTRUMENT, 10);
    let answer = exit_seen(&service, &Seen::from(&told), Vec::new());
    house.answered(answer).await.unwrap();
    house
        .pass_until("they are not sold", || async { owned(&house, "F1") == 0 })
        .await;
}

#[tokio::test]
async fn all_shares_go_when_the_user_wants_that() {
    let (house, service) = overnight("shares_all").await;
    all_pressed(&house, &service).await.unwrap();
    house
        .pass_until("F1 has not stopped", || async {
            house.state_of("S1", "F1").await == FollowerState::Stopped
        })
        .await;
    assert_eq!((house.held("F1").await, owned(&house, "F1")), (0, 0));
    assert_eq!(house.alerts().await, []);
}

/// Their price comes with the holdings then.
#[tokio::test]
async fn a_loss_with_shares_from_before_today_counts() {
    let (house, _service) = overnight("shares_loss").await;
    house
        .change_setup(|setup| setup.followers[0].daily_loss = Some(dec!(50)))
        .await;
    house.price(dec!(96));
    house.pass(60).await;
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);

    house.price(dec!(94));
    let until = house.day().succ_opt();
    house
        .pass_until("the follower is not paused", || async {
            house.state_of("S1", "F1").await == FollowerState::Paused { until }
        })
        .await;
}
