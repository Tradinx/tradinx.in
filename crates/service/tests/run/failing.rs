//! A setup for which nothing can be saved. The others go on, and so does
//! everything else of the user.

use std::cell::RefCell;

use mongodb::bson::{doc, Document};
use tradinx::alerts::{AlertKind, SavedAlert, Solved};
use tradinx::store::StoreError;
use tradinx_core::{Setup, SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeAccount};

use crate::house::*;
use crate::world::{DAY, USER};

/// S1 with F1 behind L1, and S2 with F2 behind L2. Both hold 75.
pub async fn two_setups(name: &str) -> (House, Service) {
    let house = House::new(name, &["F1"]).await;
    house.add(&setup("S2", "L2", &["F2"])).await;
    let service = house.start().await;
    in_charge(&service).await;
    for setup in ["S1", "S2"] {
        house.turn_on(&service, setup).await;
    }
    house.lead(Side::Buy, 75);
    house.lead_of("L2", INSTRUMENT, Side::Buy, 75);
    for follower in ["F1", "F2"] {
        holds(&house, follower, 75).await;
    }
    // The fill is counted in the book too.
    house.until_held("F1", 75).await;
    (house, service)
}

pub async fn holds(house: &House, follower: &str, units: i64) {
    let what = format!("{follower} does not hold {units}");
    house
        .pass_until(&what, || async { house.position(follower) == units })
        .await;
}

pub async fn until_told(house: &House, is_open: bool) {
    let what = format!("the alert is not open: {is_open}");
    house
        .pass_until(&what, || async {
            house.alert(AlertKind::CopyingFailed).await.is_some() == is_open
        })
        .await;
}

pub async fn change_row(house: &House, collection: &str, setup_id: &str, change: Document) {
    let rows = house.world.db.raw.collection::<Document>(collection);
    let filter = doc! { "setup_id": setup_id };
    let changed = rows.update_one(filter, doc! { "$set": change }).await;
    assert_eq!(changed.unwrap().modified_count, 1);
}

/// S1 is off and holds copied units, and has got another lead. The store
/// refuses that now, so the row is changed without it.
#[tokio::test]
async fn a_book_of_another_lead_stops_no_other_setup() {
    let (house, _service) = two_setups("other_lead").await;
    house.fake().add_account(USER, FakeAccount::ready("L0"));
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    change_row(&house, "setups", "S1", doc! { "setup.lead": "L0" }).await;
    let rows = house.world.db.raw.collection::<Document>("setup_accounts");
    let lead = doc! { "setup_id": "S1", "account": "L1" };
    let changed = rows.update_one(lead, doc! { "$set": { "account": "L0" } });
    assert_eq!(changed.await.unwrap().modified_count, 1);
    house.looked_at().await;
    house.lead_of("L0", INSTRUMENT, Side::Buy, 75);

    house.lead_of("L2", INSTRUMENT, Side::Sell, 75);

    holds(&house, "F2", 0).await;
    until_told(&house, true).await;
}

/// Every save finds something else than was read, as often as it is tried.
#[tokio::test]
async fn a_save_that_never_fits_stops_no_other_setup() {
    let (house, _service) = two_setups("never_fits").await;
    let rows = house.world.db.raw.collection::<Document>("setup_accounts");
    let lead = doc! { "setup_id": "S1", "account": "L1" };
    let row = rows.find_one_and_delete(lead).await.unwrap().unwrap();
    house.lead(Side::Sell, 75);
    house.lead_of("L2", INSTRUMENT, Side::Sell, 75);

    holds(&house, "F2", 0).await;
    until_told(&house, true).await;

    rows.insert_one(row).await.unwrap();
    holds(&house, "F1", 0).await;
    until_told(&house, false).await;
}

#[tokio::test]
async fn a_setup_that_cannot_be_saved_is_told_once_and_exits_when_it_can() {
    let (house, mut service) = two_setups("cannot_save").await;
    service.told();
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead(Side::Sell, 75);
    until_told(&house, true).await;

    house.lead_of("L2", INSTRUMENT, Side::Sell, 75);
    holds(&house, "F2", 0).await;
    house.pass(300).await;

    assert_eq!(house.position("F1"), 75);
    let told = service.told().into_iter();
    let told = told.filter(|kind| *kind == AlertKind::CopyingFailed);
    assert_eq!(told.count(), 1);
    // The book is behind the lead, and that is no change without an order.
    assert_eq!(house.alert(AlertKind::PositionChanged).await, None);
    let alert = house.alert(AlertKind::CopyingFailed).await.unwrap().alert;
    assert_eq!(alert.setup_id.as_deref(), Some("S1"));
    assert_eq!(alert.account, Some(account("L1")));

    house.world.db.refuse_setup("books", None).await;
    holds(&house, "F1", 0).await;
    until_told(&house, false).await;
    house.until_held("F1", 0).await;
    assert_eq!(house.orders_of("F1").len(), 2);
}

/// The database refuses the alert too at first. The user must still find it.
#[tokio::test]
async fn an_alert_that_could_not_be_saved_is_saved_later() {
    let (house, service) = two_setups("late_alert").await;
    house.world.db.refuse_inserts("alerts", true).await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead(Side::Sell, 75);
    let told = RefCell::new(service);
    let is_told = || async { told.borrow_mut().told().contains(&AlertKind::CopyingFailed) };
    house.pass_until("nobody is told", is_told).await;
    let mut service = told.into_inner();
    assert!(house.alert(AlertKind::CopyingFailed).await.is_none());

    house.world.db.refuse_inserts("alerts", false).await;
    until_told(&house, true).await;
    assert!(!service.told().contains(&AlertKind::CopyingFailed));
}

/// A later order of the lead must not be counted before the one that failed.
#[tokio::test]
async fn the_orders_of_a_lead_are_counted_in_their_order_after_a_failure() {
    let (house, _service) = two_setups("in_order").await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead(Side::Sell, 75);
    until_told(&house, true).await;
    house.world.db.refuse_setup("books", None).await;
    house.lead(Side::Buy, 75);
    // The feed has brought that one when it has brought this one. No time has
    // passed, so nothing was tried again yet.
    house.lead_of("L2", INSTRUMENT, Side::Sell, 75);
    house
        .until("S2 does not go on", || async { house.position("F2") == 0 })
        .await;

    until_told(&house, false).await;
    house
        .pass_until("the last order is not copied", || async {
            house.orders_of("F1").len() == 3
        })
        .await;
    let sides: Vec<Side> = house.orders_of("F1").iter().map(|row| row.side).collect();
    assert_eq!(sides, [Side::Buy, Side::Sell, Side::Buy]);
    house.until_held("F1", 75).await;
}

/// Nothing is known of its orders after the restart, which is not the same as
/// that all of them are saved.
#[tokio::test]
async fn a_failure_does_not_end_before_the_lead_is_heard() {
    let (house, service) = two_setups("not_heard").await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead(Side::Sell, 75);
    until_told(&house, true).await;
    service.stop().await;
    house.world.db.refuse_setup("books", None).await;
    house.change_account("L1", |row| row.status = "login_required");

    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    house.pass(120).await;
    assert!(house.alert(AlertKind::CopyingFailed).await.is_some());
    assert_eq!(house.position("F1"), 75);

    house.change_account("L1", |_| {});
    holds(&house, "F1", 0).await;
    until_told(&house, false).await;
}

/// The exit was not possible before the login. By then the book of the setup
/// cannot be read, and the lead does nothing new that would lead to the exit.
#[tokio::test]
async fn what_is_owed_is_asked_again_when_the_book_can_be_read() {
    let (house, _service) = two_setups("ask_again").await;
    house.change_account("F1", |row| row.status = "login_required");
    house.looked_at().await;
    house.lead(Side::Sell, 75);
    house
        .pass_until("the exit has not failed", || async {
            house.alert(AlertKind::ExitNeeded).await.is_some()
                && house.open_copies().await.is_empty()
        })
        .await;
    let book = saved_book(&house).await;
    change_row(&house, "books", "S1", doc! { "book": "broken" }).await;
    house.change_account("F1", |_| {});
    house.new_stream().await;
    until_told(&house, true).await;
    house.looked_at().await;
    assert_eq!(house.position("F1"), 75);

    change_row(&house, "books", "S1", doc! { "book": book }).await;
    holds(&house, "F1", 0).await;
}

async fn saved_book(house: &House) -> Document {
    let rows = house.world.db.raw.collection::<Document>("books");
    let row = rows.find_one(doc! { "setup_id": "S1" }).await.unwrap();
    row.unwrap().get_document("book").unwrap().clone()
}

#[tokio::test]
async fn a_failure_goes_on_after_a_restart_and_ends_with_the_setup() {
    let (house, service) = two_setups("restart").await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead(Side::Sell, 75);
    until_told(&house, true).await;
    service.stop().await;

    let mut service = house.start().await;
    in_charge(&service).await;
    house.lead_of("L2", INSTRUMENT, Side::Sell, 75);
    holds(&house, "F2", 0).await;
    house.pass(120).await;
    assert!(!service.told().contains(&AlertKind::CopyingFailed));
    assert!(house.alert(AlertKind::CopyingFailed).await.is_some());

    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    // No time passes, so nothing is tried again before it is gone.
    house.world.db.refuse_setup("books", None).await;
    house.delete(&service, "S1").await;
    until_told(&house, false).await;
}

/// The user turns it on again while it fails: the new book has every order, so
/// the next one is copied at once.
#[tokio::test]
async fn turning_on_again_ends_a_failure() {
    let (house, service) = two_setups("on_again").await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead(Side::Sell, 75);
    until_told(&house, true).await;
    // The waits between the tries are long by then.
    house.pass(130).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    house.world.db.refuse_setup("books", None).await;
    house.answered(service.begin(true)).await.unwrap();
    assert!(house.alert(AlertKind::CopyingFailed).await.is_none());
}

/// The order book of a new day, as it is without the sale of the day before.
pub async fn without_the_last_order(house: &House) {
    let tag = house.orders_of("L1").last().unwrap().order_tag.clone();
    house.fake().leave_out_order(&tag);
}

/// The service has such an order book. Until it has worked on that, it still knows
/// the sale and would save it. So it is followed by orders of the other lead.
pub async fn forget_the_last_order(house: &House) {
    without_the_last_order(house).await;
    house.new_stream().await;
    for (side, copied) in [(Side::Buy, 1), (Side::Sell, 2)] {
        house.lead_of("L2", OTHER, side, 75);
        house
            .pass_until("the new order book is not worked on", || async {
                let copies = house.copies("F2").await;
                let own = copies.iter().filter(|copy| copy.key == key(OTHER));
                let done = own.filter(|copy| copy.filled_units == 75).count();
                done == copied
            })
            .await;
    }
}

/// The one alert, and that it says that an exit may be missing.
pub async fn told_as_missing(house: &House) -> SavedAlert {
    house
        .pass_until("the alert does not name a missing exit", || async {
            let alert = house.alert(AlertKind::CopyingFailed).await;
            alert.is_some_and(|row| row.alert.text.contains("may be missing"))
        })
        .await;
    house.alert(AlertKind::CopyingFailed).await.unwrap()
}

/// What could not be saved is never given again, so nobody knows it but the
/// alert.
#[tokio::test]
async fn an_alert_stays_when_an_order_that_was_not_saved_is_gone() {
    let (house, mut service) = two_setups("order_gone").await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead(Side::Sell, 75);
    until_told(&house, true).await;
    forget_the_last_order(&house).await;
    house.world.db.refuse_setup("books", None).await;

    let alert = told_as_missing(&house).await.alert;
    assert_eq!(alert.setup_id.as_deref(), Some("S1"));
    let told = service.told().into_iter();
    let told = told.filter(|kind| *kind == AlertKind::CopyingFailed);
    assert_eq!(told.count(), 2);
    house.new_stream().await;
    house.looked_at().await;
    assert!(house.alert(AlertKind::CopyingFailed).await.is_some());
    assert_eq!(house.position("F1"), 75);

    // Copying goes on meanwhile.
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house
        .pass_until("a new order is not copied", || async {
            house.entries("F1").await.len() == 2
        })
        .await;
    told_as_missing(&house).await;
}

/// The book still has the lead holding what it has sold, so nothing else says
/// that these units are open. The new book does not know them.
#[tokio::test]
async fn units_of_a_missing_exit_are_named_when_the_setup_is_turned_on_again() {
    let (house, service) = two_setups("missing_on_again").await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead(Side::Sell, 75);
    until_told(&house, true).await;
    forget_the_last_order(&house).await;
    house.world.db.refuse_setup("books", None).await;
    told_as_missing(&house).await;

    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    house.answered(service.begin(true)).await.unwrap();

    until_told(&house, false).await;
    assert_eq!(house.position("F1"), 75);
    let left = house.alert(AlertKind::LeftBehind).await;
    let left = left.expect("nothing is told about them").alert;
    assert_eq!((left.units, left.account), (Some(75), Some(account("F1"))));
}

#[tokio::test]
async fn an_alert_stays_when_the_service_starts_on_the_next_morning() {
    let (house, service) = two_setups("next_morning").await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead(Side::Sell, 75);
    until_told(&house, true).await;
    service.stop().await;
    house.world.db.refuse_setup("books", None).await;
    without_the_last_order(&house).await;
    house.world.time.pass(DAY);

    let service = house.start().await;
    in_charge(&service).await;
    told_as_missing(&house).await;
    house.looked_at().await;
    assert_eq!(house.position("F1"), 75);

    // The user has compared the accounts.
    done_by_the_user(&house).await;
    house.looked_at().await;
    house.new_stream().await;
    house.looked_at().await;
    assert!(house.alert(AlertKind::CopyingFailed).await.is_none());
}

async fn done_by_the_user(house: &House) {
    let done = Solved {
        kinds: vec![AlertKind::CopyingFailed],
        account: None,
        key: None,
        setup_id: Some("S1".into()),
        copy_id: None,
    };
    house.store().solve_alerts(USER, &done).await.unwrap();
}

/// An order that comes while saving fails is not tried, and is just as
/// unknown to the book.
#[tokio::test]
async fn an_order_that_waits_behind_the_failed_one_is_kept_too() {
    let (house, _service) = two_setups("waits_behind").await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead_of("L1", OTHER, Side::Buy, 75);
    until_told(&house, true).await;
    house.lead(Side::Sell, 75);
    let kept = || async {
        let alert = house.alert(AlertKind::CopyingFailed).await;
        alert.is_some_and(|row| row.alert.unsaved.len() == 2)
    };
    house.until("the second order is not kept", kept).await;
    forget_the_last_order(&house).await;
    house.world.db.refuse_setup("books", None).await;

    let alert = told_as_missing(&house).await.alert;
    assert_eq!(alert.unsaved.len(), 1);
    assert_eq!(house.position("F1"), 75);
}

/// Its orders are all given again after a while, and the saved ones are not
/// what is missing.
#[tokio::test]
async fn an_alert_ends_when_only_saved_orders_are_gone() {
    let (house, _service) = two_setups("saved_gone").await;
    let book = saved_book(&house).await;
    change_row(&house, "books", "S1", doc! { "book": "broken" }).await;
    house.new_stream().await;
    until_told(&house, true).await;
    forget_the_last_order(&house).await;

    change_row(&house, "books", "S1", doc! { "book": book }).await;
    until_told(&house, false).await;
}

/// The user may close it, but not while an exit may be missing without anybody
/// being told.
#[tokio::test]
async fn an_alert_that_is_closed_too_early_comes_back() {
    let (house, _service) = two_setups("closed_early").await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead(Side::Sell, 75);
    until_told(&house, true).await;
    done_by_the_user(&house).await;
    until_told(&house, true).await;
}

#[tokio::test]
async fn an_alert_about_a_missing_order_ends_with_the_setup() {
    let (house, service) = two_setups("gone_with_it").await;
    house.world.db.refuse_setup("books", Some("S1")).await;
    house.lead(Side::Sell, 75);
    until_told(&house, true).await;
    forget_the_last_order(&house).await;
    house.world.db.refuse_setup("books", None).await;
    told_as_missing(&house).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    house.delete(&service, "S1").await;
    until_told(&house, false).await;
}

/// Its book cannot even be read after a start.
#[tokio::test]
async fn a_book_that_cannot_be_read_stops_no_other_setup() {
    let (house, service) = two_setups("cannot_read").await;
    let book = saved_book(&house).await;
    change_row(&house, "books", "S1", doc! { "book": "broken" }).await;
    service.stop().await;
    house.lead(Side::Sell, 75);
    house.lead_of("L2", INSTRUMENT, Side::Sell, 75);

    let _service = house.start().await;
    holds(&house, "F2", 0).await;
    until_told(&house, true).await;
    assert_eq!(house.position("F1"), 75);

    change_row(&house, "books", "S1", doc! { "book": book }).await;
    holds(&house, "F1", 0).await;
    until_told(&house, false).await;
}

#[tokio::test]
async fn one_setup_that_cannot_be_turned_off_keeps_no_other_on() {
    let (house, _service) = two_setups("not_off").await;
    house.world.db.refuse_setup("setups", Some("S1")).await;
    house.fake().script(Behaviour::RevokeAccess);

    let alert = house.until_alert(AlertKind::AccessRemoved).await.alert;

    for follower in ["F1", "F2"] {
        assert!(alert.text.contains(follower), "{}", alert.text);
    }
    let state = |id: &'static str| {
        let store = house.store();
        async move { store.setup(USER, id).await.unwrap().unwrap().state }
    };
    assert_eq!(state("S2").await, SetupState::Off);
    assert_eq!(state("S1").await, SetupState::On);
    // The next login does not begin copying again.
    house.world.logged_in(USER).await;
    house
        .pass_until("nobody says that the login works", || async {
            let alert = house.alert(AlertKind::AccessRemoved).await.unwrap();
            let text = alert.alert.text;
            // S1 is on in the database, but it copies nothing either.
            text.contains("accepts the login again") && text.contains("account F1")
        })
        .await;
    house.new_stream().await;
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house.looked_at().await;
    assert_eq!(house.entries("F1").await.len(), 1);
    // Nor does it end without a word: this exit is missing until it is off.
    house.lead(Side::Sell, 75);
    until_told(&house, true).await;

    house.world.db.refuse_setup("setups", None).await;
    house
        .pass_until("S1 stays on", || async {
            state("S1").await == SetupState::Off
        })
        .await;
    until_told(&house, false).await;
    house.until_alert(AlertKind::ExitNeeded).await;
    assert_eq!(house.position("F1"), 75);
}

/// Nobody would tell the exits of the old lead.
#[tokio::test]
async fn a_setup_that_holds_copied_units_gets_no_other_lead() {
    let (house, _service) = House::holding("keeps_lead", &["F1"], 75).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    let before = house.setup().await;
    let after = Setup {
        lead: account("L0"),
        ..before.clone()
    };
    let refused = house.store().change_setup(USER, &before, &after).await;
    assert_eq!(refused, Err(StoreError::HoldsCopied));
    assert_eq!(house.setup().await.lead, account("L1"));
}
