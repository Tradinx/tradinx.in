//! Exits of an earlier book that nobody knows the end of, when an exit of the
//! book of now finds the account empty. Their units are gone too, and it is
//! their own orders that have closed them.

use tradinx::alerts::AlertKind;
use tradinx_core::{Copy, CopyState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, FakeInstrument};

use crate::aside::put_aside;
use crate::desk::*;
use crate::endings::turned_on_again;
use crate::found_gone::told_as_unclear;
use crate::lost::FORGOTTEN;
use crate::room::*;
use crate::still_open::{heard, refuse_cancels, sold_by_hand};

/// F1 holds 150. Nobody answers their exit and nobody sees its order, which has
/// filled. The setup is turned on again.
async fn filled_unseen(name: &str) -> (Room, Copy) {
    let room = Room::holding(name, &["F1"], 150).await;
    room.fake().script(Behaviour::PlaceUnseen);
    let lost = room.sell("2", 150).await.remove(0);
    room.fake().leave_out_orders();
    assert_eq!(end(&lost), (CopyState::Unknown, 150, 0));
    assert_eq!(room.position("F1"), 0);
    turned_on_again(&room, 150).await;
    (room, lost)
}

/// F1 holds 225, and their exit is sent in three orders that rest. Two of them
/// fill when Cirrus does not list them any more, and after a restart nobody
/// knows that they were there. The setup is turned on again.
async fn partly_open(name: &str) -> (Room, Copy) {
    let mut room = Room::holding(name, &["F1"], 225).await;
    room.fake().add_instrument(FakeInstrument {
        freeze_qty: Some(75),
        ..FakeInstrument::new(INSTRUMENT, LOT, PRICE)
    });
    refuse_cancels(&room);
    room.fake().script(Behaviour::RestUnfilled);
    let lost = room.sell("2", 225).await.remove(0);
    assert_eq!(end(&lost), (CopyState::Unknown, 225, 0));
    for order in room.sells("F1").iter().skip(1) {
        room.fake().leave_out_order(&order.order_tag);
        room.fake().fill(&order.order_tag, 75);
    }
    room.restart();
    room.desk.renew_lease().await;
    turned_on_again(&room, 225).await;
    assert_eq!(room.position("F1"), 75);
    (room, lost)
}

/// The lead buys 75, which are copied. The user sells `by_hand` units, and the
/// exit of the 75 finds the account empty.
async fn found_empty(room: &Room, by_hand: i64) {
    buy(room, "3", 75).await;
    sold_by_hand(room, by_hand).await;
    assert_eq!(room.position("F1"), 0);
    let exit = room.sell("4", 75).await.remove(0);
    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    assert_eq!(room.desk.held("F1").await, 0);
}

/// The lead buys 75, and F1 holds so many copied units then.
pub async fn buy(room: &Room, number: &str, held: i64) {
    room.desk.pass(10).await;
    let bought = room.desk.lead(number, Side::Buy, 75).await;
    room.run(&bought).await;
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, held);
}

async fn shows_up(room: &Room, lost: &Copy, filled: i64) {
    room.fake().show_orders();
    heard(room).await;
    assert_eq!(room.desk.copy(&lost.id).await.filled_units, filled);
}

/// It closed the units that it was for.
#[tokio::test]
async fn a_lost_exit_of_an_earlier_book_has_closed_its_own_units() {
    let (room, lost) = filled_unseen("behind_own").await;
    found_empty(&room, 75).await;

    shows_up(&room, &lost, 150).await;

    assert!(room.alerts().await.is_empty());
}

/// It may have filled only now. No more than what is held can be wrong then.
#[tokio::test]
async fn a_lost_exit_of_an_earlier_book_is_told_for_no_more_than_is_held() {
    let (room, lost) = filled_unseen("behind_held").await;
    found_empty(&room, 75).await;
    buy(&room, "5", 75).await;

    shows_up(&room, &lost, 150).await;

    assert_eq!(room.desk.held("F1").await, 75);
    told_as_unclear(&room, 75).await;
}

/// The same when what is held goes only by hand by then.
#[tokio::test]
async fn a_lost_exit_of_an_earlier_book_can_have_closed_units_that_go_by_hand() {
    let (room, lost) = filled_unseen("behind_aside").await;
    found_empty(&room, 75).await;
    buy(&room, "5", 75).await;
    put_aside(&room).await;
    assert_eq!(room.desk.held("F1").await, 0);

    shows_up(&room, &lost, 150).await;

    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    let maybe = " 75 units of I1 in account F1 may have been sold by it";
    assert!(text.contains(maybe), "{text}");
}

/// One of its orders is seen open, so that one is told. The others have closed
/// what they were for.
#[tokio::test]
async fn an_open_exit_of_an_earlier_book_has_closed_its_own_units() {
    let (room, lost) = partly_open("behind_open").await;
    found_empty(&room, 150).await;
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);

    shows_up(&room, &lost, 150).await;

    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
}

#[tokio::test]
async fn an_open_exit_of_an_earlier_book_is_told_for_no_more_than_is_held() {
    let (room, lost) = partly_open("behind_open_held").await;
    found_empty(&room, 150).await;
    buy(&room, "5", 75).await;

    shows_up(&room, &lost, 150).await;

    assert_eq!(room.desk.held("F1").await, 75);
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains(" 75 units of I1 in account F1"), "{text}");
}

/// Two of its orders show up one after the other, and the lead has bought before
/// each. One alert names the units of both.
#[tokio::test]
async fn orders_that_show_up_one_by_one_are_told_together() {
    let (room, lost) = partly_open("behind_one_by_one").await;
    found_empty(&room, 150).await;
    buy(&room, "5", 75).await;
    room.fake().show_one_order();
    heard(&room).await;
    assert_eq!(room.desk.copy(&lost.id).await.filled_units, 75);
    buy(&room, "6", 150).await;

    shows_up(&room, &lost, 150).await;

    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    let maybe = " 150 units of I1 in account F1 may have been sold by it";
    assert!(text.contains(maybe), "{text}");
}

/// The same with one purchase before both. Only its units can be wrong, whichever
/// of the orders has sold them.
#[tokio::test]
async fn units_that_were_bought_once_are_named_once() {
    let (room, lost) = partly_open("behind_bought_once").await;
    found_empty(&room, 150).await;
    buy(&room, "5", 75).await;
    let maybe = " 75 units of I1 in account F1 may have been sold by it";
    room.fake().show_one_order();
    heard(&room).await;
    assert_eq!(room.desk.copy(&lost.id).await.filled_units, 75);
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains(maybe), "{text}");

    shows_up(&room, &lost, 150).await;

    assert_eq!(room.desk.held("F1").await, 75);
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains(maybe), "{text}");
}

/// Units of the book of now leave it with the exit that finds the account
/// empty, and count once. The user has 150 of their own next to 300 copied ones,
/// and an order that seemed never to have reached the broker takes those.
#[tokio::test]
async fn units_that_an_exit_of_this_book_was_for_are_found_gone_only_once() {
    let room = Room::holding("behind_once", &["F1"], 300).await;
    room.by_hand("F1", Side::Buy, 150);
    room.tell().await;
    room.fake().script(Behaviour::PlaceUnseen);
    let first = room.sell("2", 150).await.remove(0);
    room.fake().leave_out_orders();
    room.desk.pass(FORGOTTEN).await;
    room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;
    assert_eq!(
        (room.desk.held("F1").await, room.position("F1")),
        (150, 150)
    );
    room.fake().script(Behaviour::PlaceUnseen);
    let second = room.sell("3", 75).await.remove(0);
    assert_eq!(end(&second), (CopyState::Unknown, 75, 0));
    sold_by_hand(&room, 75).await;
    let exit = room.sell("4", 75).await.remove(0);
    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    assert_eq!(room.desk.copy(&exit.id).await.found_gone, 150);

    shows_up(&room, &first, 150).await;

    let first = room.desk.copy(&first.id).await;
    let second = room.desk.copy(&second.id).await;
    assert_eq!(second.filled_units, 75);
    // They have closed 225, and 150 of those were gone.
    assert_eq!(first.closed_too_many + second.closed_too_many, 75);
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitedTooMuch]);
}
