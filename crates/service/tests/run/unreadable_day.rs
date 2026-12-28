//! What was kept of today for an account cannot be read. Only its entries need it.

use mongodb::bson::{doc, DateTime, Document};
use rust_decimal_macros::dec;
use tradinx::alerts::{AlertKind, Solved};
use tradinx_core::{CopyState, Side, SkipReason};

use crate::closes::on_friday;
use crate::failing::{holds, two_setups, until_told};
use crate::house::*;
use crate::world::USER;

/// `of` is what the ID of the row says after its day.
async fn break_day(house: &House, of: &str) {
    let days = house.world.db.raw.collection::<Document>("days");
    let id = doc! { "user": USER, "id": format!("{}{of}", house.day()) };
    days.delete_one(doc! { "_id": id.clone() }).await.unwrap();
    let row = doc! {
        "_id": id,
        "user": USER,
        "date": house.day().to_string(),
        "created_at": DateTime::now(),
        "day": { "account": 9 },
    };
    let insert = days.insert_one(row).bypass_document_validation(true);
    insert.await.unwrap();
}

async fn repair_days(house: &House) {
    let days = house.world.db.raw.collection::<Document>("days");
    days.delete_many(doc! {}).await.unwrap();
}

/// The service reads the days again after a save that has failed.
#[tokio::test]
async fn the_row_of_another_account_holds_up_no_exit_after_a_failed_save() {
    let (house, _service) = on_friday("day_failed_save", dec!(101)).await;
    break_day(&house, "/F9").await;
    let refused = doc! { "collMod": "days", "validator": { "day.account": { "$ne": "F1" } } };
    house.world.db.raw.run_command(refused).await.unwrap();
    house.price(dec!(80));
    house.looked_at().await;
    house.looked_at().await;

    house.lead(Side::Sell, 75);

    holds(&house, "F1", 0).await;
}

#[tokio::test]
async fn a_row_that_cannot_be_read_holds_up_no_exit_after_a_start() {
    for of in ["/F9", "/F1", ""] {
        let name = format!("day_start_{}", of.replace('/', "_"));
        let (house, service) = two_setups(&name).await;
        service.stop().await;
        break_day(&house, of).await;
        let service = house.start().await;
        in_charge(&service).await;

        house.lead(Side::Sell, 75);
        house.lead_of("L2", INSTRUMENT, Side::Sell, 75);

        holds(&house, "F1", 0).await;
        holds(&house, "F2", 0).await;
    }
}

/// Nobody knows whether F1 has lost too much today already.
#[tokio::test]
async fn only_the_account_whose_day_cannot_be_read_gets_no_entries() {
    let (house, service) = House::holding("day_entries", &["F1", "F2"], 75).await;
    service.stop().await;
    break_day(&house, "/F1").await;
    let mut service = house.start().await;
    in_charge(&service).await;
    until_told(&house, true).await;
    let told = house.alert(AlertKind::CopyingFailed).await.unwrap().alert;
    assert_eq!((told.account, told.setup_id), (Some(account("F1")), None));
    assert!(told.text.contains("Exits go on"), "{}", told.text);

    house.lead(Side::Buy, 75);
    house.until_held("F2", 150).await;

    let entry = house.entries("F1").await.remove(1);
    let reason = Some(SkipReason::DayUnreadable);
    assert_eq!((entry.state, entry.reason), (CopyState::Skipped, reason));
    // It comes back when it is closed too early, and is not told again.
    let done = Solved {
        kinds: vec![AlertKind::CopyingFailed],
        account: Some(account("F1")),
        key: None,
        setup_id: None,
        copy_id: None,
    };
    house.store().solve_alerts(USER, &done).await.unwrap();
    house.looked_at().await;
    until_told(&house, true).await;
    house.looked_at().await;
    let is_it = |kind: &AlertKind| *kind == AlertKind::CopyingFailed;
    assert_eq!(service.told().into_iter().filter(is_it).count(), 1);
    // The row is left as it is, so that somebody can look at it.
    let days = house.world.db.raw.collection::<Document>("days");
    let broken = doc! { "day.account": 9 };
    assert_eq!(days.count_documents(broken).await.unwrap(), 1);

    repair_days(&house).await;
    until_told(&house, false).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 150).await;
}

#[tokio::test]
async fn a_row_without_an_account_stops_the_entries_of_all_until_tomorrow() {
    let (house, service) = House::at_night("day_nobody", &["F1", "F2"]).await;
    house.lead(Side::Buy, 75);
    house.until_held("F2", 75).await;
    house.until_held("F1", 75).await;
    service.stop().await;
    break_day(&house, "").await;
    let service = house.start().await;
    in_charge(&service).await;
    until_told(&house, true).await;
    house.lead(Side::Buy, 75);
    house
        .pass_until("the order was not looked at", || async {
            house.entries("F1").await.len() + house.entries("F2").await.len() == 4
        })
        .await;
    for follower in ["F1", "F2"] {
        let entry = house.entries(follower).await.remove(1);
        assert_eq!(entry.reason, Some(SkipReason::DayUnreadable));
    }

    house.until_tomorrow().await;

    until_told(&house, false).await;
}
