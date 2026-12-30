//! Orders that can still fill when their day ends in India.

use tradinx::alerts::AlertKind;
use tradinx_cirrus::OrderData;
use tradinx_core::{Copy, OrderState, Side};

use crate::endings::turned_on_again;
use crate::found_gone::told_as_unclear;
use crate::room::*;
use crate::still_open::*;

async fn units_open(room: &Room, exit: &Copy) -> i64 {
    let open = room.desk.copy(&exit.id).await.still_open;
    open.iter().map(|order| order.open_units).sum()
}

/// The end of the order is never heard. After midnight in India it can't fill
/// any more, so nobody looks after it from the first follow of the new day on.
#[tokio::test]
async fn an_open_order_is_over_when_its_day_is() {
    let (room, lost) = resting("rests_until_midnight").await;
    sold_by_hand(&room, 150).await;
    found_empty(&room).await;
    // It is 10:30 in India.
    room.desk.pass(13 * 3600).await;
    room.follow().await;
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
    let cancels = room.desk.cancels();

    room.desk.pass(3600).await;
    room.follow().await;

    assert!(room.alerts().await.is_empty());
    room.desk.pass(60).await;
    room.follow_for(3).await;
    assert_eq!(room.desk.cancels(), cancels);
    assert_eq!(units_open(&room, &lost).await, 0);
}

/// F1 holds 75 copied units and 75 of the user's own while the order can still
/// fill. Then the day ends in India, and nobody has heard of the order again.
async fn unheard_at_midnight(name: &str) -> (Room, Copy) {
    let (room, lost) = resting(name).await;
    sold_by_hand(&room, 150).await;
    found_empty(&room).await;
    both_buy(&room).await;
    room.desk.pass(14 * 3600).await;
    room.follow().await;
    (room, lost)
}

/// It may have filled, so the user is told until they have looked.
#[tokio::test]
async fn an_open_order_whose_end_nobody_heard_is_told_after_midnight() {
    let (room, lost) = unheard_at_midnight("unheard_midnight").await;

    told_as_unclear(&room, 75).await;
    assert_eq!(room.desk.held("F1").await, 75, "the book stays");
    let alerts = room.alerts().await;
    let cancels = room.desk.cancels();
    room.desk.pass(60).await;
    room.follow_for(3).await;
    assert_eq!(room.alerts().await, alerts, "it is told once");
    assert_eq!(room.desk.cancels(), cancels);
    assert_eq!(units_open(&room, &lost).await, 0);

    // The next day the order is still listed as it was.
    room.desk.pass(9 * 3600).await;
    room.tell().await;
    room.follow_for(3).await;
    assert_eq!(room.alerts().await, alerts);
    room.sell("6", 75).await;
    assert!(room.alert_kinds().await.contains(&AlertKind::ExitedTooMuch));
}

/// It is counted then, and the units are named once.
#[tokio::test]
async fn an_open_order_that_is_heard_of_after_midnight_is_told_once() {
    let (room, lost) = unheard_at_midnight("unheard_later").await;

    room.fake().fill(&old_order(&room).order_tag, 75);
    heard(&room).await;

    assert_eq!(room.desk.copy(&lost.id).await.filled_units, 75);
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitedTooMuch]);
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains(" 75 units of I1 in account F1"), "{text}");
}

/// The feed has brought the end of the order, and nobody has counted it yet.
#[tokio::test]
async fn an_open_order_that_is_known_to_have_ended_is_not_told_after_midnight() {
    let (room, lost) = resting("heard_at_midnight").await;
    sold_by_hand(&room, 150).await;
    found_empty(&room).await;
    both_buy(&room).await;
    let old = old_order(&room).order_tag;
    let mut rows = room.desk.rows("F1").await.into_iter();
    let row = rows.find(|row| row.order_tag == old).unwrap();
    let ended = OrderData {
        state: OrderState::Cancelled,
        ..row
    };
    room.silence_feed();
    room.desk.pass(14 * 3600).await;

    room.desk.update("F1", ended).await;
    room.follow().await;

    assert!(room.alerts().await.is_empty());
    assert_eq!(units_open(&room, &lost).await, 0);
}

/// The smaller of what the order could still fill and of what is held.
#[tokio::test]
async fn no_more_is_told_after_midnight_than_the_order_could_fill() {
    let (room, _) = resting("unheard_part").await;
    let old = old_order(&room).order_tag;
    room.fake().fill(&old, 50);
    room.tell().await;
    sold_by_hand(&room, 100).await;
    found_empty(&room).await;
    both_buy(&room).await;

    room.desk.pass(14 * 3600).await;
    room.follow().await;

    told_as_unclear(&room, 25).await;
}

/// 25 units were certainly closed, and left the book. Whether the other 50 have
/// filled was never heard, so they are named apart, and 50 are held.
#[tokio::test]
async fn units_that_were_closed_and_those_that_may_have_been_are_told_apart() {
    let (room, _) = resting("unheard_after_part").await;
    sold_by_hand(&room, 150).await;
    found_empty(&room).await;
    both_buy(&room).await;
    room.fake().fill(&old_order(&room).order_tag, 25);
    heard(&room).await;
    assert_eq!(room.desk.held("F1").await, 50);

    room.desk.pass(14 * 3600).await;
    room.follow().await;

    assert_eq!(room.desk.held("F1").await, 50);
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitedTooMuch]);
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    let closed = " 25 units of I1 in account F1 were closed that should have stayed";
    assert!(text.contains(closed), "{text}");
    let maybe = " 50 units of I1 in account F1 may have been sold by it";
    assert!(text.contains(maybe), "{text}");
    // The 25 have left the book, and the 50 are still in it.
    let counted = "still counts 50 units of I1 in account F1 as held";
    assert!(text.contains(counted), "{text}");
}

/// Nobody knows when 75 units of the order have filled, and of the other 75
/// nobody hears whether they have. The same 75 units are held all the time.
#[tokio::test]
async fn units_that_were_unclear_before_midnight_are_still_told_after_it() {
    let (room, _) = partly_filled_unseen("unclear_unheard", 75).await;
    room.fake().show_orders();
    heard(&room).await;
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains(" 75 units of I1 in account F1 may"), "{text}");

    room.desk.pass(14 * 3600).await;
    room.follow().await;

    told_as_unclear(&room, 75).await;
}

/// The order is of an exit of an earlier book, so the 25 units that it has
/// certainly closed still count as held, also when the day is over.
#[tokio::test]
async fn the_next_exit_can_still_sell_too_many_after_midnight() {
    let (room, _) = resting("unheard_earlier_book").await;
    turned_on_again(&room, 150).await;
    let bought = room.desk.lead("3", Side::Buy, 75).await;
    room.run(&bought).await;
    sold_by_hand(&room, 225).await;
    let exit = room.sell("4", 75).await.remove(0);
    assert_eq!(room.desk.copy(&exit.id).await.found_gone, 75);
    both_buy(&room).await;
    room.fake().fill(&old_order(&room).order_tag, 25);
    heard(&room).await;
    let closed = " 25 units of I1 in account F1 were closed";
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains(closed), "{text}");
    assert!(text.contains(SELLS_AS_MANY_AGAIN), "{text}");

    room.desk.pass(14 * 3600).await;
    room.follow().await;

    assert_eq!(room.desk.held("F1").await, 75);
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains(closed), "{text}");
    assert!(text.contains(SELLS_AS_MANY_AGAIN), "{text}");
    let maybe = " 50 units of I1 in account F1 may have been sold by it";
    assert!(text.contains(maybe), "{text}");
}
