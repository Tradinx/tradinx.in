//! The losses of today, when a setup is deleted and when something cannot be
//! read.

use std::time::Duration;

use mongodb::bson::doc;
use rust_decimal_macros::dec;
use tokio::time::sleep;
use tradinx::alerts::AlertKind;
use tradinx::run::{ChangeError, DeleteError, Deleted, NotReady, TurnOnError};
use tradinx_core::{FollowerState, Setup, SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::daily_loss::{holding, limited, turn_off, until_paused};
use crate::failing::{forget_the_last_order, told_as_missing, two_setups, until_told};
use crate::house::*;
use crate::unreadable::put;
use crate::world::USER;

/// F1 follows L2 in S2.
async fn add_the_next(house: &House, service: &Service) {
    let mut next = setup("S2", "L2", &["F1"]);
    limited(&mut next);
    house.add(&next).await;
    house.turn_on(service, "S2").await;
}

/// F1 buys 75 units in S2 and loses so much with each.
async fn loses(house: &House, each: i64) {
    house.lead_of("L2", OTHER, Side::Buy, 75);
    house
        .until("the new units are not held", || async {
            let book = house.store().book(USER, "S2").await.unwrap().unwrap();
            book.held.iter().any(|row| row.units == 75)
        })
        .await;
    house
        .fake()
        .move_price(OTHER, PRICE - rust_decimal::Decimal::from(each));
}

#[tokio::test]
async fn a_setup_that_is_on_is_not_deleted() {
    let (house, service) = House::on("last_on", &["F1"]).await;
    let refused = in_time(service.runner.delete_setup(USER, "S1", true)).await;
    assert_eq!(refused, Err(DeleteError::NotOff));
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    // The second time it is gone already.
    for _ in 0..2 {
        let without_price = Vec::new();
        assert_eq!(
            house.delete(&service, "S1").await,
            Deleted {
                without_price,
                day_unreadable: Vec::new()
            }
        );
    }
    assert_eq!(house.store().setups(USER).await, Ok(Vec::new()));
}

/// Right after a start nobody knows what the 75 units are worth.
#[tokio::test]
async fn a_setup_is_not_deleted_before_its_losses_are_known() {
    let (house, service) = holding("last_no_price", &["F1"]).await;
    house.price(dec!(92));
    house.looked_at().await;
    turn_off(&house).await;
    service.stop().await;
    house.cut_off().await;
    let service = house.start().await;
    in_charge(&service).await;

    let refused = in_time(service.runner.delete_setup(USER, "S1", true)).await;

    assert_eq!(refused, Err(DeleteError::NotReady(NotReady::NoFeed)));
    assert_eq!(house.setup().await.state, SetupState::Off);
    house.fake().open_again().await;
    house.looked_at().await;
    house.delete(&service, "S1").await;
    add_the_next(&house, &service).await;
    loses(&house, 5).await;
    house.looked_at().await;
    assert_eq!(house.state_of("S2", "F1").await, FollowerState::On);
    loses_more(&house).await;
}

/// 8 were lost with each unit in S1.
async fn loses_more(house: &House) {
    house.fake().move_price(OTHER, dec!(94));
    until_paused(house, "S2", "F1").await;
}

/// Without an access no price will come. The answer says whose loss is missing.
#[tokio::test]
async fn whose_loss_is_not_known_is_said() {
    let (house, service) = holding("last_no_access", &["F1"]).await;
    house.fake().script(Behaviour::RevokeAccess);
    house.until_alert(AlertKind::AccessRemoved).await;
    service.stop().await;
    let service = house.start().await;
    in_charge(&service).await;
    let deleted = house.delete(&service, "S1").await;

    let without_price = vec![account("F1")];
    assert_eq!(
        deleted,
        Deleted {
            without_price,
            day_unreadable: Vec::new()
        }
    );
}

/// F1 left S1 when it had lost 600. What its units lost after that is not of the
/// setup any more.
#[tokio::test]
async fn an_account_that_left_before_keeps_what_it_had_lost_by_then() {
    let (house, service) = holding("last_left", &["F1", "F2"]).await;
    house.price(dec!(92));
    house.looked_at().await;
    let without_f1 = |setup: &mut Setup| setup.followers.retain(|row| row.account.0 != "F1");
    house.change_setup(without_f1).await;
    house.looked_at().await;
    house.price(dec!(80));
    turn_off(&house).await;
    house.delete(&service, "S1").await;

    add_the_next(&house, &service).await;

    loses(&house, 5).await;
    house.looked_at().await;
    assert_eq!(house.state_of("S2", "F1").await, FollowerState::On);
    loses_more(&house).await;
}

/// Every read takes long, and whoever asked has gone meanwhile.
#[tokio::test]
async fn nothing_is_deleted_for_a_caller_that_has_gone() {
    let (house, service) = House::on("last_gone", &["F1"]).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    let slow = doc! { "blockConnection": true, "blockTimeMS": 300 };
    let turn = house.world.db.fail("alwaysOn", "find", slow).await;
    let runner = service.runner.clone();
    let asked = tokio::spawn(async move { runner.delete_setup(USER, "S1", true).await });
    sleep(Duration::from_millis(100)).await;
    asked.abort();
    assert!(asked.await.unwrap_err().is_cancelled());
    house.world.db.stop_failing(turn).await;
    house.looked_at().await;
    assert_eq!(house.setup().await.state, SetupState::Off);
}

/// Nobody has looked at this user yet.
#[tokio::test]
async fn a_user_without_a_task_gets_one_for_a_deletion() {
    let (house, service) = House::on("last_new_user", &["F1"]).await;
    let other = Setup {
        user: "user-b".into(),
        ..setup("S9", "L9", &["F9"])
    };
    house.store().create_setup("user-b", &other).await.unwrap();
    let deleted = in_time(service.runner.delete_setup("user-b", "S9", false)).await;
    assert!(deleted.is_ok(), "{deleted:?}");
    assert_eq!(house.store().setups("user-b").await, Ok(Vec::new()));
}

/// An order of the lead was never saved, and the user has not marked that as done.
/// Copying works all the same, and so does the daily loss.
#[tokio::test]
async fn the_loss_counts_while_an_exit_may_be_missing() {
    let (house, _service) = two_setups("last_missing").await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead(Side::Sell, 75);
    until_told(&house, true).await;
    forget_the_last_order(&house).await;
    house.world.db.refuse_setup("books", None).await;
    told_as_missing(&house).await;
    house.change_setup(limited).await;

    house.price(dec!(80));

    until_paused(&house, "S1", "F1").await;
    // The lead is flat, and its position is all that still says so.
    house
        .pass_until("the position of the lead is not told", || async {
            house.alert(AlertKind::PositionChanged).await.is_some()
        })
        .await;
    assert!(house.alert(AlertKind::CopyingFailed).await.is_some());
}

/// The loss of F2 in S2 counts, whatever of S1 cannot be read.
#[tokio::test]
async fn what_cannot_be_read_of_one_setup_hides_no_loss_of_another() {
    for (collection, field) in [("setups", "setup.followers"), ("books", "book")] {
        let (house, _service) = two_setups(&format!("last_unread_{collection}")).await;
        let before = house.store().setup(USER, "S2").await.unwrap().unwrap();
        let mut after = before.clone();
        limited(&mut after);
        let changed = house.store().change_setup(USER, &before, &after).await;
        changed.unwrap();
        house.looked_at().await;
        let value = put(&house, collection, field, "broken").await;
        // Only a book that has changed is read again.
        let version = put(&house, "books", "version", 99_i64).await;
        until_told(&house, true).await;

        house.price(dec!(80));

        until_paused(&house, "S2", "F2").await;
        put(&house, collection, field, value).await;
        put(&house, "books", "version", version).await;
        until_told(&house, false).await;
    }
}

/// The database answers so slowly that nobody would wait for it.
#[tokio::test]
async fn a_deletion_that_takes_long_is_answered_and_goes_on() {
    let mut house = House::new("last_slow", &["F1"]).await;
    house.timings.turn_on = Duration::from_secs(2);
    let service = house.start().await;
    in_charge(&service).await;
    let slow = doc! { "blockConnection": true, "blockTimeMS": 500 };
    let turn = house.world.db.fail("alwaysOn", "find", slow).await;
    let runner = service.runner.clone();
    let asked = tokio::spawn(async move { runner.delete_setup(USER, "S1", true).await });
    sleep(Duration::from_millis(100)).await;

    house.world.time.pass(2);

    let answer = in_time(asked).await.unwrap();
    assert_eq!(answer, Err(DeleteError::GoesOn));
    house.world.db.stop_failing(turn).await;
    house
        .until("it is not deleted", || async { !is_there(&house).await })
        .await;
    let without_price = Vec::new();
    assert_eq!(
        house.delete(&service, "S1").await,
        Deleted {
            without_price,
            day_unreadable: Vec::new()
        }
    );
}

/// The setup waits for the same database, and is on after that or not. Whoever asks
/// again is told.
#[tokio::test]
async fn other_requests_that_take_long_are_answered_too() {
    let mut house = House::new("last_slow_others", &["F1"]).await;
    house.timings.turn_on = Duration::from_secs(2);
    let service = house.start().await;
    in_charge(&service).await;
    let wanted = house.setup().await;
    let slow = doc! { "blockConnection": true, "blockTimeMS": 3_000 };
    let turn = house.world.db.fail("alwaysOn", "find", slow).await;
    let runner = service.runner.clone();
    let on = tokio::spawn(async move { runner.turn_on(USER, "S1", true).await });
    let runner = service.runner.clone();
    let off = tokio::spawn(async move { runner.turn_off(USER, "S1", true).await });
    let runner = service.runner.clone();
    let applied = tokio::spawn(async move { runner.apply(USER, &wanted).await });
    sleep(Duration::from_millis(100)).await;

    house.world.time.pass(2);

    assert_eq!(in_time(off).await.unwrap(), Err(ChangeError::GoesOn));
    assert_eq!(in_time(applied).await.unwrap(), Err(ChangeError::GoesOn));
    house.world.time.pass(10);
    assert_eq!(in_time(on).await.unwrap(), Err(TurnOnError::GoesOn));
    house.world.db.stop_failing(turn).await;
}

async fn is_there(house: &House) -> bool {
    house.store().is_there(USER, "S1").await.unwrap()
}
