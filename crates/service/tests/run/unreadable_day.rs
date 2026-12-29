//! What was kept of today for an account cannot be read. Only its entries need it.

use chrono::NaiveDate;
use mongodb::bson::{doc, DateTime, Document};
use rust_decimal_macros::dec;
use tradinx::alerts::{AlertKind, Solved};
use tradinx_core::{CopyState, SetupState, Side, SkipReason};

use crate::closes::on_friday;
use crate::daily_loss::{holding, until_paused};
use crate::failing::{holds, two_setups, until_told};
use crate::house::*;
use crate::repeats::turn_off;
use crate::world::USER;

/// `of` is what the ID of the row says after its day.
async fn break_day(house: &House, of: &str) {
    break_the_day(house, house.day(), of).await;
}

async fn break_the_day(house: &House, day: NaiveDate, of: &str) {
    let days = house.world.db.raw.collection::<Document>("days");
    let id = doc! { "user": USER, "id": format!("{day}{of}") };
    days.delete_one(doc! { "_id": id.clone() }).await.unwrap();
    let row = doc! {
        "_id": id,
        "user": USER,
        "date": day.to_string(),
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

/// F1 has lost 20 with each of its 75 units, and nothing can be kept of that.
#[tokio::test]
async fn whose_loss_cannot_be_kept_is_said() {
    for is_deleted in [true, false] {
        let name = format!("day_not_kept_{is_deleted}");
        let (house, service) = House::holding(&name, &["F1", "F2"], 75).await;
        service.stop().await;
        break_day(&house, "/F1").await;
        let service = house.start().await;
        in_charge(&service).await;
        until_told(&house, true).await;
        house.price(dec!(80));
        house.looked_at().await;
        turn_off(&house).await;

        let named = match is_deleted {
            true => house.delete(&service, "S1").await.day_unreadable,
            false => {
                house
                    .answered(service.begin(true))
                    .await
                    .unwrap()
                    .loss_not_kept
            }
        };

        assert_eq!(named, [account("F1")], "{is_deleted}");
    }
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

/// The alert about the day of F2 cannot be saved either.
#[tokio::test]
async fn a_day_that_cannot_be_read_hides_no_loss_of_another_account() {
    let (house, service) = holding("day_hides", &["F1", "F2"]).await;
    service.stop().await;
    break_day(&house, "/F2").await;
    house.world.db.refuse_inserts("alerts", true).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;

    house.price(dec!(80));

    until_paused(&house, "S1", "F1").await;
    house.world.db.refuse_inserts("alerts", false).await;
    until_told(&house, true).await;
    let told = house.alert(AlertKind::CopyingFailed).await.unwrap().alert;
    assert_eq!(told.account, Some(account("F2")));
}

/// The day of F2 can be read again, and the alert about it cannot be closed.
#[tokio::test]
async fn an_alert_that_cannot_be_closed_hides_no_loss_of_another_account() {
    let (house, service) = holding("day_closes", &["F1", "F2"]).await;
    service.stop().await;
    break_day(&house, "/F2").await;
    let service = house.start().await;
    in_charge(&service).await;
    until_told(&house, true).await;
    house.world.db.refuse_inserts("alerts", true).await;
    repair_days(&house).await;
    house.looked_at().await;

    house.price(dec!(80));

    until_paused(&house, "S1", "F1").await;
    house.world.db.refuse_inserts("alerts", false).await;
    until_told(&house, false).await;
}

/// It gets no entries anyway.
#[tokio::test]
async fn nobody_is_told_about_the_day_of_an_account_whose_setups_are_off() {
    let (house, service) = House::on("day_off", &["F1"]).await;
    house.add(&setup("S2", "L2", &["F2"])).await;
    house.turn_on(&service, "S2").await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    service.stop().await;
    break_day(&house, "/F1").await;
    break_day(&house, "/F2").await;

    let mut service = house.start().await;
    in_charge(&service).await;
    until_told(&house, true).await;
    house.looked_at().await;

    let told = house.alert(AlertKind::CopyingFailed).await.unwrap().alert;
    assert_eq!(told.account, Some(account("F2")));
    assert_eq!(service.told(), [AlertKind::CopyingFailed]);
}

/// It is another trouble when it was over in between.
#[tokio::test]
async fn a_day_that_cannot_be_read_again_is_told_again() {
    let (house, mut service) = House::at_night("day_again", &["F1"]).await;
    let tomorrow = house.day().succ_opt().unwrap();
    service.stop().await;
    break_day(&house, "/F1").await;
    service = house.start().await;
    in_charge(&service).await;
    until_told(&house, true).await;
    repair_days(&house).await;
    until_told(&house, false).await;
    break_the_day(&house, tomorrow, "/F1").await;

    house.until_tomorrow().await;

    until_told(&house, true).await;
    let told = service.told();
    let failed = told
        .iter()
        .filter(|kind| **kind == AlertKind::CopyingFailed);
    assert_eq!(failed.count(), 2, "{told:?}");
}
