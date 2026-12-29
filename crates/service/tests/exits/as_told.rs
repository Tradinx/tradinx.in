//! The user does what an alert says, while the service goes on. Units of their
//! own must still be there afterwards.

use mongodb::bson::{doc, Document};
use tradinx::alerts::AlertKind;
use tradinx::run::exits::run_copies;
use tradinx_core::{FollowerState, Setup, SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::by_hand::{fills, is_marked_as_done, names, only_the_sale_is_told};
use crate::desk::account;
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

type Change = fn(&mut Setup);

fn turn_off(setup: &mut Setup) {
    setup.state = SetupState::Off;
}

fn remove(setup: &mut Setup) {
    setup.followers[0].account = account("F9");
}

/// 75 units whose exit was refused, whose exit waits for another order, and whose
/// exit nobody has answered.
async fn left_open(name: &str) -> (Room, AlertKind) {
    match name.split_once(':').unwrap().0 {
        "failed" => {
            let room = Room::holding(name, &["F1"], 150).await;
            room.fake().script(REFUSED);
            room.sell("2", 75).await;
            (room, AlertKind::ExitNeeded)
        }
        "held_back" => (held_back(name).await, AlertKind::ExitNeeded),
        _ => {
            let room = Room::holding(name, &["F1"], 150).await;
            lose(&room, "2", 75).await;
            (room, AlertKind::UnknownResult)
        }
    }
}

/// Nothing is tried again by then, and nobody saves the book any more.
#[tokio::test]
async fn what_was_told_changes_as_soon_as_the_follower_gets_no_exits() {
    let changes: [(&str, Change); 3] = [
        ("off", turn_off),
        ("stop", crate::owed::stop),
        ("gone", remove),
    ];
    for (what, change) in changes {
        for left in ["failed", "held_back", "in_doubt"] {
            let (room, kind) = left_open(&format!("{left}:{what}")).await;
            let (before, kinds) = (room.text_of(kind).await, room.alert_kinds().await);
            assert!(before.contains("by themselves"), "{before}");

            room.desk.change_setup(change).await;

            let after = names(&room, kind, 75).await;
            assert!(after.contains("nothing exits them now"), "{after}");
            for word in ["by themselves", "by itself"] {
                assert!(!after.contains(word), "{after}");
            }
            assert!(after.contains(OFF_FIRST), "{after}");
            assert_eq!(room.alert_kinds().await, kinds, "none is new");
        }
    }
}

/// F1 is started again in the same book, so its exits go again. Whoever still reads
/// that nothing exits the units would exit them too.
#[tokio::test]
async fn what_was_told_changes_back_when_the_follower_gets_exits_again() {
    for left in ["failed", "held_back", "in_doubt"] {
        let (room, kind) = left_open(&format!("{left}:again")).await;
        room.desk.change_setup(crate::owed::stop).await;
        let stopped = names(&room, kind, 75).await;
        assert!(stopped.contains("nothing exits them now"), "{stopped}");
        let kinds = room.alert_kinds().await;

        let start = |setup: &mut Setup| setup.followers[0].state = FollowerState::On;
        room.desk.change_setup(start).await;

        let text = names(&room, kind, 75).await;
        for old in ["nothing exits them now", "yourself already"] {
            assert!(!text.contains(old), "{text}");
        }
        let when = match kind {
            AlertKind::UnknownResult => "the units are exited by themselves",
            _ => "They go with a later one",
        };
        assert!(text.contains(when), "{text}");
        assert!(text.contains(OFF_FIRST), "{text}");
        assert_eq!(room.alert_kinds().await, kinds, "none is new");
    }
}

/// Whoever starts F1 again is not held up by it.
#[tokio::test]
async fn a_book_that_cannot_be_read_changes_nothing_that_was_told() {
    let (room, kind) = left_open("failed:unread").await;
    room.desk.change_setup(crate::owed::stop).await;
    let before = room.text_of(kind).await;
    let books = room.desk.world.db.raw.collection::<Document>("books");
    let broken = doc! { "$set": { "book": 9 } };
    books.update_many(doc! {}, broken).await.unwrap();

    let start = |setup: &mut Setup| setup.followers[0].state = FollowerState::On;
    room.desk.change_setup(start).await;

    assert_eq!(room.text_of(kind).await, before);
}

/// The setup is saved with another change, and F1 still gets its exits.
#[tokio::test]
async fn what_was_told_stays_while_the_follower_still_gets_exits() {
    for left in ["failed", "held_back", "in_doubt"] {
        let (room, kind) = left_open(&format!("{left}:stays")).await;
        let before = room.text_of(kind).await;
        assert!(before.contains("by themselves"), "{before}");

        let change = |setup: &mut Setup| setup.followers[0].max_lots += 1;
        room.desk.change_setup(change).await;

        assert_eq!(room.text_of(kind).await, before);
    }
}

/// Cirrus has the request already when the setup is turned off.
#[tokio::test]
async fn an_exit_that_fails_after_a_stop_is_not_said_to_be_tried_again() {
    let room = Room::holding("as_told_fails", &["F1"], 75).await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldRequest(gate.clone()));
    room.fake().script(REFUSED);
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    room.desk.renew_lease().await;
    let running = run_copies(&room.desk.ctx, &copies);
    gate.reached().await;
    room.desk.change_setup(turn_off).await;
    gate.open();
    in_time(running).await;

    let text = names(&room, AlertKind::ExitNeeded, 75).await;
    assert!(text.contains("nothing exits them now"), "{text}");
    assert!(!text.contains("by themselves"), "{text}");
}

/// Cirrus has the request already when the user stops the exits, and carries it out
/// after the user has sold the units. Nobody can stop that sale, but it is told.
#[tokio::test]
async fn an_exit_that_fills_after_a_stop_is_told() {
    let changes: [(&str, Change); 3] = [
        ("off", turn_off),
        ("stop", crate::owed::stop),
        ("gone", remove),
    ];
    for (what, change) in changes {
        let room = Room::holding(&format!("as_told_late_{what}"), &["F1"], 75).await;
        room.by_hand("F1", Side::Buy, 75);
        room.tell().await;
        let gate = Gate::new();
        room.fake().script(Behaviour::HoldRequest(gate.clone()));
        let copies = room.desk.lead("2", Side::Sell, 75).await;
        room.desk.renew_lease().await;
        let running = run_copies(&room.desk.ctx, &copies);
        gate.reached().await;
        room.desk.change_setup(change).await;
        sold_by_hand(&room, 75).await;

        gate.open();
        in_time(running).await;
        room.tell().await;
        room.follow_for(3).await;

        assert_eq!((room.position("F1"), room.desk.held("F1").await), (0, 0));
        only_the_sale_is_told(&room, 75).await;
        let text = names(&room, AlertKind::LeftBehindClosed, 75).await;
        for part in ["had already left", "has sold 75 units", "units of your own"] {
            assert!(text.contains(part), "{what}: {text}");
        }
    }
}

/// With the setup on, a fill is what the user expects.
#[tokio::test]
async fn an_exit_that_fills_while_the_follower_copies_is_not_told() {
    let room = Room::holding("as_told_fills_on", &["F1"], 75).await;
    room.sell("2", 75).await;
    room.follow_for(3).await;
    room.desk.change_setup(turn_off).await;
    room.follow_for(3).await;
    assert_eq!(room.sold("F1"), 75);
    assert!(room.alerts().await.is_empty());
}

/// The setup is off, and the order that held the units back is still open. Both
/// would sell 75, so the user is told to cancel it first.
#[tokio::test]
async fn units_that_were_held_back_are_exited_by_hand_after_a_stop() {
    let room = held_back("as_told_by_hand").await;
    room.desk.change_setup(turn_off).await;
    let text = names(&room, AlertKind::ExitNeeded, 75).await;
    assert!(text.contains("cancel every open order"), "{text}");

    room.fake().reject(&old_order(&room).order_tag);
    goes_on(&room, 10).await;
    sold_by_hand(&room, 75).await;
    goes_on(&room, 10).await;

    assert_eq!(room.position("F1"), 75);
}
