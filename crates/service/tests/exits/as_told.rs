//! The user does what an alert says, while the service goes on. Units of their
//! own must still be there afterwards.

use tradinx::alerts::AlertKind;
use tradinx_core::{Setup, SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::by_hand::{fills, is_marked_as_done, names, only_the_sale_is_told};
use crate::endings::begun_again;
use crate::lost::FORGOTTEN;
use crate::open_after_all::{goes_on, lose, settled, shows_up, REFUSED};
use crate::room::*;
use crate::still_open::{old_order, refuse_cancels, sold_by_hand};

const HELD_BACK: &str = "75 units of I1 in account F1 are still to be exited, and an order of an \
                         earlier exit that is still open at the broker can close them. Cancel it \
                         in your broker's app. The units are then exited by themselves, so do not \
                         exit them as well.";

const OFF_FIRST: &str = "But make sure first that the setup is turned off: this service does not \
                         see what you exit, and would otherwise exit as many again later, also \
                         units of your own.";

/// F1 holds 75 of the user's own. The exit of 75 copied ones has waited for the
/// open order of an earlier exit until it gave up.
async fn held_back(name: &str) -> Room {
    let (room, _) = settled(name, 150, Some(REFUSED)).await;
    refuse_cancels(&room);
    shows_up(&room).await;
    room.sell("3", 75).await;
    assert_eq!(room.text_of(AlertKind::ExitNeeded).await, HELD_BACK);
    room
}

/// The service exits the units as soon as the order is over. If the user did it
/// too, their own would be gone.
#[tokio::test]
async fn units_are_exited_once_when_the_user_cancels_the_order_that_holds_them_back() {
    let room = held_back("as_told_cancels").await;

    room.fake().reject(&old_order(&room).order_tag);
    goes_on(&room, 10).await;

    assert_eq!((room.sold("F1"), room.position("F1")), (150, 75));
    assert!(room.alerts().await.is_empty());
}

/// Once the account copies no more, nothing exits them.
#[tokio::test]
async fn units_that_were_held_back_are_not_said_to_be_exited_after_a_stop() {
    let room = held_back("as_told_stops").await;

    room.desk.change_setup(crate::owed::stop).await;
    room.desk.lead("4", Side::Buy, 75).await;

    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains("nothing exits them now"), "{text}");
    assert!(!text.contains("exited by themselves"), "{text}");
}

/// The next exit waits for its second try when the order is seen open. So the
/// user was only told not to exit the units, and the order is just the exit.
#[tokio::test]
async fn an_order_that_held_units_back_and_fills_is_the_exit() {
    let room = Room::holding("as_told_fills", &["F1"], 75).await;
    room.by_hand("F1", Side::Buy, 75);
    room.tell().await;
    room.desk.pass(10).await;
    let lost = lose(&room, "2", 75).await;
    let code = "rate_limited";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    let held = room.hold_after_next_exit();
    room.desk.pass(FORGOTTEN).await;
    room.follow_until_known(&lost.id).await;
    held.reached().await;
    refuse_cancels(&room);
    room.fake().show_orders();
    room.tell().await;
    held.let_go();
    room.ends_by_itself(&format!("{}:next", lost.id)).await;
    assert_eq!(room.text_of(AlertKind::ExitNeeded).await, HELD_BACK);

    fills(&room, 75).await;

    assert_eq!((room.sold("F1"), room.position("F1")), (75, 75));
    assert!(room.alerts().await.is_empty());
}

/// Before that, another alert had asked the user to exit them.
#[tokio::test]
async fn an_order_that_held_back_units_the_user_was_asked_to_exit_is_told() {
    let room = held_back("as_told_both").await;
    fills(&room, 75).await;
    only_the_sale_is_told(&room, 75).await;
}

/// The user does not wait for the next exit. The service does not see what they
/// sell, so with the setup on it sells as many again: units of their own.
#[tokio::test]
async fn units_exited_by_hand_are_exited_once_with_the_setup_off() {
    for (is_off, left) in [(true, 150), (false, 0)] {
        let room = Room::holding(&format!("as_told_off_{is_off}"), &["F1"], 150).await;
        room.by_hand("F1", Side::Buy, 75);
        room.tell().await;
        room.fake().script(REFUSED);
        room.sell("2", 75).await;
        let text = names(&room, AlertKind::ExitNeeded, 75).await;
        assert!(text.contains(OFF_FIRST), "{text}");

        if is_off {
            let off = |setup: &mut Setup| setup.state = SetupState::Off;
            room.desk.change_setup(off).await;
        }
        sold_by_hand(&room, 75).await;
        if is_off {
            begun_again(&room, &[(Side::Buy, 150), (Side::Sell, 75)]).await;
            names(&room, AlertKind::LeftBehind, 150).await;
        }
        room.sell("3", 75).await;

        assert_eq!(room.position("F1"), left, "{is_off}");
    }
}

/// F1 has 75 copied units and 75 of the user's own. The next exit was refused, so
/// the user sells 75 in the app of the broker.
async fn exited_by_hand(name: &str) -> Room {
    let (room, _) = settled(name, 75, Some(REFUSED)).await;
    names(&room, AlertKind::ExitNeeded, 75).await;
    sold_by_hand(&room, 75).await;
    room
}

#[tokio::test]
async fn an_order_that_sells_what_was_exited_by_hand_is_told_in_the_same_book() {
    let mut room = exited_by_hand("as_told_own").await;

    fills(&room, 75).await;

    assert_eq!((room.position("F1"), room.desk.held("F1").await), (0, 0));
    only_the_sale_is_told(&room, 75).await;
    let text = names(&room, AlertKind::LeftBehindClosed, 75).await;
    assert!(text.contains("has sold 75 units"), "{text}");
    assert!(text.contains("units of your own"), "{text}");
    assert!(!text.contains("turned on again"), "{text}");
    // Neither trades nor a restart, a new book or a new day ends it.
    let bought = room.desk.lead("3", Side::Buy, 75).await;
    room.run(&bought).await;
    room.sell("4", 75).await;
    room.restart();
    room.tell().await;
    let once = [(Side::Buy, 75), (Side::Sell, 75)];
    begun_again(&room, &[once, once].concat()).await;
    room.desk.pass(24 * 3600).await;
    room.follow_for(3).await;
    only_the_sale_is_told(&room, 75).await;
    is_marked_as_done(&room, AlertKind::LeftBehindClosed).await;
    room.follow_for(3).await;
    assert!(room.alerts().await.is_empty());
}

#[tokio::test]
async fn an_order_that_sells_them_in_parts_is_told_with_all_of_them() {
    let room = exited_by_hand("as_told_parts").await;
    refuse_cancels(&room);
    for (units, left) in [(25, 50), (50, 0)] {
        fills(&room, units).await;
        assert_eq!(room.desk.held("F1").await, left);
        names(&room, AlertKind::LeftBehindClosed, 75 - left).await;
    }
}

/// The alert is gone by then, but the user has read it.
#[tokio::test]
async fn an_order_that_sells_them_is_told_when_no_alert_names_them_any_more() {
    let room = exited_by_hand("as_told_done").await;
    is_marked_as_done(&room, AlertKind::ExitNeeded).await;
    fills(&room, 75).await;
    only_the_sale_is_told(&room, 75).await;

    // The next exit is on its way, and waits for the order.
    let room = exited_by_hand("as_told_waits").await;
    let bought = room.desk.lead("3", Side::Buy, 75).await;
    room.run(&bought).await;
    refuse_cancels(&room);
    shows_up(&room).await;
    let old = old_order(&room).order_tag;
    room.after(20, move |fake| fake.fill(&old, 75));
    room.sell("4", 75).await;
    assert_eq!((room.position("F1"), room.desk.held("F1").await), (0, 0));
    only_the_sale_is_told(&room, 75).await;
}
