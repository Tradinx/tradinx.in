//! What a deleted setup has lost is saved once, and for its own day.

use std::collections::BTreeMap;

use chrono::NaiveDate;
use mongodb::bson::{doc, Document};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx::days::{BookId, Days};
use tradinx_core::{AccountId, Setup, SetupState, Side};

use crate::daily_loss::{holding, limited, turn_off};
use crate::house::*;
use crate::world::USER;

/// Shorter than the service waits for an answer.
fn slow() -> Document {
    doc! { "blockConnection": true, "blockTimeMS": 1500 }
}

/// What the accounts have made on this day in books that ended.
async fn kept(house: &House, day: NaiveDate) -> BTreeMap<AccountId, Decimal> {
    let days = house.store().days(USER, day).await.unwrap();
    days.kept(&BookId {
        setup_id: "none".into(),
        began_at: 0,
    })
}

fn lost(accounts: &[&str]) -> BTreeMap<AccountId, Decimal> {
    let lost = accounts.iter().map(|name| (account(name), dec!(-600)));
    lost.collect()
}

async fn is_there(house: &House, setup_id: &str) -> bool {
    house.store().is_there(USER, setup_id).await.unwrap()
}

/// The write takes so long that a new day begins meanwhile.
#[tokio::test]
async fn what_is_deleted_at_midnight_counts_for_the_day_before() {
    let (house, service) = House::at_night("deleted_midnight", &["F1"]).await;
    house.change_setup(limited).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.price(dec!(92));
    house.looked_at().await;
    turn_off(&house).await;
    house.pass(house.until_midnight() - 3).await;
    let yesterday = house.day();
    let turn = house.world.db.fail("alwaysOn", "delete", slow()).await;
    let runner = service.runner.clone();
    let asked = tokio::spawn(async move { runner.delete_setup(USER, "S1", true).await });
    house.world.db.until_failed(&turn).await;

    house.world.time.pass(5);

    assert_ne!(house.day(), yesterday);
    assert!(is_there(&house, "S1").await, "the write was not held up");
    house.world.db.stop_failing(turn).await;
    let deleted = in_time(asked).await.unwrap();
    assert!(deleted.is_ok(), "{deleted:?}");
    assert_eq!(kept(&house, yesterday).await, lost(&["F1"]));
    let days = house.store().days(USER, house.day()).await;
    assert_eq!(days, Ok(Days::default()));
}

/// Nothing of it is saved then.
#[tokio::test]
async fn a_deletion_that_a_crash_breaks_off_is_done_again() {
    let (house, service) = holding("deleted_crash", &["F1"]).await;
    house.price(dec!(92));
    house.looked_at().await;
    turn_off(&house).await;
    let turn = house.world.db.fail("alwaysOn", "delete", slow()).await;
    let runner = service.runner.clone();
    let asked = tokio::spawn(async move { runner.delete_setup(USER, "S1", true).await });
    house.world.db.until_failed(&turn).await;

    service.kill();
    asked.abort();
    house.world.db.stop_failing(turn).await;

    assert!(is_there(&house, "S1").await);
    assert_eq!(kept(&house, house.day()).await, lost(&[]));
    // Until the lease of the first one is over.
    house.world.time.pass(16);
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    // MongoDB ends the write of the first one after some seconds.
    house
        .until("it cannot be deleted", || async {
            let deleted = service.runner.delete_setup(USER, "S1", true).await;
            deleted.is_ok()
        })
        .await;
    assert!(!is_there(&house, "S1").await);
    assert_eq!(kept(&house, house.day()).await, lost(&["F1"]));
}

#[tokio::test]
async fn two_deletions_at_once_save_each_loss_once() {
    let (house, service) = holding("deleted_twice", &["F1"]).await;
    let mut next = setup("S2", "L2", &["F2"]);
    limited(&mut next);
    house.add(&next).await;
    house.turn_on(&service, "S2").await;
    house.lead_of("L2", INSTRUMENT, Side::Buy, 75);
    house
        .until("the units of S2 are not held", || async {
            let book = house.store().book(USER, "S2").await.unwrap().unwrap();
            book.held.iter().any(|row| row.units == 75)
        })
        .await;
    house.price(dec!(92));
    house.looked_at().await;
    turn_off(&house).await;
    let before = house.store().setup(USER, "S2").await.unwrap().unwrap();
    let off = Setup {
        state: SetupState::Off,
        ..before.clone()
    };
    let changed = house.store().change_setup(USER, &before, &off).await;
    changed.unwrap();

    let delete = |setup_id| house.delete(&service, setup_id);
    tokio::join!(delete("S1"), delete("S2"), delete("S1"), delete("S2"));

    assert_eq!(house.store().setups(USER).await, Ok(Vec::new()));
    assert_eq!(kept(&house, house.day()).await, lost(&["F1", "F2"]));
}
