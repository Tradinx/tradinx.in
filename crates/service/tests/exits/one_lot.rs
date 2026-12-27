//! The one lot that a follower exits at the end of a lead order, although it
//! owes less. When it is not sold at once, everything after it is the same as if
//! it had been.
//!
//! F1 copies a third and holds two lots, and the lead six.

use tradinx::alerts::AlertKind;
use tradinx_core::{Copy, CopyState, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::endings::a_third;
use crate::lost::{never_placed, FORGOTTEN};
use crate::room::*;

async fn holding_two_lots(name: &str) -> Room {
    let room = Room::with(name, a_third()).await;
    room.open(450).await;
    assert_eq!(room.desk.held("F1").await, 150);
    room
}

/// The lead sells one lot.
async fn sell_one(room: &Room, number: &str) -> Copy {
    room.sell(number, 75).await.remove(0)
}

/// After the first lot, two sells give nothing, and the third the last lot.
async fn assert_goes_on_as_usual(room: &Room, numbers: [&str; 3]) {
    let [second, third, last] = numbers;
    for number in [second, third] {
        let exit = sell_one(room, number).await;
        assert_eq!(end(&exit), (CopyState::Skipped, 0, 0));
        assert_eq!(exit.reason, Some(SkipReason::BelowOneLot));
        assert_eq!((room.desk.held("F1").await, room.position("F1")), (75, 75));
    }
    assert_eq!(
        end(&sell_one(room, last).await),
        (CopyState::Copied, 75, 75)
    );
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
    assert!(room.alerts().await.is_empty());
}

#[tokio::test]
async fn one_lot_goes_and_the_next_sells_give_nothing() {
    let room = holding_two_lots("lot_usual").await;
    let first = sell_one(&room, "2").await;
    assert_eq!(end(&first), (CopyState::Copied, 75, 75));
    assert_goes_on_as_usual(&room, ["3", "4", "5"]).await;
}

#[tokio::test]
async fn a_lot_that_was_lost_and_is_found_changes_nothing() {
    let room = holding_two_lots("lot_found").await;
    room.fake().script(Behaviour::PlaceUnseen);
    let first = sell_one(&room, "2").await;
    assert_eq!(end(&first), (CopyState::Unknown, 75, 0));
    let text = room.text_of(AlertKind::UnknownResult).await;
    assert!(text.contains(" 75 units of I1 in account F1"), "{text}");

    room.fake().show_orders();
    room.tell().await;
    let first = room.follow_until_known(&first.id).await;

    assert_eq!(end(&first), (CopyState::Copied, 75, 75));
    assert_goes_on_as_usual(&room, ["3", "4", "5"]).await;
}

/// The lead sells again before it is found.
#[tokio::test]
async fn a_lot_that_is_lost_counts_as_sold() {
    let room = holding_two_lots("lot_lost").await;
    room.fake().script(Behaviour::PlaceUnseen);
    let first = sell_one(&room, "2").await;

    let second = sell_one(&room, "3").await;

    assert_eq!(end(&second), (CopyState::Skipped, 0, 0));
    room.fake().show_orders();
    room.tell().await;
    let first = room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;
    assert_eq!(end(&first), (CopyState::Copied, 75, 75));
    assert_eq!((room.sold("F1"), room.desk.held("F1").await), (75, 75));
    assert!(room.alerts().await.is_empty());
}

#[tokio::test]
async fn a_lot_that_was_never_placed_is_sold_once() {
    let room = holding_two_lots("lot_unplaced").await;
    room.fake().script(never_placed());
    let first = sell_one(&room, "2").await;
    room.fake().clear_script();
    assert_eq!(end(&first), (CopyState::Unknown, 75, 0));

    room.desk.pass(FORGOTTEN).await;
    let first = room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;

    assert_eq!(end(&first), (CopyState::Rejected, 75, 0));
    assert_eq!((room.sold("F1"), room.desk.held("F1").await), (75, 75));
    assert_goes_on_as_usual(&room, ["3", "4", "5"]).await;
}

#[tokio::test]
async fn a_lot_that_failed_goes_with_the_next_sell_and_no_other_lot() {
    let room = holding_two_lots("lot_failed").await;
    let code = "invalid_request";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    let first = sell_one(&room, "2").await;
    assert_eq!(end(&first), (CopyState::Rejected, 75, 0));
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains(" 75 units of I1 in account F1"), "{text}");

    let second = sell_one(&room, "3").await;

    assert_eq!(end(&second), (CopyState::Copied, 75, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (75, 75));
    assert!(room.alerts().await.is_empty());
    let third = sell_one(&room, "4").await;
    assert_eq!(end(&third), (CopyState::Skipped, 0, 0));
    assert_eq!(room.sold("F1"), 75);
}
