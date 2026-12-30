//! A follower that has lost too much today gets nothing new until tomorrow.

use chrono::TimeDelta;
use mongodb::bson::{self, doc, Document};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx::alerts::{Alert, AlertKind};
use tradinx_core::{CopyState, FollowerState, Product, Setup, SetupState, Side, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::house::*;
use crate::world::{DAY, HOUR, MINUTE, USER};

/// Of 75 units, each of which loses 1 when the price falls by 1.
const LIMIT: Decimal = dec!(1000);
const TICK: Decimal = dec!(0.05);

/// With this limit for every follower.
pub async fn holding(name: &str, followers: &[&str]) -> (House, Service) {
    let (house, service) = House::on(name, followers).await;
    house.change_setup(limited).await;
    buys(&house, "L1");
    for follower in followers {
        house.until_held(follower, 75).await;
    }
    let held = house.book().await.unwrap().held;
    assert!(held.iter().all(|row| row.day_base_price == PRICE));
    (house, service)
}

/// The followers pay one tick more than the lead, and so exactly `PRICE`.
pub fn buys(house: &House, lead: &str) {
    let price = PRICE - TICK;
    let (fake, product) = (house.fake(), Product::Mis);
    fake.lead_fill(lead, INSTRUMENT, product, Side::Buy, 75, price);
}

pub fn limited(setup: &mut Setup) {
    for follower in &mut setup.followers {
        follower.daily_loss = Some(LIMIT);
        // Less than a tick, so everybody pays at most one tick more than the lead.
        follower.max_gap_pct = Some(dec!(0.01));
    }
}

pub async fn until_paused(house: &House, setup_id: &str, follower: &str) {
    let until = house.day().succ_opt();
    house
        .pass_until("the follower is not paused", || async {
            house.state_of(setup_id, follower).await == FollowerState::Paused { until }
        })
        .await;
}

/// S1 is off, and it is known by now what that means.
pub async fn turn_off(house: &House) {
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    house.looked_at().await;
}

/// The reason why the newest entry of F1 was not sent.
async fn why_not_sent(house: &House, entries: usize) -> Option<SkipReason> {
    house
        .until("the order of the lead was not looked at", || async {
            house.entries("F1").await.len() == entries
        })
        .await;
    house.entries("F1").await.remove(entries - 1).reason
}

/// A look that comes right before the order pauses the follower for it.
fn is_for_the_loss(reason: Option<SkipReason>) -> bool {
    let reasons = [SkipReason::DailyLoss, SkipReason::FollowerPaused];
    reason.is_some_and(|reason| reasons.contains(&reason))
}

pub async fn turn_on_again(house: &House, service: &Service) {
    let asked = service.begin(true);
    house.answered(asked).await.unwrap();
}

/// S2 takes F1 over, with a lead of its own.
async fn move_to_another_setup(house: &House, service: &Service) {
    turn_off(house).await;
    house.delete(service, "S1").await;
    let mut other = setup("S2", "L2", &["F1"]);
    limited(&mut other);
    house.add(&other).await;
    house.turn_on(service, "S2").await;
}

#[tokio::test]
async fn daily_loss_pauses_until_tomorrow() {
    let (house, mut service) = holding("loss", &["F1", "F2"]).await;
    house
        .change_setup(|setup| setup.followers[1].daily_loss = Some(dec!(5000)))
        .await;
    house.price(dec!(87));
    house.looked_at().await;
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);

    // 14 x 75 = 1050.
    house.price(dec!(86));

    until_paused(&house, "S1", "F1").await;
    assert_eq!(house.state_of("S1", "F2").await, FollowerState::On);
    let alert = house.until_alert(AlertKind::DailyLoss).await;
    assert_eq!(alert.alert.account, Some(account("F1")));
    assert!(alert.alert.text.contains("1000"), "{}", alert.alert.text);

    // Nothing new for F1, and its exit goes on.
    house.lead(Side::Buy, 75);
    house.until_held("F2", 150).await;
    house.lead(Side::Sell, 150);
    house.until_held("F2", 0).await;
    house.until_held("F1", 0).await;
    let entries = house.entries("F1").await;
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[1].reason, Some(SkipReason::FollowerPaused));
    house.looked_at().await;
    assert_eq!(house.alert(AlertKind::DailyLoss).await.unwrap().count, 1);
    let told = service.told();
    let losses = told.iter().filter(|kind| **kind == AlertKind::DailyLoss);
    assert_eq!(losses.count(), 1);
}

#[tokio::test]
async fn open_entries_are_cancelled_when_the_daily_loss_is_reached() {
    let (house, _service) = holding("loss_open", &["F1"]).await;
    house.fake().script(Behaviour::RestUnfilled);
    house.lead(Side::Buy, 75);
    house
        .until("the entry is not at the broker", || async {
            house.orders_of("F1").len() == 2
        })
        .await;

    house.price(dec!(80));

    until_paused(&house, "S1", "F1").await;
    house
        .until("the entry is not cancelled", || async {
            house.orders_of("F1")[1].state.is_final()
        })
        .await;
    house.until_held("F1", 75).await;
}

/// The site offers no way to go on, and no other way helps either.
#[tokio::test]
async fn a_follower_that_was_stopped_today_cannot_go_on_today() {
    let (house, service) = holding("loss_resumed", &["F1"]).await;
    house.price(dec!(80));
    until_paused(&house, "S1", "F1").await;
    house.price(dec!(100));

    house
        .change_setup(|setup| setup.followers[0].state = FollowerState::On)
        .await;
    until_paused(&house, "S1", "F1").await;

    // Not even with a new book.
    turn_off(&house).await;
    house
        .change_setup(|setup| setup.followers[0].state = FollowerState::On)
        .await;
    turn_on_again(&house, &service).await;
    until_paused(&house, "S1", "F1").await;
    assert_eq!(house.alert(AlertKind::DailyLoss).await.unwrap().count, 1);
}

#[tokio::test]
async fn a_stop_goes_with_the_account_into_another_setup() {
    let (house, service) = holding("loss_moved", &["F1"]).await;
    house.price(dec!(80));
    until_paused(&house, "S1", "F1").await;
    house.price(dec!(100));

    move_to_another_setup(&house, &service).await;

    let until = house.day().succ_opt();
    assert_eq!(
        house.state_of("S2", "F1").await,
        FollowerState::Paused { until }
    );
    house.lead_of("L2", OTHER, Side::Buy, 75);
    house
        .until("the order of the lead was not looked at", || async {
            house.copies("F1").await.len() == 2
        })
        .await;
    let entry = house.entries("F1").await.remove(1);
    assert_eq!(entry.state, CopyState::Skipped);
    assert_eq!(entry.reason, Some(SkipReason::FollowerPaused));
}

/// 600 were lost with units that the new book does not know, and the new ones
/// lose 450.
#[tokio::test]
async fn what_was_lost_before_counts_with_a_new_book() {
    let (house, service) = holding("loss_kept", &["F1"]).await;
    house.price(dec!(92));
    house.looked_at().await;
    turn_off(&house).await;
    turn_on_again(&house, &service).await;
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);
    assert_eq!(house.held("F1").await, 0);

    house.lead_of("L1", OTHER, Side::Buy, 75);
    house
        .until("the new units are not held", || async {
            house.held("F1").await == 75
        })
        .await;
    house.fake().move_price(OTHER, dec!(95));
    house.looked_at().await;
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);

    // A restart knows it too.
    service.stop().await;
    let _service = house.start().await;
    house.fake().move_price(OTHER, dec!(94));
    until_paused(&house, "S1", "F1").await;
}

#[tokio::test]
async fn what_was_lost_in_a_deleted_setup_counts_in_the_next_one() {
    let (house, service) = holding("loss_deleted", &["F1"]).await;
    house.price(dec!(92));
    house.looked_at().await;

    move_to_another_setup(&house, &service).await;

    // What the units of the old setup do from now on does not count.
    house.price(dec!(50));
    house.lead_of("L2", OTHER, Side::Buy, 75);
    house
        .until("the new units are not held", || async {
            house.fake().position("F1", OTHER, Product::Mis) == 75
        })
        .await;
    house.fake().move_price(OTHER, dec!(95));
    house.looked_at().await;
    assert_eq!(house.state_of("S2", "F1").await, FollowerState::On);

    house.fake().move_price(OTHER, dec!(94));
    until_paused(&house, "S2", "F1").await;
}

/// What a position was up when the old book ended is not booked, so it does not
/// give room for new losses.
#[tokio::test]
async fn an_open_profit_is_not_kept() {
    let (house, service) = holding("loss_profit", &["F1"]).await;
    house.price(dec!(120));
    house.looked_at().await;
    turn_off(&house).await;
    turn_on_again(&house, &service).await;

    house.lead_of("L1", OTHER, Side::Buy, 75);
    house
        .until("the new units are not held", || async {
            house.held("F1").await == 75
        })
        .await;
    house.fake().move_price(OTHER, dec!(86));

    until_paused(&house, "S1", "F1").await;
}

#[tokio::test]
async fn a_stopped_follower_goes_on_the_next_day() {
    let (house, _service) = House::at_night("loss_over", &["F1"]).await;
    house.change_setup(limited).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.price(dec!(80));
    until_paused(&house, "S1", "F1").await;

    house.until_tomorrow().await;

    // The old loss does not count again.
    assert_eq!(house.state_of("S1", "F1").await, FollowerState::On);
    assert_eq!(house.alert(AlertKind::DailyLoss).await, None);
    assert_eq!(house.held("F1").await, 75);
}

/// Time stands still, so hardly any look comes between the price and the order.
#[tokio::test]
async fn an_entry_sees_the_loss_of_its_moment() {
    let (house, _service) = holding("loss_now", &["F1"]).await;
    house.price(dec!(80));
    house.lead_of("L1", OTHER, Side::Buy, 75);
    assert!(is_for_the_loss(why_not_sent(&house, 2).await));
}

/// The same for a follower that the user has just turned on again.
#[tokio::test]
async fn an_entry_sees_a_stop_of_today_at_once() {
    let (house, _service) = holding("loss_resumed_now", &["F1"]).await;
    house.price(dec!(80));
    until_paused(&house, "S1", "F1").await;
    house.price(dec!(100));
    house.looked_at().await;
    house
        .change_setup(|setup| setup.followers[0].state = FollowerState::On)
        .await;
    house.lead_of("L1", OTHER, Side::Buy, 75);
    let reason = why_not_sent(&house, 2).await;
    assert_eq!(reason, Some(SkipReason::FollowerPaused));
}

/// 600 were lost with an earlier book. The first thing that a new start finds is
/// an order of the lead.
#[tokio::test]
async fn an_entry_sees_what_was_kept_right_after_a_start() {
    let (house, service) = holding("loss_start", &["F1"]).await;
    house.price(dec!(92));
    house.looked_at().await;
    turn_off(&house).await;
    turn_on_again(&house, &service).await;
    house.looked_at().await;
    service.stop().await;
    house
        .change_setup(|setup| setup.followers[0].daily_loss = Some(dec!(500)))
        .await;
    house.lead_of("L1", OTHER, Side::Buy, 75);

    let _service = house.start().await;

    assert!(is_for_the_loss(why_not_sent(&house, 2).await));
}

/// The price fell by 20 on Friday. On Monday that is no loss of the day, also
/// for the first order that a new start finds.
#[tokio::test]
async fn the_first_order_of_a_day_sees_no_loss_of_the_day_before() {
    let (house, service) = House::at_night("loss_monday", &["F1"]).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    service.stop().await;
    house.change_setup(limited).await;
    house.price(dec!(80));
    house
        .fake()
        .change_instrument(INSTRUMENT, |found| found.prev_close = dec!(80));
    // Monday, 10:00 in India.
    house.world.time.pass(2 * DAY + 10 * HOUR + 10 * MINUTE);
    house.lead(Side::Buy, 75);

    let _service = house.start().await;

    assert_eq!(why_not_sent(&house, 2).await, None);
    house.until_held("F1", 150).await;
}

/// A look ends early while it cannot close the alert of an earlier day.
async fn no_look_ends(house: &House) {
    let old = Alert {
        kind: AlertKind::DailyLoss,
        setup_id: Some("S9".into()),
        account: Some(account("F9")),
        key: None,
        copy_id: None,
        text: "Paused until tomorrow.".into(),
        units: None,
        is_sold: false,
        lead_holds: None,
        uncounted: 0,
        cause: None,
        unsaved: Vec::new(),
    };
    house.store().raise_alert(USER, &old).await.unwrap();
    let db = &house.world.db.raw;
    let yesterday = house.world.db.clock.now() - TimeDelta::days(1);
    let yesterday = bson::DateTime::from_millis(yesterday.timestamp_millis());
    let alerts = db.collection::<Document>("alerts");
    let of_s9 = doc! { "parts.setup_id": "S9" };
    let change = doc! { "$set": { "at": yesterday } };
    alerts.update_one(of_s9, change).await.unwrap();
    let validator = doc! { "parts.setup_id": { "$ne": "S9" } };
    let command = doc! { "collMod": "alerts", "validator": validator };
    db.run_command(command).await.unwrap();
}

/// 600 were lost with the old book. Right after the start the user lowers the limit
/// below that, and the first order comes before a look has read the new book.
#[tokio::test]
async fn an_entry_right_after_a_new_start_sees_what_was_lost_before() {
    let (house, service) = holding("loss_new_book", &["F1"]).await;
    house.price(dec!(92));
    house.looked_at().await;
    turn_off(&house).await;
    no_look_ends(&house).await;
    turn_on_again(&house, &service).await;
    let lower = |setup: &mut Setup| setup.followers[0].daily_loss = Some(dec!(500));
    house.change_setup(lower).await;

    house.lead_of("L1", OTHER, Side::Buy, 75);

    let reason = why_not_sent(&house, 2).await;
    assert_eq!(reason, Some(SkipReason::DailyLoss));
}
