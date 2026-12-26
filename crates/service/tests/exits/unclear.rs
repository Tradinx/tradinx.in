//! Requests without an answer.

use std::time::Duration;

use tradinx::alerts::AlertKind;
use tradinx::run::exits::run_copies;
use tradinx_cirrus::SplitFrom;
use tradinx_core::{Copy, CopyState, OrderState, Side};
use tradinx_fake_cirrus::{Behaviour, Gate, Settlement};

use crate::desk::*;
use crate::room::*;

#[tokio::test]
async fn no_answer_repeats_the_same_key() {
    let room = Room::holding("no_answer", &["F1"], 150).await;
    room.fake().script(Behaviour::DropAnswerAfterPlacing);
    // Otherwise the order is found before the repeat.
    room.lose_feed(true);

    let exit = room.sell("2", 75).await.remove(0);

    let requests = room.exits();
    assert_eq!(attempts(&requests), ["x0", "x0"]);
    assert_eq!(requests[0].idempotency_key, requests[1].idempotency_key);
    assert_eq!(requests[0].body, requests[1].body);
    assert_eq!(room.sells("F1").len(), 1, "it was placed once");
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (75, 75));
}

#[tokio::test]
async fn an_order_that_the_feed_shows_needs_no_repeat() {
    let room = Room::holding("found_first", &["F1"], 75).await;
    room.fake().script(Behaviour::DropAnswerAfterPlacing);
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(attempts(&room.exits()), ["x0"]);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
}

/// The key stays in progress, and the feed is lost. The order shows up in the
/// order book before the 5 minutes are over.
#[tokio::test]
async fn the_order_book_is_read_before_an_exit_is_given_up() {
    let room = Room::holding("read_last", &["F1"], 75).await;
    room.fake().script(Behaviour::PlaceUnseen);
    room.lose_feed(true);
    room.after(100, |fake| fake.show_orders());
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(attempts(&room.exits()).len(), 23);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
}

/// While the request is at Cirrus, all that a repeat needs is saved already.
#[tokio::test]
async fn a_try_is_saved_before_it_is_sent() {
    let room = Room::holding("saved_first", &["F1"], 75).await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    let running = run_copies(&room.desk.ctx, &copies);
    gate.reached().await;

    let saved = room.desk.copy(&copies[0].id).await;

    assert_eq!((end(&saved), saved.attempt), ((CopyState::Sent, 75, 0), 0));
    assert_eq!(saved.tries.len(), 1);
    let first = &saved.tries[0];
    assert_eq!((first.units, first.is_answered), (75, false));
    gate.open();
    in_time(running).await;
}

/// Nobody knows what became of the exit of F1.
async fn given_up(name: &str, units: i64) -> (Room, Copy) {
    let room = Room::holding(name, &["F1"], units).await;
    let code = "broker_outcome_unknown";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 99 });
    let exit = room.sell("2", units).await.remove(0);
    room.fake().clear_script();
    assert_eq!(end(&exit), (CopyState::Unknown, units, 0));
    (room, exit)
}

#[tokio::test]
async fn still_no_answer_after_5_minutes_is_unknown() {
    let (mut room, exit) = given_up("unknown", 75).await;
    // At 0, 1, 3, 8 and 18 seconds, and then every 15 until 288.
    let requests = room.exits();
    assert_eq!(requests.len(), 5 + 18);
    assert!(attempts(&requests).iter().all(|end| end == "x0"));
    let told = [(exit.id.clone(), AlertKind::UnknownResult)];
    assert_eq!(room.desk.told(), told);
    assert!(room.desk.book().await.exiting.is_empty());

    // The line goes on, with other keys.
    room.open(75).await;
}

/// A later exit of the lead is not held up. It leaves out the units that may be
/// sold already.
#[tokio::test]
async fn the_next_exit_goes_on_after_an_unknown_one() {
    let room = Room::holding("unknown_next", &["F1"], 150).await;
    let code = "broker_outcome_unknown";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 99 });
    let first = room.sell("2", 75).await.remove(0);
    room.fake().clear_script();
    let second = room.sell("3", 75).await.remove(0);
    assert_eq!(first.state, CopyState::Unknown);
    assert_eq!(end(&second), (CopyState::Copied, 75, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (75, 75));
}

#[tokio::test]
async fn the_order_of_an_unknown_exit_is_found_later() {
    let (room, exit) = given_up("found", 75).await;
    room.exit_unseen("later", 75).await;
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 75, "nobody has looked yet");

    room.follow().await;
    room.follow().await;

    let exit = room.desk.copy(&exit.id).await;
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!(room.desk.held("F1").await, 0);
    assert!(room.alerts().await.is_empty());
}

#[tokio::test]
async fn one_of_two_orders_is_not_guessed() {
    let (room, exit) = given_up("two_fit", 150).await;
    room.exit_unseen("one", 75).await;
    room.exit_unseen("two", 75).await;
    room.tell().await;
    room.follow().await;
    let exit = room.desk.copy(&exit.id).await;
    assert_eq!(end(&exit), (CopyState::Unknown, 150, 0));
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
}

/// Nobody answered two exits, and one order shows up that both could have
/// placed.
#[tokio::test]
async fn an_order_that_two_exits_wait_for_is_not_guessed() {
    let room = Room::holding("both_fit", &["F1"], 150).await;
    let code = "broker_outcome_unknown";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 99 });
    let first = room.sell("2", 75).await.remove(0);
    let second = room.sell("3", 75).await.remove(0);
    room.fake().clear_script();
    room.exit_unseen("later", 75).await;
    room.tell().await;
    room.follow().await;
    for exit in [first, second] {
        let exit = room.desk.copy(&exit.id).await;
        assert_eq!((exit.state, exit.filled_units), (CopyState::Unknown, 0));
    }
    assert_eq!(room.desk.held("F1").await, 150);
}

/// A part of a split order says from which order it came, but it can have lost
/// everything else that tells whose it is.
#[tokio::test]
async fn a_part_of_an_order_of_the_user_is_left_alone() {
    let (room, exit) = given_up("part_of_user", 75).await;
    room.by_hand("F1", Side::Sell, 75);
    let rows = room.desk.rows("F1").await.into_iter();
    let mut part = rows.max_by_key(|row| row.created_at).unwrap();
    assert_eq!((part.quantity, part.partner_client_id.take()), (75, None));
    part.split_from = Some(SplitFrom {
        order_id: Some("B-WHOLE".into()),
        order_tag: "WHOLE".into(),
        quantity: 75,
    });
    room.desk.update("F1", part).await;
    room.follow().await;
    let exit = room.desk.copy(&exit.id).await;
    assert_eq!(end(&exit), (CopyState::Unknown, 75, 0));
}

/// Neither an order of the user, nor one from before, nor one of another exit.
#[tokio::test]
async fn orders_that_cannot_be_it_are_left_alone() {
    let room = Room::holding("not_it", &["F1"], 300).await;
    room.exit_unseen("before", 75).await;
    room.desk.pass(60).await;
    let code = "broker_outcome_unknown";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 99 });
    let unknown = room.sell("2", 75).await.remove(0);
    room.fake().clear_script();
    room.by_hand("F1", Side::Sell, 75);
    room.tell().await;
    let other = room.sell("3", 75).await.remove(0);
    assert_eq!(other.filled_units, 75, "as many as the unknown one");

    room.follow().await;

    let unknown = room.desk.copy(&unknown.id).await;
    assert_eq!(end(&unknown), (CopyState::Unknown, 75, 0));
}

/// Cirrus has forgotten the key by the time of the repeat, so its refusal is
/// about the repeat only. The first request had placed the order.
#[tokio::test]
async fn a_refused_repeat_looks_for_the_first_order() {
    let room = Room::holding("forgotten", &["F1"], 75).await;
    room.lose_feed(true);
    room.fake().script(Behaviour::DropAnswerAfterPlacing);
    room.after(1, |fake| fake.forget_keys());

    let exit = room.sell("2", 75).await.remove(0);

    assert_eq!(attempts(&room.exits()), ["x0", "x0"]);
    assert_eq!(room.sells("F1").len(), 1);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    let held = room.desk.book().await.held.remove(0);
    assert_eq!(held.units, 0);
}

/// A busy Cirrus says nothing about the first request.
#[tokio::test]
async fn a_busy_answer_to_a_repeat_changes_nothing() {
    let room = Room::holding("busy_repeat", &["F1"], 75).await;
    let code = "broker_outcome_unknown";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    let code = "rate_limited";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 2 });
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(attempts(&room.exits()), ["x0"; 4]);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
}

/// The first answer is still on its way when the repeat goes out.
#[tokio::test]
async fn a_request_that_still_runs_is_asked_about_again() {
    let room = Room::holding("in_progress", &["F1"], 75).await;
    let code = "request_in_progress";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 3 });
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(attempts(&room.exits()), ["x0"; 4]);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
}

/// A slice is answered `unknown`, and its order shows up later by its tag.
#[tokio::test]
async fn an_unknown_slice_is_waited_for() {
    let room = Room::holding("slice_unknown", &["F1"], 75).await;
    let state = OrderState::Submitted;
    room.fake().script(Behaviour::UnknownSlice { state });
    room.after(5, |fake| {
        let tag = fake.orders().last().unwrap().order_tag.clone();
        fake.settle(&tag, Settlement::Filled);
    });
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(room.exits().len(), 1);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
}

#[tokio::test]
async fn a_slice_that_never_shows_up_ends_unknown() {
    let room = Room::holding("slice_lost", &["F1"], 75).await;
    let state = OrderState::Submitted;
    room.fake().script(Behaviour::UnknownSlice { state });
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(room.exits().len(), 1);
    assert_eq!(end(&exit), (CopyState::Unknown, 75, 0));
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);

    // Its tag is known, so it is counted whenever it fills.
    let tag = room.sells("F1")[0].order_tag.clone();
    room.fake().settle(&tag, Settlement::Filled);
    room.tell().await;
    let exit = room.desk.copy(&exit.id).await;
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!(room.desk.held("F1").await, 0);
    assert!(room.alerts().await.is_empty());
}

/// The position has turned since the first request, so a repeat that is taken
/// for a new one would close what is the user's own.
#[tokio::test]
async fn a_repeat_is_not_sent_into_a_turned_position() {
    let room = Room::holding("repeat_turned", &["F1"], 75).await;
    let code = "broker_outcome_unknown";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    room.after(1, |fake| {
        let (id, product) = (INSTRUMENT, key(INSTRUMENT).product);
        fake.lead_fill("F1", id, product, Side::Sell, 150, PRICE);
    });
    let began = room.desk.ctx.clock.steady();
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!((room.exits().len(), room.position("F1")), (1, -75));
    assert_eq!(exit.state, CopyState::Unknown);
    let took = room.desk.ctx.clock.steady() - began;
    assert!(took >= Duration::from_secs(300));
}
