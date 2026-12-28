//! Turning a setup on.

use serde_json::{json, Value};
use tokio::task::JoinHandle;
use tradinx::alerts::AlertKind;
use tradinx::run::TurnOnError;
use tradinx_core::{SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeAccount};

use crate::house::*;
use crate::world::USER;

#[tokio::test]
async fn turning_on_does_not_copy_what_is_already_there() {
    let house = House::new("already", &["F1"]).await;
    house.lead(Side::Buy, 150);
    house.lead_of("L1", OTHER, Side::Sell, 75);
    house.world.time.pass(10);
    let service = house.start().await;
    in_charge(&service).await;

    let done = service.turn_on("S1").await.unwrap();

    assert!(done.not_ready.is_empty());
    assert_eq!(house.setup().await.state, SetupState::On);
    // The lead closes 75 of its own from before, and nobody follows.
    house.lead(Side::Sell, 75);
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    assert!(house.exits("F1").await.is_empty());
    assert_eq!(house.orders_of("F1").len(), 1);
    // The newest units go first.
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
    house.lead(Side::Sell, 75);
    house.lead_of("L1", INSTRUMENT, Side::Buy, 150);
    house.until_held("F1", 150).await;
    assert_eq!(house.exits("F1").await.len(), 1);
}

#[tokio::test]
async fn a_polling_account_cannot_be_turned_on_as_lead() {
    let house = House::new("polling", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    for change in [
        |row: &mut FakeAccount| row.updates = Some("polling"),
        |row: &mut FakeAccount| row.updates = None,
        |row: &mut FakeAccount| row.supported = false,
        |row: &mut FakeAccount| row.status = "login_required",
    ] {
        house.change_account("L1", change);
        assert_eq!(service.turn_on("S1").await, Err(TurnOnError::CannotLead));
    }
    assert_eq!(house.setup().await.state, SetupState::Off);
    assert_eq!(house.book().await, None);

    house.change_account("L1", |row| row.updates = Some("postback"));
    assert!(service.turn_on("S1").await.is_ok());
}

#[tokio::test]
async fn what_cannot_be_turned_on_is_said_at_once() {
    let house = House::new("said", &["F1", "F2"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let unknown = setup("S2", "L2", &["F9"]);
    house.fake().add_account(USER, FakeAccount::ready("L2"));
    house.store().create_setup(USER, &unknown).await.unwrap();

    let error = TurnOnError::UnknownFollower(account("F9"));
    assert_eq!(service.turn_on("S2").await, Err(error));
    assert_eq!(service.turn_on("S3").await, Err(TurnOnError::NotFound));

    // A follower that must log in does not keep the others from copying.
    house.change_account("F2", |row| row.status = "login_required");
    house.fake().script(Behaviour::DropStream);
    let streams = || async { house.fake().streams_opened_at().len() >= 2 };
    house.until("the feed did not come back", streams).await;
    let done = service.turn_on("S1").await.unwrap();
    assert_eq!(done.not_ready, [account("F2")]);
    assert_eq!(service.turn_on("S1").await, Err(TurnOnError::NotOff));
}

/// Nothing is known of the lead before the whole set is there.
#[tokio::test]
async fn nothing_is_turned_on_before_the_feed_is_ready() {
    let house = House::new("not_ready", &["F1"]).await;
    house.fake().script(Behaviour::NoSnapshotDone);
    let service = house.start().await;
    in_charge(&service).await;
    let runner = service.runner.clone();
    let turning = tokio::spawn(async move { runner.turn_on(USER, "S1", false).await });
    let has_feed = || async { !house.fake().streams_opened_at().is_empty() };
    house.until("there is no stream", has_feed).await;
    until_answered(&house, &turning).await;
    assert_eq!(turning.await.unwrap(), Err(TurnOnError::NotReady));
    assert_eq!(house.setup().await.state, SetupState::Off);
    assert_eq!(house.book().await, None);
}

/// The task of the user can take the request late, and its time counts from then.
async fn until_answered<T>(house: &House, turning: &JoinHandle<T>) {
    let is_answered = || async { turning.is_finished() };
    house.pass_until("there is no answer", is_answered).await;
}

fn reads(house: &House) -> usize {
    house.requests_to("GET", "/v1/portfolio/positions").len()
}

/// Time goes on by one read of the lead's positions after the other.
async fn until_read(house: &House, is_over: impl Fn() -> bool) {
    while !is_over() {
        let before = reads(house);
        house.pass(3).await;
        let has_read = || async { is_over() || reads(house) > before };
        house.until("the lead was not read again", has_read).await;
    }
}

/// The broker needs some time until its positions have a fill.
#[tokio::test]
async fn a_fill_of_just_now_is_waited_for() {
    let house = House::new("just_now", &["F1"]).await;
    house.fake().lag_positions("L1");
    house.lead(Side::Buy, 75);
    // The feed and the first two reads have the positions from before the fill.
    house.fake().script(Behaviour::LoseRefresh { times: 1 });
    let service = house.start().await;
    in_charge(&service).await;
    let runner = service.runner.clone();
    let turning = tokio::spawn(async move { runner.turn_on(USER, "S1", false).await });
    // A second read only begins when the first has turned nothing on.
    until_read(&house, || reads(&house) >= 2 || turning.is_finished()).await;
    assert_eq!(house.book().await, None);
    assert!(!turning.is_finished());

    until_read(&house, || turning.is_finished()).await;
    turning.await.unwrap().unwrap();
    let book = house.book().await.unwrap();
    assert_eq!(book.lead_net, [(key(INSTRUMENT), 75)]);
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
}

/// As soon as it gets its ID it would look like a new order.
#[tokio::test]
async fn an_order_without_an_id_that_has_filled_is_waited_for() {
    let (house, service) = House::holding("no_id", &["F1"], 75).await;
    let tag = house.orders_of("L1")[0].order_tag.clone();
    let mut row: Value = serde_json::from_str(&house.fake().order_row(&tag)).unwrap();
    row["order_id"] = Value::Null;
    row["order_tag"] = json!("another");
    house.fake().push_order("L1", &row.to_string());
    // The feed has brought it once it has brought what comes after it.
    house.lead(Side::Buy, 75);
    house.until_held("F1", 150).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    let runner = service.runner.clone();
    let turning = tokio::spawn(async move { runner.turn_on(USER, "S1", true).await });
    until_answered(&house, &turning).await;
    assert_eq!(turning.await.unwrap(), Err(TurnOnError::Unsettled));
    assert_eq!(house.setup().await.state, SetupState::Off);
}

/// Units of the time before are not copied any more, and the user must know it.
/// What the new book does not know stays named.
#[tokio::test]
async fn turning_on_again_needs_the_user_while_units_are_open() {
    let (house, mut service) = House::holding("again", &["F1"], 150).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    house.lead(Side::Sell, 150);
    let owed = house.until_alert(AlertKind::ExitNeeded).await;
    assert!(owed.alert.text.contains("150 units"), "{}", owed.alert.text);
    assert_eq!(house.position("F1"), 150);
    house.world.time.pass(10);
    assert_eq!(service.turn_on("S1").await, Err(TurnOnError::HoldsCopied));
    assert_eq!(house.setup().await.state, SetupState::Off);
    let version = house.book().await.unwrap().version;
    // The save of the lead's order has raised it.
    assert_eq!(service.told(), [AlertKind::ExitNeeded]);

    let on = in_time(service.runner.turn_on(USER, "S1", true)).await;

    on.unwrap();
    assert_eq!(house.held("F1").await, 0);
    assert!(house.book().await.unwrap().version > version);
    let left = house.until_alert(AlertKind::LeftBehind).await;
    assert!(left.alert.text.contains("150 units"), "{}", left.alert.text);
    // Nobody but `turn_on` could have told it.
    assert_eq!(service.told(), [AlertKind::LeftBehind]);

    // An exit of the new book does not close the alert about the old one.
    house.lead(Side::Buy, 75);
    house
        .until("nothing is copied", || async {
            house.held("F1").await == 75
        })
        .await;
    house.lead(Side::Sell, 75);
    house
        .until("nothing is exited", || async {
            house.held("F1").await == 0
        })
        .await;
    assert_eq!(house.position("F1"), 150);
    let left = house.alert(AlertKind::LeftBehind).await.unwrap();
    assert!(left.alert.text.contains("150 units"), "{}", left.alert.text);
}

/// Cirrus has a fill in the positions already, and the feed has not told of its
/// order. As soon as it does, the order would look like a new one.
#[tokio::test]
async fn a_fill_that_the_feed_has_not_told_is_waited_for() {
    let house = House::new("not_told", &["F1"]).await;
    house.lead(Side::Buy, 75);
    house.world.time.pass(10);
    let service = house.start().await;
    in_charge(&service).await;
    // This is only known once the feed is ready.
    assert_eq!(service.turn_on("S9").await, Err(TurnOnError::NotFound));
    house.fake().hold_updates(true);
    house.lead(Side::Buy, 75);
    house.world.time.pass(10);
    let runner = service.runner.clone();
    let turning = tokio::spawn(async move { runner.turn_on(USER, "S1", false).await });
    // The last answer is looked at before the next question.
    until_read(&house, || reads(&house) >= 4).await;
    assert_eq!(house.setup().await.state, SetupState::Off);

    house.fake().hold_updates(false);
    house.fake().move_price(INSTRUMENT, PRICE);
    until_read(&house, || turning.is_finished()).await;

    turning.await.unwrap().unwrap();
    let book = house.book().await.unwrap();
    assert_eq!(book.lead_net, [(key(INSTRUMENT), 150)]);
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    assert_eq!(house.entries("F1").await.len(), 1);
}

/// The same when the lead has closed: Cirrus does not list the position any
/// more, and the exit that the feed brings later would look like a new short.
#[tokio::test]
async fn a_close_that_the_feed_has_not_told_is_waited_for() {
    let house = House::new("close_not_told", &["F1"]).await;
    house.lead(Side::Buy, 75);
    house.world.time.pass(10);
    let service = house.start().await;
    in_charge(&service).await;
    assert_eq!(service.turn_on("S9").await, Err(TurnOnError::NotFound));
    house.fake().hold_updates(true);
    house.lead(Side::Sell, 75);
    house.world.time.pass(10);
    let runner = service.runner.clone();
    let turning = tokio::spawn(async move { runner.turn_on(USER, "S1", false).await });
    until_read(&house, || reads(&house) >= 4).await;
    assert_eq!(house.setup().await.state, SetupState::Off);

    house.fake().hold_updates(false);
    house.fake().move_price(INSTRUMENT, PRICE);
    until_read(&house, || turning.is_finished()).await;

    turning.await.unwrap().unwrap();
    assert_eq!(house.book().await.unwrap().lead_net, []);
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    assert_eq!(house.copies("F1").await.len(), 1);
}
