//! Orders of lost exits that were found while the database was away. What they
//! have filled must be counted before anybody decides about the rest.

use mongodb::bson::doc;
use tradinx::alerts::AlertKind;
use tradinx_core::{CopyState, OrderState, Side};
use tradinx_fake_cirrus::{Behaviour, Settlement};

use crate::lost::{with_own_units, FORGOTTEN};
use crate::room::*;
use crate::still_open::refuse_cancels;

/// Follows the exits once, while the store fails after so many updates.
async fn follow_until_the_store_fails(room: &Room, updates: i32) {
    let db = &room.desk.world.db;
    let later = doc! { "skip": updates };
    let turn = db.fail(later, "update", doc! { "errorCode": 96 }).await;
    room.follow().await;
    in_time(db.until_failed(&turn)).await;
    db.stop_failing(turn).await;
}

/// The order is found, and the store fails right after the first update of
/// that. The exit has closed its 75 units already.
#[tokio::test]
async fn an_order_that_was_found_is_counted_before_its_exit_is_settled() {
    let (room, first) = with_own_units("found_uncounted", Behaviour::PlaceUnseen).await;
    room.fake().show_orders();
    room.tell().await;
    follow_until_the_store_fails(&room, 1).await;

    room.desk.pass(FORGOTTEN).await;
    let first = room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;

    assert_eq!(room.sold("F1"), 75, "its units are not sold again");
    assert_eq!(end(&first), (CopyState::Copied, 75, 75));
    assert_eq!(room.desk.held("F1").await, 75);
    assert!(room.alerts().await.is_empty());
}

/// The same for an exit that had been taken for never placed.
#[tokio::test]
async fn a_late_order_is_told_when_the_store_was_away_at_first() {
    let (room, first) = with_own_units("late_uncounted", Behaviour::PlaceUnseen).await;
    room.fake().leave_out_orders();
    room.desk.pass(FORGOTTEN).await;
    let settled = room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;
    assert_eq!(end(&settled), (CopyState::Rejected, 75, 0));
    room.fake().show_orders();
    room.tell().await;
    follow_until_the_store_fails(&room, 1).await;

    room.follow_for(3).await;

    let found = room.desk.copy(&first.id).await;
    assert_eq!(end(&found), (CopyState::Copied, 75, 75));
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
}

/// The tag of its order is known, and the store is away in the moment in which
/// the feed brings the fill.
#[tokio::test]
async fn a_fill_that_was_missed_is_counted_before_the_exit_is_settled() {
    let room = Room::holding("fill_uncounted", &["F1"], 150).await;
    room.by_hand("F1", Side::Buy, 150);
    room.tell().await;
    let state = OrderState::Submitted;
    room.fake().script(Behaviour::UnknownSlice { state });
    let first = room.sell("2", 75).await.remove(0);
    assert_eq!(end(&first), (CopyState::Unknown, 75, 0));
    let tag = room.sells("F1").pop().unwrap().order_tag;
    room.fake().settle(&tag, Settlement::Filled);
    let db = &room.desk.world.db;
    let turn = db
        .fail("alwaysOn", "update", doc! { "errorCode": 96 })
        .await;
    room.tell().await;
    in_time(db.until_failed(&turn)).await;
    db.stop_failing(turn).await;

    room.desk.pass(FORGOTTEN).await;
    let first = room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;

    assert_eq!(room.sold("F1"), 75, "its units are not sold again");
    assert_eq!(end(&first), (CopyState::Copied, 75, 75));
    assert!(room.alerts().await.is_empty());
}

/// The same for an exit that had been taken for never placed. Its order was
/// found while it was still open at the broker.
#[tokio::test]
async fn a_late_order_that_fills_after_it_was_found_is_told() {
    let (room, first) = with_own_units("late_resting", Behaviour::RestUnseen).await;
    room.fake().leave_out_orders();
    room.desk.pass(FORGOTTEN).await;
    room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;
    refuse_cancels(&room);
    room.fake().show_orders();
    room.tell().await;
    room.follow_for(3).await;
    let found = room.desk.copy(&first.id).await;
    assert_eq!(end(&found), (CopyState::Rejected, 75, 0));
    let tag = found.tries.last().unwrap().order_tags[0].clone();
    let db = &room.desk.world.db;
    let turn = db
        .fail("alwaysOn", "update", doc! { "errorCode": 96 })
        .await;
    room.fake().fill(&tag, 75);
    room.tell().await;
    in_time(db.until_failed(&turn)).await;
    db.stop_failing(turn).await;

    room.follow_for(3).await;

    let found = room.desk.copy(&first.id).await;
    assert_eq!(end(&found), (CopyState::Copied, 75, 75));
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
}
