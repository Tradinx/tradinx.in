//! The user logs in again after the access was removed. The setups stay off, so
//! nothing exits what they have copied.

use mongodb::bson::{doc, Document};
use tradinx::alerts::{Alert, AlertKind};
use tradinx::run::TurnOnError;
use tradinx_core::{Setup, SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::failing::{change_row, two_setups};
use crate::house::*;
use crate::unreadable::{is_marked_as_done, until_open};
use crate::world::{DAY, USER};

const BACK: &str = "Cirrus accepts the login again";

async fn remove(house: &House) {
    house.fake().script(Behaviour::RevokeAccess);
    until_text(house, "does not accept the login any more").await;
}

async fn until_text(house: &House, part: &str) -> String {
    let text = || async {
        let alert = house.alert(AlertKind::AccessRemoved).await;
        alert.map_or(String::new(), |row| row.alert.text)
    };
    let what = format!("nobody says: {part}");
    house
        .pass_until(&what, || async { text().await.contains(part) })
        .await;
    text().await
}

/// The position of F1, with 75 of the user's own, and what the book has of it.
async fn copies(house: &House, position: i64, held: i64) {
    house
        .pass_until("the trade is not copied", || async {
            (house.position("F1"), house.held("F1").await) == (position, held)
        })
        .await;
}

/// L1 sells while nobody can see it. The next day no order book has that sale.
#[tokio::test]
async fn units_that_are_still_open_stay_told_after_the_next_login() {
    let (house, mut service) = two_setups("back_open").await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    remove(&house).await;
    house.lead(Side::Sell, 75);
    service.told();

    house.world.logged_in(USER).await;

    let text = until_text(&house, BACK).await;
    for follower in ["F1", "F2"] {
        let units = format!("75 units of I1 in account {follower}");
        assert!(text.contains(&units), "{text}");
    }
    assert!(text.contains("first cancel every open order"), "{text}");
    let raised = house.alert(AlertKind::AccessRemoved).await.unwrap().count;
    house.looked_at().await;
    house.pass(10).await;
    let again = house.alert(AlertKind::AccessRemoved).await.unwrap().count;
    assert_eq!(again, raised, "nothing new is open");
    assert!(!service.told().contains(&AlertKind::AccessRemoved));
    // Neither a new day nor a restart ends it. It is a Monday then.
    house.world.time.pass(3 * DAY);
    house.looked_at().await;
    service.stop().await;
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    assert_eq!(until_text(&house, BACK).await, text);

    // The user does what it says, and only units of their own are left.
    house.lead_of("F1", INSTRUMENT, Side::Sell, 75);
    is_marked_as_done(&house, AlertKind::AccessRemoved).await;
    house.looked_at().await;
    assert!(house.alert(AlertKind::AccessRemoved).await.is_none());
    let refused = service.refusal("S1").await;
    assert_eq!(refused, TurnOnError::HoldsCopied);
    let refused = refused.to_string();
    assert!(refused.contains("turn it on all the same"), "{refused}");
    house.answered(service.begin(true)).await.unwrap();
    let behind = house.until_alert(AlertKind::LeftBehind).await.alert.text;
    let done = "If you have exited them yourself already, only mark this as done.";
    assert!(behind.contains(done), "{behind}");
    house.lead_of("L1", INSTRUMENT, Side::Buy, 75);
    copies(&house, 150, 75).await;
    house.lead_of("L1", INSTRUMENT, Side::Sell, 75);
    copies(&house, 75, 0).await;
    house.looked_at().await;
    assert_eq!(house.position("F1"), 75);
}

/// A new book has nothing from before, and its alert names what the old one had.
#[tokio::test]
async fn it_is_over_when_no_setup_that_is_off_holds_copied_units() {
    let (house, service) = two_setups("back_on").await;
    remove(&house).await;
    house.world.logged_in(USER).await;
    until_text(&house, BACK).await;

    house.answered(service.begin(true)).await.unwrap();

    house
        .pass_until("F1 is still named", || async {
            let alert = house.alert(AlertKind::AccessRemoved).await;
            !alert.unwrap().alert.text.contains("account F1")
        })
        .await;
    let text = until_text(&house, BACK).await;
    assert!(text.contains("75 units of I1 in account F2"), "{text}");
    // What the new book copies is exited again, so it is not named.
    house.new_stream().await;
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.looked_at().await;
    assert_eq!(until_text(&house, BACK).await, text);
    let behind = house.until_alert(AlertKind::LeftBehind).await.alert.text;
    assert!(behind.contains("75 units of I1 in account F1"), "{behind}");

    let off = house.store().setup(USER, "S2").await.unwrap().unwrap();
    let deleted = house.store().delete_setup(USER, &off, true).await;
    deleted.unwrap();
    until_open(&house, AlertKind::AccessRemoved, false).await;
}

/// Nobody knows what is in it, so it may be anything.
#[tokio::test]
async fn a_book_that_cannot_be_read_counts_as_one_with_open_units() {
    let house = House::new("back_unread", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    let rows = house.world.db.raw.collection::<Document>("books");
    let of = || doc! { "setup_id": "S1" };
    let row = rows.find_one(of()).await.unwrap().unwrap();
    let broken = doc! { "$set": { "book": "broken" } };
    rows.update_one(of(), broken).await.unwrap();
    remove(&house).await;
    let first = house.alert(AlertKind::AccessRemoved).await.unwrap().alert;
    for part in ["first cancel every open order", "look first how many"] {
        assert!(first.text.contains(part), "{}", first.text);
    }
    let unread = "units of the setup S1, which cannot be read";
    assert!(first.text.contains(unread), "{}", first.text);

    house.world.logged_in(USER).await;
    let text = until_text(&house, BACK).await;
    assert!(text.contains(unread), "{text}");

    let book = row.get("book").unwrap().clone();
    let whole = doc! { "$set": { "book": book } };
    rows.update_one(of(), whole).await.unwrap();
    until_open(&house, AlertKind::AccessRemoved, false).await;
}

/// The access is gone once more while the second text is open.
#[tokio::test]
async fn an_access_that_is_removed_again_is_told_again() {
    let (house, mut service) = two_setups("back_gone").await;
    remove(&house).await;
    house.world.logged_in(USER).await;
    until_text(&house, BACK).await;
    house.new_stream().await;
    service.told();

    remove(&house).await;

    house.pass(30).await;
    assert_eq!(service.told(), [AlertKind::AccessRemoved]);
    house.world.logged_in(USER).await;
    until_text(&house, BACK).await;
}

/// An alert about one account says that it waits for the login, so it is over.
#[tokio::test]
async fn the_next_login_ends_what_was_told_about_one_account() {
    let (house, _service) = two_setups("back_account").await;
    remove(&house).await;
    let of_all = house.alert(AlertKind::AccessRemoved).await.unwrap().alert;
    let of_one = Alert {
        account: Some(account("F1")),
        ..of_all
    };
    house.store().raise_alert(USER, &of_one).await.unwrap();
    let accounts = || async {
        let open = house.alerts().await.into_iter();
        let open = open.filter(|row| row.alert.kind == AlertKind::AccessRemoved);
        open.map(|row| row.alert.account).collect::<Vec<_>>()
    };
    assert_eq!(accounts().await.len(), 2);

    house.world.logged_in(USER).await;

    house
        .pass_until("it is still open", || async { accounts().await == [None] })
        .await;
}

/// Only a login that works is told as one.
#[tokio::test]
async fn a_restart_without_a_login_is_not_told_as_one() {
    let (house, service) = two_setups("back_not_yet").await;
    remove(&house).await;
    let told = house.alert(AlertKind::AccessRemoved).await;
    service.stop().await;

    let service = house.start().await;
    in_charge(&service).await;

    // Each look tells of a setup that cannot be read. By the second one the first
    // is over.
    for (id, looks) in [("S1", 1), ("S2", 2)] {
        change_row(&house, "setups", id, doc! { "setup": "broken" }).await;
        house
            .pass_until("nobody looks", || async {
                let open = house.alerts().await.into_iter();
                let failed = open.filter(|row| row.alert.kind == AlertKind::CopyingFailed);
                failed.count() == looks
            })
            .await;
    }
    assert_eq!(house.alert(AlertKind::AccessRemoved).await, told);
}

/// The service was not there for the login.
#[tokio::test]
async fn a_login_during_a_restart_is_seen() {
    let (house, service) = two_setups("back_restart").await;
    remove(&house).await;
    service.stop().await;
    house.world.logged_in(USER).await;

    let _service = house.start().await;

    until_text(&house, BACK).await;
    for id in ["S1", "S2"] {
        let setup: Setup = house.store().setup(USER, id).await.unwrap().unwrap();
        assert_eq!(setup.state, SetupState::Off);
    }
}
