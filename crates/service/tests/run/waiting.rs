//! What is said to somebody who waits for a setup to be turned on.

use std::cell::Cell;

use chrono::TimeDelta;
use mongodb::bson::doc;
use tokio::task::JoinHandle;
use tradinx::alerts::AlertKind;
use tradinx::run::{NotReady, TurnOnError, TurnedOn};
use tradinx_core::{SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::house::*;

/// More often than this a look does not read the setups.
const READS_OF_A_LOOK: i32 = 6;

type Turning = JoinHandle<Result<TurnedOn, TurnOnError>>;

/// S1 is off, and the service has looked at everything.
async fn ready(name: &str) -> (House, Service) {
    let house = House::new(name, &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    (house, service)
}

/// The lead buys each time that so many seconds have passed.
async fn trades_every(house: &House, seconds: i64, turning: &Turning) {
    let next = Cell::new(house.world.db.clock.now());
    house
        .pass_until("there is no answer", || {
            let now = house.world.db.clock.now();
            if now >= next.get() {
                next.set(now + TimeDelta::seconds(seconds));
                house.lead(Side::Buy, 75);
            }
            let is_over = turning.is_finished();
            async move { is_over }
        })
        .await;
}

/// Its login is fine, and its order book is only never new enough.
#[tokio::test]
async fn a_lead_that_trades_all_the_time_is_told_as_that() {
    for seconds in [5, 10, 11] {
        let (house, service) = ready(&format!("busy_{seconds}")).await;
        let turning = service.begin(false);
        trades_every(&house, seconds, &turning).await;
        let error = TurnOnError::NotReady(NotReady::LeadIsTrading);
        assert_eq!(turning.await.unwrap(), Err(error), "{seconds}");
        assert_eq!(house.setup().await.state, SetupState::Off);
    }
}

/// It traded some time ago, and since then nothing was read.
#[tokio::test]
async fn an_order_book_that_is_not_read_is_no_trading() {
    let (house, service) = ready("not_read").await;
    house.lead(Side::Buy, 75);
    house.looked_at().await;
    house.fake().stop_order_reads("L1", true);
    let answer = house.answered(service.begin(false)).await;
    let error = TurnOnError::NotReady(NotReady::OrdersNotRead);
    assert_eq!(answer, Err(error));
}

/// The lease is still renewed. It is said after the same time as everything else.
#[tokio::test]
async fn setups_that_cannot_be_read_are_told_as_a_database_that_is_away() {
    let (house, service) = ready("turn_on_no_read").await;
    let setups = format!("{}.setups", house.world.db.raw.name());
    let labels = ["RetryableWriteError"];
    let away = doc! { "errorCode": 96, "errorLabels": labels, "namespace": setups };
    let failing = house.world.db.fail("alwaysOn", "find", away).await;
    let began = house.world.db.clock.now();
    let answer = house.answered(service.begin(false)).await;
    house.world.db.stop_failing(failing).await;
    let error = TurnOnError::NotReady(NotReady::DatabaseAway);
    assert_eq!(answer, Err(error));
    let waited = (house.world.db.clock.now() - began).num_seconds();
    assert!((115..=150).contains(&waited), "{waited}");
}

/// It can go away between any two reads of one look. The next look does it all again, and
/// the live feed stays.
#[tokio::test]
async fn a_database_that_goes_away_in_the_middle_of_a_look_ends_nothing() {
    let (house, _service) = ready("away_in_a_look").await;
    let setups = format!("{}.setups", house.world.db.raw.name());
    let feeds = house.fake().snapshot_sets();
    for reads in 0..READS_OF_A_LOOK {
        let labels = ["RetryableWriteError"];
        let away = doc! { "errorCode": 96, "errorLabels": labels, "namespace": &setups };
        let failing = house.world.db.fail(doc! { "skip": reads }, "find", away);
        let failing = failing.await;
        house.pass_with_looks(2).await;
        house.world.db.until_failed(&failing).await;
        house.world.db.stop_failing(failing).await;
        house.looked_at().await;
        assert_eq!(house.fake().snapshot_sets(), feeds, "{reads}");
    }
}

/// The service is not in charge any more then, and nobody else is.
#[tokio::test]
async fn a_database_that_is_away_is_told_as_that() {
    let (house, service) = ready("turn_on_db").await;
    house.fake().stop_order_reads("L1", true);
    let turning = service.begin(false);
    house.looked_at().await;
    let away = doc! { "errorCode": 91, "closeConnection": false };
    let failing = house.world.db.fail("alwaysOn", "findAndModify", away).await;
    house.world.time.pass(10);
    house
        .until("nobody notices", || async {
            service.runner.health().database_away_since.is_some()
        })
        .await;
    house.world.time.pass(LEASE);
    house
        .until("there is no answer", || async { turning.is_finished() })
        .await;
    let error = TurnOnError::NotReady(NotReady::DatabaseAway);
    assert_eq!(turning.await.unwrap(), Err(error.clone()));
    // The same for whoever asks only now.
    assert_eq!(service.refusal("S1").await, error);
    house.world.db.stop_failing(failing).await;
}

/// Nothing that it waits for can come any more.
#[tokio::test]
async fn who_waits_is_told_at_once_that_the_access_is_gone() {
    let (house, service) = ready("waits_no_access").await;
    house.fake().stop_order_reads("L1", true);
    let began = house.world.db.clock.now();
    let turning = service.begin(false);
    house.looked_at().await;
    assert!(!turning.is_finished());
    house.fake().script(Behaviour::RevokeAccess);
    let answer = house.answered(turning).await;
    assert_eq!(answer, Err(TurnOnError::AccessRemoved));
    let waited = (house.world.db.clock.now() - began).num_seconds();
    assert!(waited < 60, "{waited}");
    assert!(house.alert(AlertKind::CopyingFailed).await.is_none());
}
