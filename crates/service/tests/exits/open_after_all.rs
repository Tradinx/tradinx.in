//! Orders of exits that were settled as never placed, and that are seen open at
//! the broker after all. By then their units may have been exited again.

use std::time::Duration;

use chrono::TimeDelta;
use mongodb::bson::doc;
use tradinx::alerts::AlertKind;
use tradinx::run::exits::{follow_exits, run_copies};
use tradinx_core::{Copy, CopyState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeInstrument};

use crate::by_hand::only_the_sale_is_told;
use crate::desk::*;
use crate::endings::{begun_again, turned_on_again};
use crate::lost::{never_placed, FORGOTTEN};
use crate::room::*;
use crate::still_open::*;

pub const REFUSED: Behaviour = Behaviour::RefuseTimes {
    code: "invalid_request",
    times: 1,
};

/// F1 holds `units` copied ones and 75 of the user's own. The order for 75 of
/// them rests at the broker, and nobody has seen it: its exit was settled as
/// never placed. `next` is what Cirrus says to the exit after it.
pub async fn settled(name: &str, units: i64, next: Option<Behaviour>) -> (Room, Copy) {
    settled_for(name, (units, 75), next).await
}

/// The same with an order for `sold` units.
async fn settled_for(
    name: &str,
    (units, sold): (i64, i64),
    next: Option<Behaviour>,
) -> (Room, Copy) {
    let room = Room::holding(&format!("open_{name}"), &["F1"], units).await;
    room.by_hand("F1", Side::Buy, 75);
    room.tell().await;
    room.desk.pass(10).await;
    let lost = lose(&room, "2", sold).await;
    room.desk.pass(FORGOTTEN).await;
    next.into_iter().for_each(|next| room.fake().script(next));
    let settled = room.follow_until_known(&lost.id).await;
    assert_eq!(end(&settled), (CopyState::Rejected, sold, 0));
    room.follow_to_the_end().await;
    (room, settled)
}

pub async fn lose(room: &Room, number: &str, units: i64) -> Copy {
    room.fake().script(Behaviour::RestUnseen);
    let lost = room.sell(number, units).await.remove(0);
    room.fake().leave_out_orders();
    assert_eq!(end(&lost), (CopyState::Unknown, units, 0));
    lost
}

pub async fn shows_up(room: &Room) {
    room.fake().show_orders();
    heard(room).await;
}

/// Time passes, and the orders and exits are looked at.
pub async fn goes_on(room: &Room, seconds: u64) {
    room.desk.pass(seconds).await;
    heard(room).await;
    room.follow_to_the_end().await;
}

async fn is_told_as_open(room: &Room, units: i64) {
    let text = room.text_of(AlertKind::UnknownResult).await;
    let units = format!(" {units} units of I1 in account F1");
    assert!(text.contains(&units), "{text}");
    assert!(text.contains("still open at the broker"), "{text}");
}

fn state_of_the_old_order(room: &Room) -> (i64, bool) {
    let old = old_order(room);
    (old.filled, old.state.is_final())
}

/// The shortest way there, in one book.
#[tokio::test]
async fn an_open_order_of_a_settled_exit_is_told_and_cancelled() {
    let (room, _) = settled("told", 150, None).await;
    assert_eq!((room.sold("F1"), room.desk.held("F1").await), (75, 75));

    let requests = room.exits().len();
    refuse_cancels(&room);
    room.fake().show_orders();
    room.tell().await;
    room.follow().await;

    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
    is_told_as_open(&room, 75).await;
    assert!(room.desk.cancels() > 0, "at once");
    room.fake().clear_script();
    goes_on(&room, 10).await;
    assert_eq!(state_of_the_old_order(&room), (0, true));
    assert!(room.alerts().await.is_empty());
    assert_eq!((room.sold("F1"), room.desk.held("F1").await), (75, 75));
    assert_eq!(room.exits().len(), requests, "nothing is due");
}

/// The setup is turned on again, and the account is found empty before the order
/// is seen.
#[tokio::test]
async fn an_open_order_of_a_settled_exit_of_an_earlier_book_is_told_and_cancelled() {
    for (name, is_next_refused) in [("earlier", false), ("earlier_due", true)] {
        let next = is_next_refused.then_some(REFUSED);
        let (room, _) = settled(name, 75, next).await;
        begun_again(&room, &[(Side::Buy, 75), (Side::Sell, 75)]).await;
        sold_by_hand(&room, room.position("F1")).await;
        both_buy(&room).await;
        let alerts = room.alert_kinds().await;
        refuse_cancels(&room);

        shows_up(&room).await;

        let new = [&alerts[..], &[AlertKind::UnknownResult]].concat();
        assert_eq!(room.alert_kinds().await, new, "{name}");
        is_told_as_open(&room, 75).await;
        assert!(room.desk.cancels() > 0, "{name}");
        // It is for units of an earlier book, so nothing of now waits for it.
        room.sell("6", 75).await;
        assert_eq!(room.desk.held("F1").await, 0, "{name}");
        room.fake().clear_script();
        goes_on(&room, 40).await;
        assert_eq!(state_of_the_old_order(&room), (0, true), "{name}");
        assert_eq!(room.alert_kinds().await, alerts, "{name}");
    }
}

/// The units are still due, and the order can close them. So nothing else does,
/// also when the lead sells more, until the order is over.
#[tokio::test]
async fn no_other_exit_is_sent_for_the_units_of_an_open_order() {
    let (room, _) = settled("due", 150, Some(REFUSED)).await;
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitNeeded]);
    let requests = room.exits().len();
    refuse_cancels(&room);
    shows_up(&room).await;

    let exit = room.sell("3", 75).await.remove(0);

    // Half of what is due now is not what the order is for.
    assert_eq!(asked_units(&room.exits()[requests..]), [75]);
    assert_eq!(end(&exit), (CopyState::PartlyCopied, 150, 75));
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.starts_with("75 units of I1 in account F1"), "{text}");
    assert!(text.contains("Cancel it in your broker's app"), "{text}");

    room.fake().clear_script();
    goes_on(&room, 40).await;
    assert_eq!(state_of_the_old_order(&room), (0, true));
    assert_eq!((room.sold("F1"), room.position("F1")), (150, 75));
    assert_eq!(room.desk.held("F1").await, 0);
    assert!(room.alerts().await.is_empty());
}

/// The cancel fails because the order has just filled, so nothing is due. The user
/// was asked to exit the units, so the sale is told.
#[tokio::test]
async fn an_open_order_that_fills_before_its_cancel_is_the_exit() {
    let (room, lost) = settled("filled_first", 75, Some(REFUSED)).await;
    let requests = room.exits().len();
    refuse_cancels(&room);
    shows_up(&room).await;
    room.fake().fill(&old_order(&room).order_tag, 75);

    goes_on(&room, 10).await;

    let found = room.desk.copy(&lost.id).await;
    assert_eq!(end(&found), (CopyState::Copied, 75, 75));
    assert_eq!(room.exits().len(), requests);
    assert_eq!((room.sold("F1"), room.position("F1")), (75, 75));
    only_the_sale_is_told(&room, 75).await;
}

/// Some of it fills before it is cancelled. The rest is due, and only that. What
/// has filled is told, because the user was asked to exit it.
#[tokio::test]
async fn what_an_open_order_has_not_filled_is_exited_once_it_is_cancelled() {
    let (room, lost) = settled_for("partly", (150, 150), Some(REFUSED)).await;
    let requests = room.exits().len();
    refuse_cancels(&room);
    shows_up(&room).await;
    room.fake().fill(&old_order(&room).order_tag, 75);
    heard(&room).await;
    is_told_as_open(&room, 75).await;
    assert_eq!(room.exits().len(), requests);

    room.fake().clear_script();
    goes_on(&room, 40).await;

    assert_eq!(state_of_the_old_order(&room), (75, true));
    let found = room.desk.copy(&lost.id).await;
    assert_eq!(end(&found), (CopyState::PartlyCopied, 150, 75));
    assert_eq!(asked_units(&room.exits()[requests..]), [75]);
    assert_eq!((room.sold("F1"), room.position("F1")), (150, 75));
    assert_eq!(room.desk.held("F1").await, 0);
    only_the_sale_is_told(&room, 75).await;
}

/// The next exit has sold the units. What the order fills before it is cancelled
/// was too much.
#[tokio::test]
async fn what_an_open_order_fills_of_units_that_were_exited_is_told() {
    let (room, _) = settled("partly_twice", 150, None).await;
    refuse_cancels(&room);
    shows_up(&room).await;
    room.fake().fill(&old_order(&room).order_tag, 25);
    heard(&room).await;
    is_told_as_open(&room, 50).await;
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains(" 25 units of I1 in account F1"), "{text}");

    room.fake().clear_script();
    goes_on(&room, 40).await;

    assert_eq!(room.alert_kinds().await, [AlertKind::ExitedTooMuch]);
    assert_eq!((room.sold("F1"), room.desk.held("F1").await), (100, 50));
}

/// The orders of two settled exits rest in one account. The lead closes
/// everything, and each unit is sold once.
#[tokio::test]
async fn two_open_orders_of_settled_exits_hold_back_their_units() {
    let room = Room::holding("open_two", &["F1"], 225).await;
    room.by_hand("F1", Side::Buy, 75);
    room.tell().await;
    room.desk.pass(10).await;
    let lost = [lose(&room, "2", 75).await, lose(&room, "3", 75).await];
    room.desk.pass(FORGOTTEN).await;
    room.fake().script(REFUSED);
    room.fake().script(REFUSED);
    for lost in &lost {
        room.follow_until_known(&lost.id).await;
    }
    room.follow_to_the_end().await;
    let requests = room.exits().len();
    refuse_cancels(&room);
    shows_up(&room).await;
    let text = room.text_of(AlertKind::UnknownResult).await;
    assert_eq!(text.matches("75 units of I1 in account F1").count(), 2);

    room.sell("4", 75).await;
    assert_eq!(asked_units(&room.exits()[requests..]), [75]);

    room.fake().clear_script();
    goes_on(&room, 40).await;
    assert_eq!((room.sold("F1"), room.position("F1")), (225, 75));
    assert_eq!(room.desk.held("F1").await, 0);
    assert!(room.alerts().await.is_empty());
}

/// The next exit waits for its second try, or has no answer, when the order is
/// seen open. Neither is sent while the order can fill.
#[tokio::test]
async fn an_exit_that_is_on_its_way_waits_for_the_open_order() {
    let code = "rate_limited";
    let refused = Behaviour::RefuseTimes { code, times: 1 };
    for (name, answer) in [("refused", refused), ("unanswered", never_placed())] {
        let room = Room::holding(&format!("open_way_{name}"), &["F1"], 75).await;
        room.by_hand("F1", Side::Buy, 75);
        room.tell().await;
        room.desk.pass(10).await;
        let lost = lose(&room, "2", 75).await;
        room.fake().script(answer);
        let held = room.hold_after_next_exit();
        room.desk.pass(FORGOTTEN).await;
        room.follow_until_known(&lost.id).await;
        held.reached().await;
        let requests = room.exits().len();
        room.fake().clear_script();
        refuse_cancels(&room);
        room.fake().show_orders();
        room.tell().await;

        held.let_go();
        room.ends_by_itself(&format!("{}:next", lost.id)).await;

        assert_eq!(room.exits().len(), requests, "{name}");
        assert_eq!(room.sold("F1"), 0, "{name}");
        room.fake().clear_script();
        goes_on(&room, 40).await;
        if name == "unanswered" {
            room.desk.pass(FORGOTTEN).await;
            let next = format!("{}:next", lost.id);
            room.follow_until_known(&next).await;
            room.follow_to_the_end().await;
        }
        assert_eq!((room.sold("F1"), room.position("F1")), (75, 75), "{name}");
        assert!(room.alerts().await.is_empty(), "{name}");
    }
}

/// Nobody hears how the order ended. After midnight in India it can't fill any
/// more, so the units that wait for it are exited on the next day.
#[tokio::test]
async fn units_do_not_wait_for_an_open_order_of_yesterday() {
    let (mut room, _) = settled("midnight", 150, Some(REFUSED)).await;
    refuse_cancels(&room);
    shows_up(&room).await;
    room.desk.pass(13 * 3600).await;
    room.follow().await;
    is_told_as_open(&room, 75).await;
    let cancels = room.desk.cancels();

    room.desk.pass(3600).await;
    room.follow().await;

    let kinds = room.alert_kinds().await;
    assert!(!kinds.contains(&AlertKind::UnknownResult), "{kinds:?}");
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    let maybe = " 75 units of I1 in account F1 may have been sold by it";
    assert!(text.contains(maybe), "{text}");
    assert!(!text.contains("bought later"), "{text}");
    assert_eq!(room.desk.cancels(), cancels);
    // It is a Saturday, half an hour after midnight.
    room.desk.jump(57 * 3600).await;
    room.restart();
    room.tell().await;
    let exit = room.sell("3", 75).await.remove(0);
    assert_eq!(end(&exit), (CopyState::Copied, 150, 150), "{exit:?}");
}

/// After a restart only the saved exit tells of the order, which is in no list
/// any more.
#[tokio::test]
async fn an_open_order_that_is_not_listed_any_more_still_holds_back_its_units() {
    let (mut room, _) = settled("not_listed", 150, Some(REFUSED)).await;
    let requests = room.exits().len();
    refuse_cancels(&room);
    shows_up(&room).await;
    room.fake().leave_out_order(&old_order(&room).order_tag);
    room.restart();
    room.tell().await;

    let exit = room.sell("4", 75).await;

    assert_eq!(asked_units(&room.exits()[requests..]), [75], "{exit:?}");
    assert_eq!(room.desk.held("F1").await, 75);
}

/// Nobody brings the orders, and nothing else is on its way in the account.
#[tokio::test]
async fn an_open_order_of_a_settled_exit_is_seen_while_the_feed_is_down() {
    let (room, lost) = settled("no_feed", 150, None).await;
    refuse_cancels(&room);
    room.lose_feed();
    room.fake().show_orders();
    room.desk.pass(60).await;

    for _ in 0..3 {
        follow_exits(&room.desk.ctx, &lost.follower, false).await;
    }

    is_told_as_open(&room, 75).await;
}

/// An exit has waited for the order for a minute and is about to end. The save of
/// that is slow, and the order ends meanwhile. Nothing else would begin the exit
/// anew.
#[tokio::test]
async fn an_order_that_ends_while_the_exit_gives_up_does_not_leave_it_behind() {
    let (one, _) = settled("gives_up", 150, Some(REFUSED)).await;
    refuse_cancels(&one);
    shows_up(&one).await;
    // The other one of these goes on resting.
    let two = with_two_orders("two_give_up", 225).await;
    for (room, left) in [(one, 0), (two, 75)] {
        let requests = room.exits().len();
        // Half of it is sold at once, and the rest waits.
        ends_while_the_exit_gives_up(&room).await;
        room.follow_to_the_end().await;

        assert_eq!(asked_units(&room.exits()[requests..]), [75, 75]);
        assert_eq!((room.sold("F1"), room.desk.held("F1").await), (150, left));
        assert_eq!(room.position("F1"), 75 + left);
    }
}

/// The lead sells 75. Once the exit has filled as many and waited for nearly a
/// minute, an old order ends.
async fn ends_while_the_exit_gives_up(room: &Room) {
    let old = old_order(room).order_tag;
    let copies = room.desk.lead("3", Side::Sell, 75).await;
    let running = tokio::spawn(run_copies(&room.desk.ctx, &copies));
    // Nothing is saved while it waits.
    let clock = &room.desk.ctx.clock;
    in_time(async {
        while room.desk.copy(&copies[0].id).await.filled_units < 75 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        let ends_at = clock.now() + TimeDelta::seconds(50);
        while clock.now() < ends_at {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    let db = &room.desk.world.db;
    let slow = doc! { "blockConnection": true, "blockTimeMS": 2000 };
    let turn = db.fail(doc! { "times": 1 }, "update", slow).await;
    db.until_failed(&turn).await;
    room.fake().reject(&old);
    room.tell().await;
    in_time(running).await.unwrap();
}

/// The broker made two orders of the old exit, and both rest. `units` copied ones
/// are held, and the exit after it was refused.
async fn with_two_orders(name: &str, units: i64) -> Room {
    let room = Room::holding(&format!("open_{name}"), &["F1"], units).await;
    room.by_hand("F1", Side::Buy, 75);
    room.tell().await;
    room.desk.pass(10).await;
    room.fake().add_instrument(FakeInstrument {
        freeze_qty: Some(75),
        ..FakeInstrument::new(INSTRUMENT, LOT, PRICE)
    });
    let lost = lose(&room, "2", 150).await;
    room.desk.pass(FORGOTTEN).await;
    room.fake().script(REFUSED);
    room.follow_until_known(&lost.id).await;
    room.follow_to_the_end().await;
    refuse_cancels(&room);
    shows_up(&room).await;
    is_told_as_open(&room, 150).await;
    room
}

/// One of them is over and the cancels of the other fail. Only the units that
/// this one can close go on waiting, also after a restart.
#[tokio::test]
async fn units_of_one_order_that_is_over_do_not_wait_for_the_other() {
    for is_restarted in [false, true] {
        let mut room = with_two_orders(&format!("one_over_{is_restarted}"), 150).await;
        let requests = room.exits().len();
        let old = old_order(&room).order_tag;
        if is_restarted {
            room.restart();
            room.tell().await;
        }

        room.fake().reject(&old);
        goes_on(&room, 10).await;

        assert_eq!(asked_units(&room.exits()[requests..]), [75]);
        assert_eq!((room.sold("F1"), room.desk.held("F1").await), (75, 75));
        is_told_as_open(&room, 75).await;
        let text = room.text_of(AlertKind::ExitNeeded).await;
        assert!(text.contains("Cancel it in your broker's app"), "{text}");

        room.fake().clear_script();
        goes_on(&room, 40).await;
        assert_eq!((room.sold("F1"), room.position("F1")), (150, 75));
        assert!(room.alerts().await.is_empty());
    }
}

/// What one of them fills is no reason for another exit.
#[tokio::test]
async fn an_order_of_two_that_fills_frees_nothing() {
    let room = with_two_orders("one_fills", 150).await;
    let requests = room.exits().len();
    room.fake().fill(&old_order(&room).order_tag, 75);
    goes_on(&room, 10).await;
    assert_eq!(room.exits().len(), requests);
    // One that had begun would have waited for the other order.
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.starts_with("The exit did not go through"), "{text}");
}

/// The setup was turned on again before the exit was settled. So its own alert
/// names the units, and they are what the order closes.
#[tokio::test]
async fn an_open_order_of_an_earlier_book_fills_the_units_of_its_exit() {
    let room = Room::holding("open_own_behind", &["F1"], 75).await;
    room.by_hand("F1", Side::Buy, 75);
    room.tell().await;
    room.desk.pass(10).await;
    let lost = lose(&room, "2", 75).await;
    turned_on_again(&room, 75).await;
    room.desk.pass(FORGOTTEN).await;
    room.follow_until_known(&lost.id).await;
    assert_eq!(room.alert_kinds().await, [AlertKind::LeftBehind]);
    refuse_cancels(&room);
    shows_up(&room).await;
    is_told_as_open(&room, 75).await;

    room.fake().fill(&old_order(&room).order_tag, 75);
    heard(&room).await;

    only_the_sale_is_told(&room, 75).await;
}
