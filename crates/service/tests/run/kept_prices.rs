//! The last price of a contract is saved, so that a start after the opening still
//! knows from which price the loss of the day counts.

use std::time::{Duration, Instant};

use mongodb::bson::{doc, Document};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tokio::sync::MutexGuard;
use tradinx::run::Deleted;
use tradinx_core::{FollowerState, Side};

use crate::closes::on_friday;
use crate::daily_loss::{holding, turn_off, until_paused};
use crate::house::*;
use crate::world::{DAY, HOUR, MINUTE};

/// The price of each contract that is saved.
async fn saved(house: &House) -> Vec<(String, Decimal)> {
    let rows = house.world.db.raw.collection::<Document>("prices");
    let row = rows.find_one(doc! {}).await.unwrap();
    let row = row.map(|row| row.get_array("prices").unwrap().clone());
    let prices = row.into_iter().flatten();
    let prices = prices.map(|row| {
        let row = row.as_document().unwrap();
        let price = row.get_str("price").unwrap().parse().unwrap();
        (row.get_str("instrument").unwrap().to_string(), price)
    });
    prices.collect()
}

pub async fn until_saved(house: &House, price: Decimal) {
    house
        .pass_until("the price is not saved", || async {
            saved(house).await == [(INSTRUMENT.to_string(), price)]
        })
        .await;
}

/// Monday, 10:10: the service starts, and the first price of the day was 86.
async fn start_over_the_opening(house: &House, close: Decimal) -> Service {
    house.fake().first_price(INSTRUMENT, dec!(86), close);
    let service = house.start().await;
    in_charge(&service).await;
    service
}

/// No feed gives a close, or both days have closed at the same price. Then the
/// last price of Friday is all that says what was lost.
#[tokio::test]
async fn a_loss_is_seen_after_a_start_over_the_opening() {
    for close in [dec!(0), dec!(101)] {
        let (house, service) = on_friday(&format!("over_opening_{close}"), close).await;
        service.stop().await;
        house.world.time.pass(2 * DAY + 10 * HOUR + 10 * MINUTE);

        let _service = start_over_the_opening(&house, close).await;

        until_paused(&house, "S1", "F1").await;
    }
}

/// The lead has sold meanwhile.
#[tokio::test]
async fn what_is_sold_right_after_the_start_counts_from_the_day_before() {
    let (house, service) = on_friday("sold_at_start", dec!(0)).await;
    service.stop().await;
    house.world.time.pass(2 * DAY + 10 * HOUR + 10 * MINUTE);
    house.fake().first_price(INSTRUMENT, dec!(86), dec!(0));
    house.lead(Side::Sell, 75);

    let _service = house.start().await;

    house.until_held("F1", 0).await;
    until_paused(&house, "S1", "F1").await;
}

/// The service has died at 10:32 on the day before.
#[tokio::test]
async fn a_price_from_the_middle_of_the_day_before_is_the_base() {
    for close in [dec!(0), dec!(101)] {
        let (house, service) = holding(&format!("died_at_noon_{close}"), &["F1"]).await;
        let change = |found: &mut tradinx_fake_cirrus::FakeInstrument| found.prev_close = close;
        house.fake().change_instrument(INSTRUMENT, change);
        house.price(dec!(101));
        until_saved(&house, dec!(101)).await;
        service.stop().await;
        house.price(dec!(100));
        house.world.time.pass(3 * DAY);

        let _service = start_over_the_opening(&house, close).await;

        until_paused(&house, "S1", "F1").await;
    }
}

#[tokio::test]
async fn the_price_is_saved_once_a_minute_and_only_while_it_is_needed() {
    let (house, _service) = holding("saved_once", &["F1"]).await;
    until_saved(&house, dec!(100)).await;
    let rows = house.world.db.raw.collection::<Document>("prices");
    let first = house.world.db.clock.now();
    house.price(dec!(99));
    until_saved(&house, dec!(99)).await;
    // The first one was seen a bit after it was saved.
    let took = house.world.db.clock.now() - first;
    assert!(took.num_seconds() >= 30, "{took}");

    // The same price is not written again.
    rows.update_one(doc! {}, doc! { "$set": { "is_mine": true } })
        .await
        .unwrap();
    house.pass(130).await;
    house.looked_at().await;
    let row = rows.find_one(doc! {}).await.unwrap().unwrap();
    assert!(row.get_bool("is_mine").is_ok_and(|is_mine| is_mine));

    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
    house
        .pass_until("the price is still there", || async {
            saved(&house).await.is_empty()
        })
        .await;
}

/// Exits, entries and the daily loss go on, and it is saved as soon as it can be.
#[tokio::test]
async fn a_price_that_cannot_be_saved_holds_up_nothing() {
    let (house, _service) = holding("saved_never", &["F1", "F2"]).await;
    until_saved(&house, dec!(100)).await;
    house.world.db.refuse_inserts("prices", true).await;
    house.price(dec!(99));
    house.pass(70).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 150).await;
    house.lead(Side::Sell, 75);
    house.until_held("F1", 75).await;
    assert_eq!(saved(&house).await[0].1, dec!(100));

    house.world.db.refuse_inserts("prices", false).await;

    until_saved(&house, dec!(99)).await;
    house.price(dec!(80));
    until_paused(&house, "S1", "F1").await;
}

/// A newer version has written it, or it is broken.
#[tokio::test]
async fn saved_prices_that_cannot_be_read_hold_up_nothing() {
    let (house, service) = on_friday("saved_broken", dec!(115)).await;
    service.stop().await;
    let rows = house.world.db.raw.collection::<Document>("prices");
    rows.update_one(doc! {}, doc! { "$set": { "prices": 9 } })
        .await
        .unwrap();
    house.world.time.pass(2 * DAY + 10 * HOUR + 10 * MINUTE);

    let _service = start_over_the_opening(&house, dec!(116)).await;

    until_paused(&house, "S1", "F1").await;
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
}

/// Monday, 10:10: the service has started, and the saved prices cannot be read.
async fn start_without_the_saved(name: &str) -> (House, Service, MutexGuard<'static, i64>) {
    let (house, service) = on_friday(name, dec!(101)).await;
    service.stop().await;
    house.world.time.pass(2 * DAY + 10 * HOUR + 10 * MINUTE);
    let db = &house.world.db;
    let of_prices = doc! { "errorCode": 96, "namespace": format!("{}.prices", db.raw.name()) };
    let failing = db.fail("alwaysOn", "find", of_prices).await;
    let service = start_over_the_opening(&house, dec!(101)).await;
    house.pass(130).await;
    house.looked_at().await;
    (house, service, failing)
}

/// They are read again until that works. Until then nobody is stopped for what was
/// lost before today, and no price of today takes the place of the saved ones.
#[tokio::test]
async fn saved_prices_that_are_read_late_are_still_the_base() {
    let (house, _service, failing) = start_without_the_saved("saved_unread").await;
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);

    house.world.db.stop_failing(failing).await;

    until_paused(&house, "S1", "F1").await;
}

#[tokio::test]
async fn a_loss_without_a_base_is_not_known() {
    let (house, service, failing) = start_without_the_saved("saved_deleted").await;
    turn_off(&house).await;

    let deleted = house.delete(&service, "S1").await;

    house.world.db.stop_failing(failing).await;
    let without_price = vec![account("F1")];
    assert_eq!(
        deleted,
        Deleted {
            without_price,
            day_unreadable: Vec::new()
        }
    );
}

/// 101 was the price a week ago. What was lost since then is no loss of today.
#[tokio::test]
async fn a_saved_price_of_a_week_ago_is_no_base() {
    let (house, service) = on_friday("saved_week", dec!(0)).await;
    service.stop().await;
    house.world.time.pass(9 * DAY + 10 * HOUR + 10 * MINUTE);

    let _service = start_over_the_opening(&house, dec!(0)).await;

    house.looked_at().await;
    house.looked_at().await;
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);
    assert_eq!(house.book().await.unwrap().held[0].day_base_price, dec!(86));
    // From there it counts.
    house.price(dec!(70));
    until_paused(&house, "S1", "F1").await;
}

/// Nobody traded it on Monday, and the service has seen that.
#[tokio::test]
async fn an_older_price_is_the_base_when_it_was_seen_on_the_day_before() {
    let (house, service) = on_friday("saved_seen", dec!(0)).await;
    house.until_tomorrow().await;
    house.world.time.pass(2 * DAY + 10 * HOUR);
    house.looked_at().await;
    house.pass(65).await;
    house.looked_at().await;
    service.stop().await;
    house.world.time.pass(DAY);

    let _service = start_over_the_opening(&house, dec!(0)).await;

    until_paused(&house, "S1", "F1").await;
}

/// The lead sells at 86 while nobody knows from which price the day counts. With 90
/// that is a loss of 300, and with 101 one of 1125.
#[tokio::test]
async fn what_is_sold_before_the_saved_prices_are_read_counts_once_they_are() {
    for (last, is_paused) in [(dec!(90), false), (dec!(101), true)] {
        let (house, service) = on_friday(&format!("sold_unread_{last}"), dec!(0)).await;
        house.price(last);
        until_saved(&house, last).await;
        service.stop().await;
        house.world.time.pass(2 * DAY + 10 * HOUR + 10 * MINUTE);
        let db = &house.world.db;
        let of_prices = doc! { "errorCode": 96, "namespace": format!("{}.prices", db.raw.name()) };
        let failing = db.fail("alwaysOn", "find", of_prices).await;
        let _service = start_over_the_opening(&house, dec!(0)).await;
        house.looked_at().await;

        house.lead(Side::Sell, 75);

        house.until_held("F1", 0).await;
        house.looked_at().await;
        house.looked_at().await;
        assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);
        db.stop_failing(failing).await;
        if is_paused {
            until_paused(&house, "S1", "F1").await;
        } else {
            house.looked_at().await;
            house.looked_at().await;
            assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);
            let sold = house.book().await.unwrap().held.remove(0);
            assert_eq!(sold.realised_today, dec!(-300));
        }
    }
}

/// Each read ends only after three seconds, and there is a new one with each look.
/// The fastest of three orders counts, so a busy computer changes nothing.
#[tokio::test]
async fn an_exit_does_not_wait_for_the_saved_prices() {
    let (house, service) = on_friday("saved_hangs", dec!(0)).await;
    service.stop().await;
    house.world.time.pass(2 * DAY + 10 * HOUR + 10 * MINUTE);
    let db = &house.world.db;
    let hangs = doc! {
        "blockConnection": true,
        "blockTimeMS": 10_000,
        "namespace": format!("{}.prices", db.raw.name()),
    };
    let failing = db.fail("alwaysOn", "find", hangs).await;
    let _service = start_over_the_opening(&house, dec!(0)).await;

    let mut fastest = Duration::MAX;
    for (side, held) in [(Side::Sell, 0), (Side::Buy, 75), (Side::Sell, 0)] {
        house.pass(30).await;
        let (sends, began) = (house.sends(), Instant::now());
        house.lead(side, 75);
        house
            .until("nothing was sent", || async { house.sends() > sends })
            .await;
        fastest = fastest.min(began.elapsed());
        house.until_held("F1", held).await;
    }

    db.stop_failing(failing).await;
    assert!(fastest < Duration::from_secs(1), "{fastest:?}");
}
