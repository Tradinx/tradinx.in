//! What waits for what.

use std::time::Duration;

use mongodb::bson::doc;
use tradinx::alerts::AlertKind;
use tradinx::run::exits::{run_copies, run_exit};
use tradinx_core::{Copy, CopyState, LeadOrder, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::desk::*;
use crate::room::*;
use crate::world::USER;

/// The entry rests with one lot filled. The other lot must not fill any more.
#[tokio::test]
async fn a_waiting_entry_is_cancelled_before_the_exit() {
    let room = Room::new("cancel_first", &["F1"]).await;
    room.fake().script(Behaviour::FillPart(75));
    let entry = room.desk.sent(150).await.remove(0);
    room.tell().await;

    let exit = room.sell("2", 150).await.remove(0);

    assert_eq!(room.desk.cancels(), 1);
    assert_eq!(asked_units(&room.exits()), [75]);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    let entry = room.desk.copy(&entry.id).await;
    assert_eq!(end(&entry), (CopyState::PartlyCopied, 150, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
}

/// The lead bought again after its close. That entry is not in the way of the
/// exit.
#[tokio::test]
async fn an_entry_that_was_given_later_is_not_cancelled() {
    let room = Room::holding("given_later", &["F1"], 150).await;
    let exits = room.desk.lead("2", Side::Sell, 75).await;
    let entries = room.desk.lead("3", Side::Buy, 75).await;
    room.fake().script(Behaviour::RestUnfilled);
    room.desk.send(&entries).await;

    let exit = room.run(&exits).await.remove(0);

    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!((room.desk.cancels(), room.position("F1")), (0, 75));
    let entry = room.desk.copy(&entries[0].id).await;
    assert_eq!(entry.state, CopyState::Sent);
}

#[tokio::test]
async fn an_entry_that_was_not_sent_yet_is_dropped() {
    let room = Room::holding("unsent", &["F1"], 75).await;
    let entry = room.desk.lead("2", Side::Buy, 75).await;
    let exits = room.desk.lead("3", Side::Sell, 150).await;
    let exit = room.run(&exits).await.remove(0);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    let entry = room.desk.copy(&entry[0].id).await;
    assert_eq!(
        (entry.state, entry.reason),
        (CopyState::Skipped, Some(SkipReason::TooLate))
    );
}

#[tokio::test]
async fn an_entry_that_cannot_be_ended_holds_an_exit_up_for_15_seconds() {
    let mut room = Room::new("unsettled", &["F1"]).await;
    room.fake().script(Behaviour::FillPart(75));
    let entry = room.desk.sent(150).await.remove(0);
    room.tell().await;
    for _ in 0..100 {
        let reason = "rate_limited";
        room.fake().script(Behaviour::RefuseCancel { reason });
    }
    let began = room.desk.ctx.clock.steady();

    let exit = room.sell("2", 150).await.remove(0);

    let took = room.desk.ctx.clock.steady() - began;
    assert!((15..20).contains(&took.as_secs()), "{took:?}");
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    let told = [(entry.id.clone(), AlertKind::UnknownResult)];
    assert_eq!(room.desk.told(), told);
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
    let entry = room.desk.copy(&entry.id).await;
    assert_eq!(end(&entry), (CopyState::Unknown, 150, 75));
    assert_eq!(room.desk.waiting().await, 0);
}

/// The feed changes the entry in the moment in which it is given up. The exit
/// must not go on beside an open entry.
#[tokio::test]
async fn an_entry_that_changes_while_it_is_given_up_is_still_ended() {
    let room = Room::new("changed_entry", &["F1"]).await;
    room.fake().script(Behaviour::FillPart(75));
    let entry = room.desk.sent(150).await.remove(0);
    room.tell().await;
    for _ in 0..100 {
        let reason = "rate_limited";
        room.fake().script(Behaviour::RefuseCancel { reason });
    }
    let copies = room.desk.lead("2", Side::Sell, 150).await;
    let db = &room.desk.world.db;
    // Nothing else is saved while the exit waits for the entry.
    let slow = doc! {
        "errorCode": 112,
        "errorLabels": ["TransientTransactionError"],
        "blockConnection": true,
        "blockTimeMS": 500,
    };
    let turn = db.fail(doc! { "times": 1 }, "update", slow).await;
    let apart = db.connect_apart().await;

    let (exits, ()) = tokio::join!(room.run(&copies), async {
        in_time(db.until_failed(&turn)).await;
        let before = room.desk.copy(&entry.id).await;
        let after = Copy {
            message: Some("Another text.".into()),
            ..before.clone()
        };
        let lease = &room.desk.lease;
        let saved = apart.save_copy(lease, USER, &before, &after, None).await;
        saved.unwrap();
    });
    db.stop_failing(turn).await;

    assert_eq!(end(&exits[0]), (CopyState::Copied, 75, 75));
    let entry = room.desk.copy(&entry.id).await;
    assert_eq!(end(&entry), (CopyState::Unknown, 150, 75));
    assert_eq!(room.desk.waiting().await, 0);
    room.text_of(AlertKind::UnknownResult).await;
}

/// The lead turns from long to short with one order.
#[tokio::test]
async fn long_to_short_waits_for_the_exit() {
    let room = Room::holding("turn", &["F1"], 75).await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let copies = room.desk.lead("2", Side::Sell, 150).await;
    assert_eq!(copies.len(), 2);
    let entries_before = room.desk.requests().len();
    let running = run_copies(&room.desk.ctx, &copies);
    gate.reached().await;
    // Everything that could go out has had the time for it.
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(room.desk.requests().len(), entries_before);

    gate.open();
    let ended = in_time(running).await;

    assert_eq!(states(&ended)[0], CopyState::Copied);
    assert_eq!(room.desk.requests().len(), entries_before + 1);
    room.tell().await;
    assert_eq!(
        (room.desk.held("F1").await, room.position("F1")),
        (-75, -75)
    );
}

#[tokio::test]
async fn an_entry_is_not_sent_when_the_exit_before_it_failed() {
    let room = Room::holding("turn_failed", &["F1"], 75).await;
    let code = "invalid_request";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    let before = room.desk.requests().len();
    let ended = room.sell("2", 150).await;
    assert_eq!(states(&ended), [CopyState::Rejected, CopyState::Skipped]);
    assert_eq!(room.desk.requests().len(), before);
    assert_eq!(room.position("F1"), 75);
}

#[tokio::test]
async fn an_entry_that_waited_too_long_is_too_late() {
    let room = Room::holding("turn_late", &["F1"], 75).await;
    // The waits before the third try are 7 seconds together.
    let code = "stale_quote";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 3 });
    let ended = room.sell("2", 150).await;
    assert_eq!(states(&ended), [CopyState::Copied, CopyState::Skipped]);
    assert_eq!(ended[1].reason, Some(SkipReason::TooLate));
    assert_eq!(room.position("F1"), 0);
}

#[tokio::test]
async fn followers_exit_at_the_same_time() {
    let room = Room::holding("together", &["F1", "F2"], 75).await;
    let (first, second) = (Gate::new(), Gate::new());
    room.fake().script(Behaviour::HoldAnswer(first.clone()));
    room.fake().script(Behaviour::HoldAnswer(second.clone()));
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    let running = run_copies(&room.desk.ctx, &copies);
    first.reached().await;
    second.reached().await;
    first.open();
    second.open();
    let ended = in_time(running).await;
    assert_eq!(states(&ended), [CopyState::Copied; 2]);
    assert_eq!((room.position("F1"), room.position("F2")), (0, 0));
}

/// Two closes of the lead in the same position. The second exit is worked out
/// only when it is known what the first one closed.
#[tokio::test]
async fn one_exit_after_the_other_for_the_same_position() {
    let room = Room::holding("one_by_one", &["F1"], 225).await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let first = room.desk.lead("2", Side::Sell, 75).await;
    let second = room.desk.lead("3", Side::Sell, 150).await;
    let (ctx, id) = (&room.desk.ctx, &second[0].id);
    let one = run_copies(ctx, &first);
    gate.reached().await;
    let other = run_copies(ctx, &second);
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(room.exits().len(), 1);
    assert_eq!(room.desk.copy(id).await.state, CopyState::Pending);

    gate.open();
    let (one, other) = in_time(async { (one.await, other.await) }).await;

    assert_eq!(end(&one[0]), (CopyState::Copied, 75, 75));
    assert_eq!(end(&other[0]), (CopyState::Copied, 150, 150));
    assert_eq!(asked_units(&room.exits()), [75, 150]);
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
}

#[tokio::test]
async fn other_positions_of_a_follower_do_not_wait() {
    let room = Room::holding("other_key", &["F1"], 75).await;
    let small = |number, side| LeadOrder {
        key: key(SMALL),
        lot_size: 50,
        ..lead_order(number, side, 50)
    };
    let copies = room.desk.step(&small("2", Side::Buy)).await.copies;
    room.desk.send(&copies).await;
    room.tell().await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let held = room.desk.lead("3", Side::Sell, 75).await;
    let held = run_copies(&room.desk.ctx, &held);
    gate.reached().await;

    let copies = room.desk.step(&small("4", Side::Sell)).await.copies;
    let ended = room.run(&copies).await;

    assert_eq!(states(&ended), [CopyState::Copied]);
    gate.open();
    assert_eq!(states(&in_time(held).await), [CopyState::Copied]);
}

/// Both the step and the follower start it.
#[tokio::test]
async fn an_exit_that_is_running_is_not_run_twice() {
    let room = Room::holding("twice", &["F1"], 75).await;
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    let ctx = &room.desk.ctx;
    let runs = [run_exit(ctx, &copies[0]), run_exit(ctx, &copies[0])];
    room.follow().await;
    for ended in in_time(futures_util::future::join_all(runs)).await {
        assert_eq!(ended.state, CopyState::Copied);
    }
    // And once more when it has ended.
    room.run(&copies).await;
    assert_eq!(room.exits().len(), 1);
}
