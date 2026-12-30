//! That a stop for the daily loss is neither forgotten nor left untold.

use mongodb::bson::oid::ObjectId;
use mongodb::bson::{doc, DateTime, Document};
use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx_core::{FollowerState, Side};

use crate::closes::on_friday;
use crate::daily_loss::{holding, limited, turn_off, turn_on_again, until_paused};
use crate::house::*;
use crate::world::{DAY, HOUR, MINUTE, USER};

/// The results of F1 cannot be saved, or can again.
async fn refuse_f1(house: &House, is_refused: bool) {
    let validator = match is_refused {
        true => doc! { "day.account": { "$ne": "F1" } },
        false => doc! {},
    };
    let command = doc! { "collMod": "days", "validator": validator };
    house.world.db.raw.run_command(command).await.unwrap();
}

/// F1 has lost 600 with an earlier book and loses 450 with this one. The save of
/// that fails while F2 of another setup is stopped in the same look.
#[tokio::test]
async fn a_save_that_fails_makes_nobody_forget_a_loss() {
    let (house, service) = holding("stop_save", &["F1"]).await;
    house.price(dec!(92));
    house.looked_at().await;
    turn_off(&house).await;
    turn_on_again(&house, &service).await;
    let mut next = setup("S2", "L2", &["F2"]);
    limited(&mut next);
    next.followers[0].daily_loss = Some(dec!(400));
    house.add(&next).await;
    house.turn_on(&service, "S2").await;
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house.lead_of("L2", OTHER, Side::Buy, 75);
    house
        .until("the new units are not held", || async {
            let both = [house.entries("F1").await, house.entries("F2").await];
            let last = both.iter().filter_map(|entries| entries.last());
            last.filter(|entry| entry.key == key(OTHER) && entry.filled_units == 75)
                .count()
                == 2
        })
        .await;
    house.looked_at().await;
    refuse_f1(&house, true).await;

    house.fake().move_price(OTHER, dec!(94));

    until_paused(&house, "S2", "F2").await;
    house.looked_at().await;
    refuse_f1(&house, false).await;
    until_paused(&house, "S1", "F1").await;
    let days = house.store().days(USER, house.day()).await.unwrap();
    assert_eq!(days.stopped(), [account("F1"), account("F2")].into());
}

/// The answer to the save of a stop is lost. Here every save fails, and the row is
/// written past that.
#[tokio::test]
async fn a_stop_is_known_when_the_answer_to_its_save_was_lost() {
    let (house, _service) = holding("stop_answer", &["F1"]).await;
    refuse_f1(&house, true).await;
    house.price(dec!(80));
    house.looked_at().await;
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);

    let id = format!("{}/F1", house.day());
    let row = doc! {
        "_id": { "user": USER, "id": id },
        "user": USER,
        "date": house.day().to_string(),
        "created_at": DateTime::now(),
        "write": ObjectId::new(),
        "day": { "account": "F1", "results": [], "is_stopped": true },
    };
    let days = house.world.db.raw.collection("days");
    let write = days.insert_one(row).bypass_document_validation(true);
    write.await.unwrap();

    until_paused(&house, "S1", "F1").await;
}

/// The alert of Friday is open again, as if nobody had been able to close it. F1
/// is stopped in the very look that closes it.
#[tokio::test]
async fn a_stop_is_told_next_to_the_alert_of_an_earlier_day() {
    let (house, service) = on_friday("stop_told", dec!(101)).await;
    house.price(dec!(80));
    until_paused(&house, "S1", "F1").await;
    house.until_alert(AlertKind::DailyLoss).await;
    service.stop().await;
    house.world.time.pass(2 * DAY + 10 * HOUR + 10 * MINUTE);
    let mut service = house.start().await;
    house.looked_at().await;
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);
    pause(&house, FollowerState::Paused { until: None }).await;
    house.fake().first_price(INSTRUMENT, dec!(60), dec!(80));
    house.looked_at().await;
    assert_eq!(service.told(), []);

    open_again(&house).await;
    pause(&house, FollowerState::On).await;

    until_paused(&house, "S1", "F1").await;
    assert_eq!(service.told(), [AlertKind::DailyLoss]);
    let told = house.alert(AlertKind::DailyLoss).await.unwrap();
    assert_eq!(told.at.date_naive(), house.day());
}

async fn open_again(house: &House) {
    let rows = house.world.db.raw.collection::<Document>("alerts");
    let change = doc! { "$set": { "is_open": true }, "$unset": { "closed_at": "" } };
    let changed = rows.update_many(doc! {}, change).await.unwrap();
    assert_eq!(changed.modified_count, 1);
}

/// The user has paused F1, which reaches its limit then. The price recovers.
async fn reached_in_a_pause(name: &str) -> (House, Service) {
    let (house, service) = on_friday(name, dec!(101)).await;
    pause(&house, FollowerState::Paused { until: None }).await;
    house.price(dec!(80));
    house.looked_at().await;
    house.price(dec!(100));
    house.looked_at().await;
    assert_eq!(house.alert(AlertKind::DailyLoss).await, None);
    (house, service)
}

async fn pause(house: &House, state: FollowerState) {
    house
        .change_setup(|setup| setup.followers[0].state = state.clone())
        .await;
}

/// Also after a new start.
#[tokio::test]
async fn a_limit_that_is_reached_in_a_pause_counts_for_the_day() {
    let (house, service) = reached_in_a_pause("stop_in_pause").await;
    service.stop().await;
    let _service = house.start().await;
    house.looked_at().await;

    pause(&house, FollowerState::On).await;

    until_paused(&house, "S1", "F1").await;
    house.until_alert(AlertKind::DailyLoss).await;
}

/// Only the user ends a pause that the user chose.
#[tokio::test]
async fn a_pause_of_the_user_stays_on_the_day_after_such_a_limit() {
    let (house, _service) = reached_in_a_pause("stop_pause_stays").await;
    house.until_tomorrow().await;
    house.looked_at().await;
    let state = house.state_of("S1", "F1").await;
    assert_eq!(state, FollowerState::Paused { until: None });

    pause(&house, FollowerState::On).await;

    house.looked_at().await;
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);
}
