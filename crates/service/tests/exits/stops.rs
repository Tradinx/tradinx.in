//! When no other request may leave: another copy of the service has taken over,
//! the database is away, or Cirrus asks for too much time.

use std::time::Duration;

use mongodb::bson::doc;
use tradinx::alerts::AlertKind;
use tradinx::run::exits::run_copies;
use tradinx_core::{Copy, CopyState, ExitTry, Setup, SetupState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::endings::turned_on_again;
use crate::room::*;
use crate::world::USER;

/// Requests without an answer are repeated. The other copy of the service does
/// that now.
#[tokio::test]
async fn nothing_is_repeated_without_the_lease() {
    let room = Room::holding("lease_repeat", &["F1"], 75).await;
    let code = "broker_outcome_unknown";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 99 });
    room.lose_lease_after(4);
    let exit = room.sell("2", 75).await.remove(0);
    // At 0, 1 and 3 seconds. The next would be at 8.
    assert_eq!(attempts(&room.exits()), ["x0"; 3]);
    assert_eq!(exit.state, CopyState::Sent, "the other one ends it");
}

/// The same for an entry.
#[tokio::test]
async fn an_entry_is_not_repeated_without_the_lease() {
    let room = Room::new("lease_entry", &["F1"]).await;
    let copies = room.desk.buy(75).await;
    let code = "rate_limited";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 9 });
    room.lose_lease_after(3);
    in_time(room.desk.send(&copies)).await;
    // At 0, 1 and 2 seconds.
    assert_eq!(room.desk.requests().len(), 3);
}

/// The answer cannot be saved for longer than a change is tried. The entry for
/// the other side waits all the same.
#[tokio::test]
async fn an_exit_goes_on_when_the_database_is_back() {
    let room = Room::holding("outage", &["F1"], 75).await;
    let db = &room.desk.world.db;
    let mut turn = db.turn_to_fail().await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let copies = room.desk.lead("2", Side::Sell, 150).await;
    room.desk.renew_lease().await;
    let running = run_copies(&room.desk.ctx, &copies);
    gate.reached().await;
    let began = db.clock.now();
    let away = doc! { "errorCode": 96 };
    db.fail_now(&mut turn, "alwaysOn", "find", away).await;
    gate.open();
    let away = async {
        while db.clock.now() - began < chrono::TimeDelta::seconds(10) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let is_going_on = tokio::time::timeout(Duration::from_secs(20), away).await;
    db.stop_failing(turn).await;
    is_going_on.expect("the exit waits for the database");

    let ended = in_time(running).await;

    assert_eq!(end(&ended[0]), (CopyState::Copied, 75, 75));
    assert_eq!(room.sold("F1"), 75);
}

#[tokio::test]
async fn a_wait_that_is_too_long_ends_the_exit() {
    let mut room = Room::holding("half_an_hour", &["F1"], 75).await;
    let wait = Duration::from_secs(30 * 60);
    room.fake().script(Behaviour::AskToWait { wait, times: 1 });
    let began = room.desk.ctx.clock.steady();

    let exit = room.sell("2", 75).await.remove(0);

    let took = room.desk.ctx.clock.steady() - began;
    assert!(took < Duration::from_secs(5), "{took:?}");
    assert_eq!(attempts(&room.exits()), ["x0"]);
    assert_eq!(end(&exit), (CopyState::Rejected, 75, 0));
    assert_eq!(room.desk.told(), [(exit.id, AlertKind::ExitNeeded)]);
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains("30 minutes"), "{text}");
}

/// The last repeat is in time, but its token is refused, and it leaves again
/// only after a wait.
#[tokio::test]
async fn the_5_minutes_are_looked_at_last() {
    let mut room = Room::holding("too_late", &["F1"], 75).await;
    room.desk.parts.timings.login_wait = Duration::from_secs(20);
    room.restart();
    room.tell().await;
    // At 0, 1, 3, 8, 18, 33 and so on until 273 seconds.
    let code = "broker_outcome_unknown";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 22 });
    let code = "unauthorized";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(room.exits().len(), 23, "none after 308 seconds");
    assert_eq!(exit.state, CopyState::Unknown);
}

/// The first request was placed, and Cirrus has forgotten it. The repeat is
/// refused, and the order book that would show the order cannot be read.
#[tokio::test]
async fn a_failed_read_is_no_proof_that_nothing_was_placed() {
    let room = Room::holding("read_failed", &["F1"], 75).await;
    room.by_hand("F1", Side::Buy, 75);
    room.tell().await;
    room.fake().script(Behaviour::DropAnswerAfterPlacing);
    room.after(1, |fake| {
        fake.forget_keys();
        let code = "stale_quote";
        fake.script(Behaviour::RefuseTimes { code, times: 1 });
        let code = "service_unavailable";
        fake.script(Behaviour::RefuseReads { code, times: 2 });
    });
    room.silence_feed();

    let exit = room.sell("2", 75).await.remove(0);

    assert!(attempts(&room.exits()).iter().all(|end| end == "x0"));
    assert_eq!((room.sold("F1"), room.position("F1")), (75, 75));
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
}

/// Off and on again before the second try. The new book knows nothing of the
/// exit.
#[tokio::test]
async fn an_exit_of_an_earlier_book_is_not_tried_again() {
    let room = Room::holding("on_again", &["F1"], 150).await;
    // Cirrus has only 75 to exit, so there will be a second try.
    room.by_hand("F1", Side::Sell, 75);
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let copies = room.desk.lead("2", Side::Sell, 150).await;
    let running = run_copies(&room.desk.ctx, &copies);
    gate.reached().await;
    turned_on_again(&room, 150).await;
    gate.open();

    let exit = in_time(running).await.remove(0);

    assert_eq!(room.exits().len(), 1);
    assert_eq!(end(&exit), (CopyState::PartlyCopied, 150, 75));
    assert_eq!(exit.reason, Some(SkipReason::TurnedOnAgain));
    let text = room.text_of(AlertKind::LeftBehind).await;
    assert!(text.contains(" 75 units of I1 in account F1"), "{text}");
}

/// An order of another day can have the same number at the broker.
#[tokio::test]
async fn a_number_that_the_broker_uses_again_is_another_order() {
    let mut room = Room::holding("same_number", &["F1"], 150).await;
    let old = room.sell("2", 75).await.remove(0);
    // Monday.
    room.desk.jump(3 * 24 * 60 * 60).await;
    room.restart();
    let copies = room.desk.lead("3", Side::Sell, 75).await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    room.desk.renew_lease().await;
    let running = run_copies(&room.desk.ctx, &copies);
    gate.reached().await;
    let id = room.sells("F1").pop().unwrap().order_id.unwrap();
    let with_id_only = |copy: &Copy| Copy {
        tries: vec![ExitTry {
            order_tags: vec![],
            order_ids: vec![id.clone()],
            ..copy.tries[0].clone()
        }],
        filled_units: 0,
        units: 75,
        state: CopyState::PartlyCopied,
        ..copy.clone()
    };
    let changed = with_id_only(&room.desk.copy(&old.id).await);
    let store = &room.desk.ctx.store;
    let saved = store
        .save_copy(&room.desk.lease, USER, &old, &changed, None)
        .await;
    saved.unwrap();

    room.tell().await;
    gate.open();
    in_time(running).await;

    let old = room.desk.copy(&old.id).await;
    assert_eq!(old.filled_units, 0, "today's order is not from yesterday");
}

/// Cirrus wants a new token for the request, and meanwhile the user turns the
/// setup off to exit the units by hand.
#[tokio::test]
async fn an_exit_does_not_leave_once_the_setup_is_off() {
    let room = Room::holding("off_in_time", &["F1"], 75).await;
    let token = room.desk.world.newest_access();
    room.fake().revoke_token(&token);
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldTokens(gate.clone()));
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    room.desk.renew_lease().await;
    let running = run_copies(&room.desk.ctx, &copies);
    gate.reached().await;

    let off = |setup: &mut Setup| setup.state = SetupState::Off;
    room.desk.change_setup(off).await;
    gate.open();
    let ended = in_time(running).await;

    assert_eq!(attempts(&room.exits()), ["x0"; 2], "only the refused ones");
    assert_eq!(ended[0].reason, Some(SkipReason::SetupPaused));
    assert_eq!((room.position("F1"), room.desk.held("F1").await), (75, 75));
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains("nothing exits them now"), "{text}");
}
