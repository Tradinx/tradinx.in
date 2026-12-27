//! The one lot that a follower exits at the end of a lead order, although it
//! owes less. When it is not sold at once, everything after it is the same as if
//! it had been.
//!
//! F1 copies a third and holds two lots, and the lead six.

use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx_core::{Copy, CopyState, Follower, Setup, Side, Size, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::desk::*;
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

fn half() -> Setup {
    let size = Size::Multiplier(dec!(0.5));
    Setup {
        followers: vec![Follower::with_starting_limits(account("F1"), size)],
        ..setup(&[])
    }
}

async fn buy(room: &Room, number: &str, units: i64) {
    let bought = room.desk.lead(number, Side::Buy, units).await;
    room.run(&bought).await;
    room.tell().await;
    room.desk.pass(10).await;
}

/// F1 copies half. The first exit was settled as never placed, and the next one
/// has no answer either. Then the order of the first shows up filled, and the
/// lead trades on before the second is settled too.
#[tokio::test]
async fn a_lot_is_not_sold_for_units_that_an_old_order_has_closed() {
    for (name, bought, sold, left) in [("four", 300, 225, 75), ("two", 150, 75, 0)] {
        let room = Room::with(&format!("lot_after_all_{name}"), half()).await;
        room.open(bought).await;
        // Of the user, so that the account is never empty.
        room.by_hand("F1", Side::Buy, 300);
        room.tell().await;
        room.desk.pass(10).await;
        room.fake().script(Behaviour::PlaceUnseen);
        let first = room.sell("2", sold).await.remove(0);
        room.fake().leave_out_orders();
        assert_eq!(end(&first), (CopyState::Unknown, 75, 0));
        room.fake().script(never_placed());
        room.desk.pass(FORGOTTEN).await;
        room.follow_until_known(&first.id).await;
        room.follow_to_the_end().await;
        room.fake().clear_script();
        let second = room.desk.copy(&format!("{}:next", first.id)).await;
        assert_eq!(end(&second), (CopyState::Unknown, 75, 0));
        room.fake().show_orders();
        room.tell().await;
        room.follow_for(3).await;
        assert_eq!(room.desk.held("F1").await, bought / 2 - 75, "{name}");

        buy(&room, "3", 150).await;
        room.sell("4", 150).await;
        room.desk.pass(FORGOTTEN).await;
        room.follow_until_known(&second.id).await;
        room.follow_to_the_end().await;

        assert_eq!(room.desk.held("F1").await, left, "{name}");
        assert_eq!(room.position("F1"), left + 300, "{name}");
        assert!(room.alerts().await.is_empty(), "{name}");
    }
}

/// The lead has sold two of three lots. The first exit was settled as never
/// placed and shows up filled after all. The next one was never placed. The
/// third may have sold what is still due, so nothing is sent for that.
#[tokio::test]
async fn nothing_is_sent_while_another_exit_may_have_sold_it() {
    let room = Room::holding("lot_may_be_sold", &["F1"], 225).await;
    room.by_hand("F1", Side::Buy, 75);
    room.tell().await;
    room.desk.pass(10).await;
    room.fake().script(Behaviour::PlaceUnseen);
    let first = sell_one(&room, "2").await;
    room.fake().leave_out_orders();
    room.fake().script(never_placed());
    room.desk.pass(FORGOTTEN).await;
    room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;
    room.fake().clear_script();
    let second = room.desk.copy(&format!("{}:next", first.id)).await;
    assert_eq!(end(&second), (CopyState::Unknown, 75, 0));
    room.fake().script(Behaviour::PlaceUnseen);
    let third = sell_one(&room, "3").await;
    assert_eq!(end(&third), (CopyState::Unknown, 75, 0));
    room.fake().show_one_order();
    room.tell().await;
    room.follow_for(3).await;
    assert_eq!(room.desk.held("F1").await, 150);
    let state_of = async |exit: &Copy| room.desk.copy(&exit.id).await.state;
    assert_eq!(state_of(&second).await, CopyState::Unknown);
    let requests = room.exits().len();

    // The second was sent five minutes before the third.
    room.desk.pass(120).await;
    room.follow_until_known(&second.id).await;
    room.follow_for(3).await;

    assert_eq!(state_of(&third).await, CopyState::Unknown);
    assert_eq!(room.exits().len(), requests);
    assert_eq!(room.desk.held("F1").await, 150);
    let alerts = room.alerts().await;
    let told: Vec<_> = alerts
        .iter()
        .map(|row| (row.alert.kind, row.alert.copy_id.as_ref(), row.alert.units))
        .collect();
    let unknown = AlertKind::UnknownResult;
    assert_eq!(told, [(unknown, Some(&third.id), Some(75))]);
    room.fake().show_orders();
    room.tell().await;
    let third = room.follow_until_known(&third.id).await;
    room.follow_for(3).await;
    assert_eq!(end(&third), (CopyState::Copied, 75, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (75, 150));
    assert!(room.alerts().await.is_empty());
}
