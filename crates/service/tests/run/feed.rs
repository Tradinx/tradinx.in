//! The live feed is lost, comes back, or does not know something.

use chrono::{DateTime, Utc};
use serde_json::json;
use tradinx::alerts::AlertKind;
use tradinx_core::{CopyKind, CopyState, Side, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::house::*;
use crate::world::USER;

fn missing(account: &str, kind: Option<&str>) -> String {
    let mut message =
        json!({ "type": "missing", "account": account, "code": "stale", "reason": "x" });
    if let Some(kind) = kind {
        message["kind"] = json!(kind);
    }
    message.to_string()
}

/// An entry that is late is not sent, and an exit always is.
#[tokio::test]
async fn fills_missed_while_disconnected() {
    let (house, _service) = House::holding("missed", &["F1"], 150).await;
    house.cut_off().await;
    house.lead(Side::Sell, 75);
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house.pass(65).await;
    assert_eq!(house.held("F1").await, 150);

    house.fake().open_again().await;

    house.until_held("F1", 75).await;
    assert_eq!(house.exits("F1").await.len(), 1);
    let entries = house.entries("F1").await;
    let late: Vec<_> = entries
        .iter()
        .filter(|copy| copy.key == key(OTHER))
        .collect();
    assert_eq!(late.len(), 1);
    let why = (late[0].state, late[0].reason);
    assert_eq!(why, (CopyState::Skipped, Some(SkipReason::TooLate)));
    assert_eq!(house.orders_of("F1").len(), 2);
}

/// The lead is out first and then in again. The other way round only a part of
/// what is copied would be sold. The set has the newest first.
#[tokio::test]
async fn missed_fills_are_counted_from_the_oldest() {
    let (house, _service) = House::holding("oldest", &["F1"], 150).await;
    house.cut_off().await;
    house.lead(Side::Sell, 150);
    house.pass(5).await;
    house.lead(Side::Buy, 150);
    house.pass(65).await;

    house.fake().open_again().await;

    house.until_held("F1", 0).await;
    let entry = house.entries("F1").await.remove(1);
    let why = (entry.state, entry.reason);
    assert_eq!(why, (CopyState::Skipped, Some(SkipReason::TooLate)));
    assert_eq!(house.exits("F1").await.len(), 1);
}

/// The lead was in and out again within seconds, and both are heard at once, the
/// newest first: in a new set, or in a whole order book outside one. Counted as
/// they came, the follower would first get an order to go short.
#[tokio::test]
async fn an_order_book_that_is_newest_first_sends_nobody_to_the_wrong_side() {
    for is_in_a_set in [true, false] {
        let name = format!("newest_first_{is_in_a_set}");
        let (house, _service) = House::on(&name, &["F1"]).await;
        house.fake().hold_updates(true);
        house.lead(Side::Buy, 75);
        house.pass(2).await;
        house.lead(Side::Sell, 75);
        if is_in_a_set {
            house.new_stream().await;
        } else {
            let orders = house.orders_of("L1").into_iter().rev();
            let rows = orders.map(|order| house.fake().order_row(&order.order_tag));
            let rows: Vec<serde_json::Value> = rows
                .map(|row| serde_json::from_str(&row).unwrap())
                .collect();
            let snapshot = json!({
                "type": "snapshot", "account": "L1", "kind": "orders", "data": rows,
            });
            house.fake().send_message(USER, &snapshot.to_string());
        }
        house
            .until("the second order was not counted", || async {
                house.book().await.unwrap().lead_orders.len() == 2
            })
            .await;
        house.fake().hold_updates(false);

        house
            .pass_until("the follower is not out", || async {
                house.exits("F1").await.len() == 1 && house.open_copies().await.is_empty()
            })
            .await;
        // The lead can be out before the entry is sent, and then nothing is.
        let copies = house.copies("F1").await;
        let sides: Vec<Side> = copies.iter().map(|copy| copy.side).collect();
        assert_eq!(sides, [Side::Buy, Side::Sell], "{is_in_a_set}");
        let sent = house.orders_of("F1");
        let sent: Vec<Side> = sent.iter().map(|order| order.side).collect();
        assert!(sent.is_empty() || sent == sides, "{sent:?}");
        assert_eq!((house.held("F1").await, house.position("F1")), (0, 0));
    }
}

/// The broker of the lead does not say when an order filled. Live that is now,
/// and after a gap it can be long ago.
#[tokio::test]
async fn a_missed_fill_without_a_time_is_late() {
    let (house, _service) = House::on("no_time", &["F1"]).await;
    let without_time = |tag: &str| {
        let row = house.fake().order_row(tag);
        let mut row: serde_json::Value = serde_json::from_str(&row).unwrap();
        row["broker_updated_at"] = serde_json::Value::Null;
        row
    };
    house.fake().hold_updates(true);
    house.lead(Side::Buy, 75);
    let first = house.orders_of("L1")[0].order_tag.clone();
    let row = without_time(&first).to_string();
    house.fake().push_order("L1", &row);
    house
        .until("the live one is not copied", || async {
            house.sends() == 1
        })
        .await;

    house.lead_of("L1", OTHER, Side::Buy, 75);
    let second = house.orders_of("L1")[1].order_tag.clone();
    house.fake().script(Behaviour::NoSnapshotDone);
    let rows = json!([without_time(&second), without_time(&first)]);
    house.new_stream().await;
    let snapshot = json!({
        "type": "snapshot", "account": "L1", "kind": "orders", "data": rows,
    });
    house.fake().send_message(USER, &snapshot.to_string());
    let done = json!({ "type": "snapshot_done" }).to_string();
    house.fake().send_message(USER, &done);

    house
        .until("the second one is not saved", || async {
            house.entries("F1").await.len() == 2
        })
        .await;
    let entry = house.entries("F1").await.remove(1);
    let why = (entry.state, entry.reason);
    assert_eq!(why, (CopyState::Skipped, Some(SkipReason::TooLate)));
}

/// Not known is not empty. The lead is not flat, and neither is the follower.
#[tokio::test]
async fn missing_orders_mean_unknown_not_none() {
    let (house, _service) = House::holding("unknown", &["F1", "F2"], 75).await;
    let before = (house.book().await, house.sends());
    house.change_account("L1", |row| row.status = "login_required");
    house.change_account("F1", |row| row.status = "login_required");
    house.new_stream().await;
    // They are asked for every few seconds from now on.
    let looks = house.requests_to("GET", "/v1/accounts").len();
    house
        .pass_until("nobody asks for the accounts", || async {
            house.requests_to("GET", "/v1/accounts").len() >= looks + 3
        })
        .await;
    assert_eq!((house.book().await, house.sends()), before);
    assert!(house.exits("F1").await.is_empty() && house.exits("F2").await.is_empty());
    assert!(house.alerts().await.is_empty());

    // What the lead has done meanwhile is known as soon as it is back.
    house.lead(Side::Sell, 75);
    house.change_account("L1", |row| row.status = "ready");
    house.change_account("F1", |row| row.status = "ready");
    house.new_stream().await;
    for follower in ["F1", "F2"] {
        house.until_held(follower, 0).await;
        assert_eq!(house.orders_of(follower).len(), 2);
    }
}

/// The same outside a set, for each kind of data.
#[tokio::test]
async fn what_is_missing_changes_nothing() {
    let (house, _service) = House::holding("nothing", &["F1", "F2"], 75).await;
    for account in ["L1", "F2"] {
        for kind in [None, Some("orders"), Some("positions"), Some("funds")] {
            house.fake().send_message(USER, &missing(account, kind));
        }
    }
    house.caught_up().await;
    // Nobody knows either whether anything can be sent into F2 now.
    let entries = house.entries("F2").await;
    assert_eq!(entries[1].reason, Some(SkipReason::LoginNeeded));
    for follower in ["F1", "F2"] {
        assert_eq!(house.held(follower).await, 75);
        let exits = house.exits(follower).await;
        assert!(exits.iter().all(|exit| exit.key != key(INSTRUMENT)));
    }
    assert!(house.alerts().await.is_empty());
}

/// The user has sold more than was copied, so an exit would close what is the
/// user's own. The last thing that the feed said is the time before that.
#[tokio::test]
async fn an_exit_does_not_trust_positions_that_are_missing() {
    let (house, _service) = House::holding("not_trusted", &["F1"], 75).await;
    house.fake().hold_updates(true);
    house.lead_of("F1", INSTRUMENT, Side::Sell, 150);
    house
        .fake()
        .send_message(USER, &missing("F1", Some("positions")));
    house.lead(Side::Sell, 75);
    let tag = house.orders_of("L1").last().unwrap().order_tag.clone();
    let row = house.fake().order_row(&tag);
    let before = house.sends();
    house.fake().push_order("L1", &row);

    house
        .pass_until("nobody is told", || async {
            house.alert(AlertKind::PositionTurned).await.is_some()
        })
        .await;
    assert_eq!(house.position("F1"), -75);
    assert_eq!(house.sends(), before);
}

/// The same for an exit that is tried again after the connection was lost.
#[tokio::test]
async fn an_exit_does_not_trust_positions_from_before_the_loss() {
    let (house, _service) = House::holding("from_before", &["F1"], 75).await;
    let refuse = Behaviour::RefuseTimes {
        code: "service_unavailable",
        times: 1,
    };
    house.fake().script(refuse);
    let before = house.sends();
    house.lead(Side::Sell, 75);
    house
        .until("the exit was not tried", || async {
            house.sends() > before
        })
        .await;
    house.fake().hold_updates(true);
    house.lead_of("F1", INSTRUMENT, Side::Sell, 150);
    house.fake().script(Behaviour::NoSnapshotDone);
    house.new_stream().await;

    house
        .pass_until("nobody is told", || async {
            house.alert(AlertKind::PositionTurned).await.is_some()
        })
        .await;
    assert_eq!(house.position("F1"), -75);
    assert_eq!(house.sends(), before + 1);
}

/// A part of a set can be older than what was told after it.
#[tokio::test]
async fn nothing_is_copied_before_the_set_is_complete() {
    let (house, _service) = House::holding("half_a_set", &["F1"], 75).await;
    house.fake().script(Behaviour::NoSnapshotDone);
    house.new_stream().await;
    house.lead(Side::Sell, 75);
    house.looked_at().await;
    assert!(house.exits("F1").await.is_empty());

    let done = json!({ "type": "snapshot_done" }).to_string();
    house.fake().send_message(USER, &done);

    house.until_held("F1", 0).await;
    assert_eq!(house.orders_of("F1").len(), 2);
}

#[tokio::test]
async fn a_feed_that_stays_lost_is_told_once() {
    let (house, mut service) = House::on("stays_lost", &["F1"]).await;
    service.told();
    house.cut_off().await;
    for _ in 0..11 {
        house.pass(10).await;
    }
    assert!(house.alerts().await.is_empty());

    house
        .pass_until("nobody is told", || async {
            house.alert(AlertKind::FeedLost).await.is_some()
        })
        .await;
    for _ in 0..30 {
        house.pass(10).await;
    }
    assert_eq!(service.told(), [AlertKind::FeedLost]);

    house.fake().open_again().await;
    house
        .until("the alert stays", || async {
            house.alerts().await.is_empty()
        })
        .await;
}

/// At night nothing is lost with it.
#[tokio::test]
async fn a_feed_that_is_lost_while_no_market_is_open_is_not_told() {
    let (house, service) = House::on("at_night", &["F1"]).await;
    let night: DateTime<Utc> = "2027-01-16T05:00:00Z".parse().unwrap();
    let left = (night - house.world.db.clock.now()).num_seconds();
    house.cut_off().await;
    service.kill();
    house.world.time.pass(left as u64);
    let mut service = house.start().await;
    in_charge(&service).await;
    for _ in 0..20 {
        house.pass(10).await;
    }
    assert!(house.alerts().await.is_empty());
    assert!(service.told().is_empty());
}

/// Nothing is told any more, and the entry is cancelled in time all the same.
#[tokio::test]
async fn an_entry_that_rests_is_followed_without_the_feed() {
    let (house, _service) = House::on("rests", &["F1"]).await;
    house.fake().script(Behaviour::RestUnfilled);
    house.lead(Side::Buy, 75);
    house
        .until("nothing was sent", || async {
            house.orders_of("F1").len() == 1
        })
        .await;
    let code = Behaviour::CloseStream {
        code: 4000,
        times: 10_000,
    };
    house.fake().script(code);
    house.fake().script(Behaviour::DropStream);
    house
        .pass_until("the entry was not ended", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    let entry = house.entries("F1").await.remove(0);
    assert_eq!(entry.state, CopyState::Skipped, "{entry:?}");
    assert!(matches!(entry.kind, CopyKind::Entry { limit: Some(_) }));
    assert_eq!(house.held("F1").await, 0);
}

/// The whole order book of the lead comes outside a set, without the times of
/// the broker or with them.
async fn after_ten_minutes(name: &str, has_time: bool) -> House {
    let house = House::new(name, &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    house.change_account("L1", |row| row.status = "login_required");
    house.new_stream().await;
    house.looked_at().await;
    // Only the order book tells them.
    house.fake().hold_updates(true);
    house.lead(Side::Buy, 75);
    house.pass(600).await;
    house.lead_of("L1", OTHER, Side::Buy, 75);
    let rows = house.orders_of("L1").into_iter().map(|order| {
        let row = house.fake().order_row(&order.order_tag);
        let mut row: serde_json::Value = serde_json::from_str(&row).unwrap();
        if !has_time {
            row["broker_updated_at"] = serde_json::Value::Null;
        }
        row
    });
    let rows: Vec<_> = rows.collect();
    let message = json!({
        "type": "portfolio", "account": "L1", "kind": "orders", "data": rows,
    });
    house.fake().send_message(USER, &message.to_string());
    house
        .until("the orders are not counted", || async {
            house.entries("F1").await.len() == 2
        })
        .await;
    house
        .pass_until("copies are open", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    service.stop().await;
    house
}

/// Nobody knows how old these fills are.
#[tokio::test]
async fn a_whole_order_book_without_times_is_not_live() {
    let house = after_ten_minutes("whole_no_time", false).await;
    for entry in house.entries("F1").await {
        let why = (entry.state, entry.reason);
        assert_eq!(why, (CopyState::Skipped, Some(SkipReason::TooLate)));
    }
    assert!(house.orders_of("F1").is_empty());
}

#[tokio::test]
async fn a_new_fill_of_a_whole_order_book_is_copied() {
    let house = after_ten_minutes("whole_time", true).await;
    let entries = house.entries("F1").await;
    let of = |name: &str| entries.iter().find(|copy| copy.key == key(name)).unwrap();
    assert_eq!(of(INSTRUMENT).reason, Some(SkipReason::TooLate));
    assert_eq!(of(OTHER).state, CopyState::Copied);
    assert_eq!(house.orders_of("F1").len(), 1);
}
