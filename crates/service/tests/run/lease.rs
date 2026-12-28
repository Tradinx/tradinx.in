//! Only one copy of the service does the copying.

use std::time::Duration;

use mongodb::bson::{doc, Document};
use tradinx::store::Store;
use tradinx_core::{CopyState, Side};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::house::*;
use crate::world::{OTHER_USER, USER};

#[tokio::test]
async fn losing_the_lease_stops_sending() {
    let (house, service) = House::holding("losing", &["F1"], 75).await;
    // An exit waits for its next try at this moment.
    let refuse = Behaviour::RefuseTimes {
        code: "service_unavailable",
        times: 3,
    };
    house.fake().script(refuse);
    let before = house.sends();
    house.lead(Side::Sell, 75);
    house
        .until("the exit was not tried", || async {
            house.sends() > before
        })
        .await;
    house.give_lease_away(300).await;
    // The next renewal finds out.
    house.world.time.pass(10);
    house
        .until("nobody notices", || async {
            !service.runner.health().is_in_charge
        })
        .await;
    let sends = house.sends();
    // Not even the feed is opened again.
    house.fake().script(Behaviour::DropStream);
    let streams = house.streams();
    house.lead_of("L1", OTHER, Side::Buy, 75);
    for _ in 0..20 {
        house.world.time.pass(5);
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!((house.sends(), house.streams()), (sends, streams));
    assert_eq!(house.held("F1").await, 75);

    // It gets the lease again when the other one is gone.
    house.fake().clear_script();
    house.give_lease_away(0).await;
    house.until_held("F1", 0).await;
    let sold = house.orders_of("F1").into_iter();
    assert_eq!(sold.filter(|order| order.side == Side::Sell).count(), 1);
}

/// Nobody can renew for so long that another copy may have the lease.
#[tokio::test]
async fn a_lease_that_was_not_renewed_in_time_counts_as_lost() {
    let (house, service) = House::on("not_renewed", &["F1"]).await;
    let term = house.term().await;
    house.world.time.pass(LEASE);
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    in_charge(&service).await;
    assert!(house.term().await > term);
    assert_eq!(house.orders_of("F1").len(), 1);
}

/// The database stood still for almost as long as a write may still begin.
#[tokio::test]
async fn a_renewal_that_comes_just_in_time_goes_on() {
    let (house, service) = House::on("just_in_time", &["F1"]).await;
    let term = house.term().await;
    // So that the last renewal is not some seconds old already.
    house.world.time.pass(3);
    house
        .until("the lease was not renewed", || async {
            house.lease_left().await.is_some_and(|left| left >= 14)
        })
        .await;
    house.world.time.pass(8);
    house
        .until("the lease was not renewed", || async {
            house.lease_left().await.is_some_and(|left| left > 8)
        })
        .await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    assert!(service.runner.health().is_in_charge);
    assert_eq!((house.term().await, house.streams()), (term, 1));
}

/// The database would still renew it, but its writes would come too late.
#[tokio::test]
async fn a_renewal_that_comes_late_ends_the_term() {
    let (house, _service) = House::on("late_renewal", &["F1"]).await;
    assert_eq!(house.streams(), 1);
    house.world.time.pass(10);
    house
        .until("no new term began", || async { house.streams() == 2 })
        .await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
}

#[tokio::test]
async fn a_second_copy_waits_and_takes_over() {
    let (house, first) = House::holding("takes_over", &["F1"], 75).await;
    let second = house.start().await;
    house.pass(20).await;
    assert!(first.runner.health().is_in_charge);
    assert!(!second.runner.health().is_in_charge);
    house.lead(Side::Buy, 75);
    house.until_held("F1", 150).await;
    assert_eq!(house.orders_of("F1").len(), 2);

    first.kill();
    house.lead(Side::Sell, 75);
    house.world.time.pass(LEASE);

    house.until_held("F1", 75).await;
    assert!(second.runner.health().is_in_charge);
    assert_eq!(house.orders_of("F1").len(), 3);
}

/// A stop waits for the answer of a request that has begun, and then the next
/// start need not wait for the lease.
#[tokio::test]
async fn a_stop_ends_what_has_begun_and_gives_the_lease_back() {
    let (house, mut service) = House::on("a_stop", &["F1"]).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldAnswer(gate.clone()));
    house.lead(Side::Buy, 75);
    gate.reached().await;
    service.stop.cancel();
    // A fill of now is for the next start.
    house.lead(Side::Buy, 75);
    house.pass(15).await;
    assert!(house.lease_left().await.is_some());
    assert_eq!(house.sends(), 1);

    gate.open();
    service.stopped().await;

    assert_eq!(house.lease_left().await, None);
    let entry = house.entries("F1").await.remove(0);
    assert!(!entry.order_ids.is_empty(), "{entry:?}");
    assert_ne!(entry.state, CopyState::Pending);
    let _next = house.start().await;
    house.until_held("F1", 150).await;
    assert_eq!(house.orders_of("F1").len(), 2);
}

/// Then nobody else may begin before the lease has ended by itself.
#[tokio::test]
async fn a_stop_that_takes_too_long_leaves_the_lease() {
    let mut house = House::new("too_long", &["F1"]).await;
    house.timings.stop = Duration::from_millis(50);
    let mut service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldAnswer(gate.clone()));
    house.lead(Side::Buy, 75);
    gate.reached().await;
    service.stop.cancel();
    service.stopped().await;

    assert!(house.lease_left().await.is_some());
    gate.open();
}

#[tokio::test]
async fn a_database_that_is_away_shows_in_the_health() {
    let (house, service) = House::on("db_away", &["F1"]).await;
    assert_eq!(service.runner.health().database_away_since, None);
    let away = doc! { "errorCode": 91, "closeConnection": false };
    let turn = house.world.db.fail("alwaysOn", "findAndModify", away).await;
    house.world.time.pass(5);
    let failed_at = house.world.db.clock.now();
    house
        .until("nothing shows", || async {
            service.runner.health().database_away_since.is_some()
        })
        .await;
    let since = service.runner.health().database_away_since.unwrap();
    assert_eq!(since.timestamp_millis(), failed_at.timestamp_millis());
    assert!(service.runner.health().is_in_charge);
    // It is away for longer than the lease lasts.
    house.world.time.pass(20);
    house
        .until("the lease counts as held", || async {
            !service.runner.health().is_in_charge
        })
        .await;
    assert_eq!(service.runner.health().database_away_since, Some(since));

    house.world.db.stop_failing(turn).await;
    in_charge(&service).await;
    assert_eq!(service.runner.health().database_away_since, None);
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
}

/// The data of one user cannot be read. The others do not notice it.
#[tokio::test]
async fn what_fails_for_one_user_stops_nobody_else() {
    let house = House::new("one_user", &["F1"]).await;
    house.world.logged_in(OTHER_USER).await;
    let setups = house.world.db.raw.collection::<Document>("setups");
    let mut broken = setups.find_one(doc! {}).await.unwrap().unwrap();
    broken.insert("_id", "broken");
    broken.insert("user", OTHER_USER);
    broken.insert("setup", doc! { "id": "S1" });
    setups.insert_one(broken).await.unwrap();
    let service = house.start().await;
    in_charge(&service).await;
    let other = async { service.runner.turn_on(OTHER_USER, "S1", false).await };
    assert!(in_time(other).await.is_err());

    house.turn_on(&service, "S1").await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.pass(30).await;
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;

    // It goes on as soon as it can.
    setups.delete_one(doc! { "_id": "broken" }).await.unwrap();
    let store: &Store = house.store();
    assert_eq!(store.setups(OTHER_USER).await.unwrap(), []);
    house
        .pass_until("the other user stays away", || async {
            let on = service.runner.turn_on(OTHER_USER, "S1", false);
            on.await == Err(tradinx::run::TurnOnError::NotFound)
        })
        .await;
    assert_eq!(house.store().setups(USER).await.unwrap().len(), 1);
}

/// The feed tells a fill only once. The tick is known already, or the order
/// would be given again with it.
#[tokio::test]
async fn a_fill_waits_until_the_database_is_back() {
    let (house, service) = House::holding("db_back", &["F1"], 75).await;
    let term = house.term().await;
    let away = doc! { "closeConnection": true };
    let turn = house.world.db.fail("alwaysOn", "insert", away).await;
    house.lead(Side::Sell, 75);
    house.world.db.until_failed(&turn).await;
    // The store itself tries for 3 seconds before it gives up.
    tokio::time::sleep(Duration::from_secs(4)).await;
    assert_eq!((house.copies("F1").await.len(), house.sends()), (1, 1));

    house.world.db.stop_failing(turn).await;
    house
        .pass_until("the fill is forgotten", || async {
            house.held("F1").await == 0
        })
        .await;

    assert_eq!((house.orders_of("F1").len(), house.streams()), (2, 1));
    assert_eq!(house.term().await, term);
    assert!(service.runner.health().is_in_charge);
}
