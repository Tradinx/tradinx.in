//! Orders that can still fill after the account was seen empty. They are not
//! why it was empty, and what they fill then closes units that came later.

use chrono::TimeDelta;
use mongodb::bson::{doc, Document};
use tradinx::alerts::AlertKind;
use tradinx::run::exits::{follow_exits, run_copies};
use tradinx_cirrus::OrderData;
use tradinx_core::{Copy, CopyState, OrderState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, FakeOrder, Gate, Settlement};

use crate::endings::begun_again;
use crate::found_gone::told_as_unclear;
use crate::lost::FORGOTTEN;
use crate::room::*;

/// Only said when no book has counted the units.
pub const SELLS_AS_MANY_AGAIN: &str = "the next exit can sell as many again";

pub fn refuse_cancels(room: &Room) {
    let reason = "broker_rejected";
    (0..400).for_each(|_| room.fake().script(Behaviour::RefuseCancel { reason }));
}

/// The first order of this app that sells.
pub fn old_order(room: &Room) -> FakeOrder {
    let mut sells = room.sells("F1").into_iter();
    sells.find(|row| row.app.is_some()).unwrap()
}

/// The copied units are sold by hand, long enough ago for the broker to know.
pub async fn sold_by_hand(room: &Room, units: i64) {
    room.by_hand("F1", Side::Sell, units);
    room.tell().await;
    room.desk.pass(10).await;
}

/// The lead buys 75, which are copied, and the user buys 75 of their own.
pub async fn both_buy(room: &Room) {
    let bought = room.desk.lead("5", Side::Buy, 75).await;
    room.run(&bought).await;
    room.by_hand("F1", Side::Buy, 75);
    room.tell().await;
    assert_eq!(room.position("F1"), 150);
    assert_eq!(room.desk.held("F1").await, 75);
}

pub async fn heard(room: &Room) {
    room.tell().await;
    room.follow_for(3).await;
}

/// The old order fills, and the lead sells what it has bought.
async fn the_units_of_the_user_stay(room: &Room) {
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
    room.fake().fill(&old_order(room).order_tag, 75);
    they_stay_once_it_has_filled(room).await;
}

async fn they_stay_once_it_has_filled(room: &Room) {
    heard(room).await;
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitedTooMuch]);
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
    assert!(!text.contains(SELLS_AS_MANY_AGAIN), "{text}");
    assert_eq!(room.desk.held("F1").await, 0);

    room.desk.pass(10).await;
    room.sell("6", 75).await;

    assert_eq!((room.sold("F1"), room.position("F1")), (75, 75));
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitedTooMuch]);
}

/// F1 holds 75. The order of their exit rests at the broker, and nobody has
/// seen it: the exit was settled as never placed. The next one was refused once,
/// and meanwhile the user has sold the 75. Then both buy again.
async fn resting_unseen(name: &str) -> (Room, Copy) {
    partly_filled_unseen(name, 0).await
}

/// The same with an order that has filled `filled` more units unseen.
pub async fn partly_filled_unseen(name: &str, filled: i64) -> (Room, Copy) {
    let units = 75 + filled;
    let room = Room::holding(name, &["F1"], units).await;
    room.desk.pass(10).await;
    room.fake().script(Behaviour::RestUnseen);
    let lost = room.sell("2", units).await.remove(0);
    room.fake().leave_out_orders();
    room.fake().fill(&old_order(&room).order_tag, filled);
    assert_eq!(end(&lost), (CopyState::Unknown, units, 0));
    let code = "rate_limited";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    let held = room.hold_after_next_exit();
    room.desk.pass(FORGOTTEN).await;
    let settled = room.follow_until_known(&lost.id).await;
    assert_eq!(end(&settled), (CopyState::Rejected, units, 0));
    held.reached().await;
    sold_by_hand(&room, 75).await;
    held.let_go();
    room.follow_to_the_end().await;
    let next = room.desk.copy(&format!("{}:next", lost.id)).await;
    assert_eq!(next.reason, Some(SkipReason::AlreadyFlat));
    assert_eq!(room.desk.held("F1").await, 0);
    refuse_cancels(&room);
    both_buy(&room).await;
    (room, lost)
}

#[tokio::test]
async fn an_order_that_was_seen_open_does_not_explain_an_empty_account() {
    let (room, _) = resting_unseen("rests_unseen").await;
    room.fake().show_orders();
    heard(&room).await;
    the_units_of_the_user_stay(&room).await;
}

#[tokio::test]
async fn an_order_that_was_seen_open_is_remembered_after_a_restart() {
    let (mut room, _) = resting_unseen("rests_restart").await;
    room.fake().show_orders();
    heard(&room).await;
    room.restart();
    the_units_of_the_user_stay(&room).await;
}

/// After the restart only the saved exit tells that there is an open order, and
/// with the feed down only the order book tells that it has filled.
#[tokio::test]
async fn an_open_order_is_looked_at_while_the_feed_is_down() {
    let (mut room, lost) = resting_unseen("rests_no_feed").await;
    room.fake().show_orders();
    heard(&room).await;
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
    room.lose_feed();
    room.fake().fill(&old_order(&room).order_tag, 75);

    room.restart();
    room.desk.pass(60).await;
    room.desk.renew_lease().await;
    for _ in 0..3 {
        follow_exits(&room.desk.ctx, &lost.follower, false).await;
    }

    assert_eq!(room.desk.held("F1").await, 0);
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitedTooMuch]);
}

/// F1 holds 150. The order for 75 of them rests, and the broker does not cancel
/// it.
pub async fn resting(name: &str) -> (Room, Copy) {
    let room = Room::holding(name, &["F1"], 150).await;
    room.desk.pass(10).await;
    refuse_cancels(&room);
    room.fake().script(Behaviour::RestUnfilled);
    let lost = room.sell("2", 75).await.remove(0);
    assert_eq!(end(&lost), (CopyState::Unknown, 75, 0));
    (room, lost)
}

/// The next exit finds the account empty.
pub async fn found_empty(room: &Room) {
    found_empty_by(room, "3").await;
}

async fn found_empty_by(room: &Room, number: &str) {
    let exit = room.sell(number, 75).await.remove(0);
    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    assert_eq!(room.desk.held("F1").await, 0);
}

#[tokio::test]
async fn an_order_that_is_known_to_be_open_is_told_until_it_is_over() {
    let (room, _) = resting("rests_known").await;
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
    sold_by_hand(&room, 150).await;
    found_empty(&room).await;
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
    let cancels = room.desk.cancels();
    both_buy(&room).await;
    room.desk.pass(60).await;
    heard(&room).await;
    assert!(room.desk.cancels() > cancels, "it goes on trying");
    the_units_of_the_user_stay(&room).await;
}

/// The broker has not given the order an ID yet, so nobody can cancel it.
#[tokio::test]
async fn an_order_without_an_id_can_still_fill() {
    let state = OrderState::Submitted;
    let room = Room::holding("rests_no_id", &["F1"], 150).await;
    room.desk.pass(10).await;
    room.fake().script(Behaviour::UnknownSlice { state });
    let lost = room.sell("2", 75).await.remove(0);
    assert_eq!(end(&lost), (CopyState::Unknown, 75, 0));
    sold_by_hand(&room, 150).await;
    found_empty(&room).await;
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
    both_buy(&room).await;
    heard(&room).await;
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);

    let old = old_order(&room).order_tag;
    room.fake().settle(&old, Settlement::Filled);

    they_stay_once_it_has_filled(&room).await;
}

/// As with an entry, 30 seconds are between two cancels after the first few.
#[tokio::test]
async fn an_order_that_is_not_cancelled_is_asked_for_less_often_later() {
    let (room, _) = resting("rests_slower").await;
    sold_by_hand(&room, 150).await;
    found_empty(&room).await;
    let cancels = room.desk.cancels();

    for _ in 0..200 {
        room.desk.pass(3).await;
        room.follow().await;
    }

    let cancels = room.desk.cancels() - cancels;
    assert!((15..=21).contains(&cancels), "{cancels} in ten minutes");
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
}

/// What it had filled when it was seen first is why the account was empty.
#[tokio::test]
async fn only_what_an_open_order_fills_later_is_new() {
    let (room, lost) = partly_filled_unseen("rests_partly", 75).await;
    room.fake().show_orders();
    heard(&room).await;
    let seen = room.desk.copy(&lost.id).await;
    assert_eq!(seen.filled_units, 75);
    assert_eq!(room.desk.held("F1").await, 75);
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains("75 units of I1 in account F1 may"), "{text}");
    let text = room.text_of(AlertKind::UnknownResult).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");

    room.fake().fill(&old_order(&room).order_tag, 75);
    heard(&room).await;

    assert_eq!(room.desk.held("F1").await, 0);
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains("after all: 150 units of I1"), "{text}");
    // Of the first 75 nobody knows when they filled, and that stays so.
    let maybe = " 75 units of I1 in account F1 may have been sold by it";
    assert!(text.contains(maybe), "{text}");
    room.desk.pass(10).await;
    room.sell("6", 75).await;
    assert_eq!((room.sold("F1"), room.position("F1")), (150, 75));
}

/// The broker makes two orders out of it, and the second fills.
#[tokio::test]
async fn the_parts_of_an_open_order_are_the_same_order() {
    let (room, _) = resting_unseen("rests_split").await;
    room.fake().show_orders();
    heard(&room).await;
    let second = room.fake().split(&old_order(&room).order_tag, 25);

    room.fake().fill(&second, 50);
    heard(&room).await;

    assert_eq!(room.desk.held("F1").await, 25);
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains("50 units of I1 in account F1"), "{text}");
    let text = room.text_of(AlertKind::UnknownResult).await;
    assert!(text.contains("25 units of I1 in account F1"), "{text}");
}

/// The user has made the order larger in the app of the broker.
#[tokio::test]
async fn an_open_order_can_become_larger() {
    let (room, lost) = resting_unseen("rests_larger").await;
    room.fake().show_orders();
    heard(&room).await;
    let old = old_order(&room).order_tag;
    let mut rows = room.desk.rows("F1").await.into_iter();
    let row = rows.find(|row| row.order_tag == old).unwrap();
    let larger = OrderData {
        quantity: 150,
        filled_qty: 1,
        ..row
    };
    room.silence_feed();
    room.desk.update("F1", larger).await;

    assert_eq!(room.desk.copy(&lost.id).await.filled_units, 1);
    let text = room.text_of(AlertKind::UnknownResult).await;
    assert!(text.contains("149 units of I1 in account F1"), "{text}");
}

#[tokio::test]
async fn an_order_that_is_cancelled_at_last_ends_the_alert() {
    let (room, _) = resting_unseen("rests_cancelled").await;
    room.fake().clear_script();
    room.fake().show_orders();
    heard(&room).await;
    room.desk.pass(10).await;
    heard(&room).await;

    assert!(room.desk.cancels() > 0);
    assert!(room.alerts().await.is_empty());
    room.sell("6", 75).await;
    assert_eq!((room.sold("F1"), room.position("F1")), (75, 75));
}

/// Cirrus lists the order without the app that placed it, from the moment on
/// when the account is found empty.
#[tokio::test]
async fn an_order_that_is_known_is_still_known_without_its_app() {
    let (room, _) = resting("rests_no_app").await;
    sold_by_hand(&room, 150).await;
    let old = old_order(&room).order_tag;
    room.fake().forget_app(&old);
    found_empty(&room).await;
    both_buy(&room).await;
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);

    room.fake().fill(&old, 75);
    heard(&room).await;

    room.text_of(AlertKind::ExitedTooMuch).await;
    room.desk.pass(10).await;
    room.sell("6", 75).await;
    assert_eq!(room.position("F1"), 75);
}

/// Until then nobody can say which orders are open. After five minutes of trying,
/// what Cirrus has said about the position counts.
#[tokio::test]
async fn units_are_written_off_after_the_orders_were_read_or_five_minutes() {
    for (name, times, is_long) in [("few", 3, false), ("many", 9999, true)] {
        let room = Room::holding(&format!("rests_unread_{name}"), &["F1"], 75).await;
        sold_by_hand(&room, 75).await;
        let code = "service_unavailable";
        room.fake().script(Behaviour::RefuseReads { code, times });
        let began = room.desk.ctx.clock.now();

        let exit = room.sell("2", 75).await.remove(0);

        assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat), "{name}");
        let took = room.desk.ctx.clock.now() - began;
        assert_eq!(took >= TimeDelta::minutes(5), is_long, "{name}: {took}");
        assert_eq!(room.desk.held("F1").await, 0, "{name}");
        only_closed_elsewhere(&room).await;
    }
}

/// It is not taken for one that was never placed later on.
#[tokio::test]
async fn an_exit_that_found_nothing_sells_nothing_later() {
    let room = Room::holding("rests_flat_unread", &["F1"], 75).await;
    sold_by_hand(&room, 75).await;
    let (code, times) = ("service_unavailable", 9999);
    room.fake().script(Behaviour::RefuseReads { code, times });
    let exit = room.sell("2", 75).await.remove(0);
    room.fake().clear_script();
    room.by_hand("F1", Side::Buy, 75);
    room.tell().await;

    room.desk.pass(FORGOTTEN).await;
    room.follow_until_known(&exit.id).await;
    room.follow_to_the_end().await;
    room.follow_for(3).await;

    assert_eq!((room.sold("F1"), room.position("F1")), (0, 75));
    only_closed_elsewhere(&room).await;
}

/// The order of the user explains it, also when the positions cannot be read to look for
/// the units under another product.
async fn only_closed_elsewhere(room: &Room) {
    let gone = room.gone().await.into_iter().map(|(kind, _)| kind);
    assert_eq!(gone.collect::<Vec<_>>(), [AlertKind::ClosedElsewhere]);
    assert!(room.alerts().await.is_empty());
}

/// The setup was turned on again in between, so the exit with the open order is
/// of an earlier book, and so is the one that finds the account empty.
#[tokio::test]
async fn an_open_order_of_an_earlier_book_is_told_as_well() {
    let (room, _) = resting("rests_earlier").await;
    sold_by_hand(&room, 150).await;
    let copies = room.desk.lead("3", Side::Sell, 75).await;
    let gate = Gate::new();
    // Only an exit takes this, and not a cancel before it.
    room.fake().clear_script();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let running = run_copies(&room.desk.ctx, &copies);
    gate.reached().await;
    refuse_cancels(&room);
    begun_again(
        &room,
        &[(Side::Buy, 150), (Side::Sell, 75), (Side::Sell, 75)],
    )
    .await;
    gate.open();
    let exit = in_time(running).await.remove(0);
    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    assert!(room.alert_kinds().await.contains(&AlertKind::UnknownResult));

    room.by_hand("F1", Side::Buy, 75);
    room.fake().fill(&old_order(&room).order_tag, 75);
    heard(&room).await;

    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
    // The book of now does not know of it.
    assert!(text.contains(SELLS_AS_MANY_AGAIN), "{text}");
    assert!(text.contains("Compare"), "{text}");
    assert!(!room.alert_kinds().await.contains(&AlertKind::UnknownResult));
}

/// Two exits have no answer, and both orders rest. Nobody can say which is
/// whose, and once the account is empty that makes no difference.
#[tokio::test]
async fn open_orders_that_fit_several_lost_exits_are_told_too() {
    let room = Room::holding("rests_two", &["F1"], 225).await;
    room.desk.pass(10).await;
    for number in ["2", "3"] {
        room.fake().script(Behaviour::RestUnseen);
        let lost = room.sell(number, 75).await.remove(0);
        assert_eq!(end(&lost), (CopyState::Unknown, 75, 0));
    }
    room.fake().clear_script();
    refuse_cancels(&room);
    sold_by_hand(&room, 225).await;
    room.fake().show_orders();
    heard(&room).await;
    let exit = room.sell("4", 75).await.remove(0);
    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    both_buy(&room).await;
    heard(&room).await;
    let text = room.text_of(AlertKind::UnknownResult).await;
    assert_eq!(text.matches("75 units of I1 in account F1").count(), 2);

    room.fake().fill(&old_order(&room).order_tag, 75);
    heard(&room).await;

    room.text_of(AlertKind::ExitedTooMuch).await;
    assert_eq!(room.desk.held("F1").await, 0);
}

/// The data of the first exit cannot be used. The order of the second is still
/// cancelled.
#[tokio::test]
async fn an_exit_that_cannot_be_counted_holds_up_no_other() {
    let room = Room::holding("rests_broken", &["F1"], 225).await;
    room.desk.pass(10).await;
    refuse_cancels(&room);
    let mut lost = Vec::new();
    for number in ["2", "3"] {
        room.fake().script(Behaviour::RestUnfilled);
        lost.push(room.sell(number, 75).await.remove(0));
        room.desk.pass(10).await;
    }
    sold_by_hand(&room, 225).await;
    found_empty_by(&room, "4").await;
    let orders = lost.iter().map(|copy| copy.tries[0].order_tags[0].clone());
    let orders: Vec<String> = orders.collect();
    let copies = room.desk.world.db.raw.collection::<Document>("copies");
    let first = doc! { "copy.id": &lost[0].id };
    let gone = doc! { "$set": { "copy.setup_id": "gone" } };
    copies.update_one(first, gone).await.unwrap();
    room.fake().fill(&orders[0], 25);
    room.tell().await;
    room.desk.pass(60).await;
    let rows = room.sells("F1").into_iter();
    let second = rows.filter(|row| row.order_tag == orders[1]);
    let second = second.map(|row| row.order_id.unwrap()).next().unwrap();
    let path = format!("/v1/orders/{second}");
    let asked = || room.desk.requests_to("DELETE", &path).len();
    let before = asked();

    room.follow_for(3).await;

    assert!(asked() > before, "nobody cancels the second order");
}

/// Nobody has seen the order while it was open. The rest of it fills after the
/// lead and the user have bought again.
#[tokio::test]
async fn an_order_that_filled_unseen_is_told_for_no_more_than_is_held() {
    let (room, lost) = partly_filled_unseen("rests_unseen_filled", 75).await;
    room.fake().fill(&old_order(&room).order_tag, 75);
    room.fake().show_orders();
    heard(&room).await;

    assert_eq!(room.desk.copy(&lost.id).await.filled_units, 150);
    assert_eq!(room.desk.held("F1").await, 75);
    told_as_unclear(&room, 75).await;
}

/// The units that it was for are gone, so it holds back no exit of others.
#[tokio::test]
async fn an_open_order_of_units_that_are_gone_holds_back_no_exit() {
    let (room, _) = resting("rests_holds_nothing").await;
    sold_by_hand(&room, 150).await;
    found_empty(&room).await;
    both_buy(&room).await;

    let exit = room.sell("6", 75).await.remove(0);

    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
}
