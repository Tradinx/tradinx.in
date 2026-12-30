//! The feed tells old positions again with every move of a price, so it proves
//! neither that a position is flat nor that it has turned.

use std::time::Duration;

use mongodb::bson::doc;
use tradinx::alerts::AlertKind;
use tradinx::run::exits::run_copies;
use tradinx_core::{CopyState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, BrokerClock, Gate, Settlement};

use crate::desk::*;
use crate::room::*;

/// What the store sends to MongoDB to save the answer of a try.
const UPDATES_OF_AN_ANSWER: i32 = 1;

/// The follower holds units that the feed does not know of, and another
/// instrument, whose price then moves.
async fn behind(name: &str) -> Room {
    let room = Room::new(name, &["F1"]).await;
    let product = key(SMALL).product;
    room.fake()
        .lead_fill("F1", SMALL, product, Side::Buy, 50, PRICE);
    room.fake().lag_positions("F1");
    room.open(75).await;
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 75);
    room
}

#[tokio::test]
async fn a_price_that_moves_does_not_make_a_position_flat() {
    let room = behind("tick_flat").await;

    let exit = room.sell("2", 75).await.remove(0);

    assert_eq!(asked_units(&room.exits()), [75]);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
    assert_eq!(room.refreshes(), 0, "an exit does not wait for that");
}

/// Long to short, and the feed goes on telling the long position. The entry has read the
/// position before it went, so the user has turned it once more since.
async fn behind_a_turn(name: &str) -> Room {
    let room = Room::holding(name, &["F1"], 75).await;
    room.sell("2", 150).await;
    room.by_hand("F1", Side::Buy, 150);
    room.fake().lag_positions("F1");
    room.by_hand("F1", Side::Sell, 150);
    room.tell().await;
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, -75);
    room
}

#[tokio::test]
async fn a_price_that_moves_does_not_turn_a_position() {
    let room = behind_a_turn("tick_turned").await;

    let copies = room.desk.lead("3", Side::Buy, 75).await;
    let exit = room.run(&copies).await.remove(0);

    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
    assert!(room.alerts().await.is_empty());
}

/// One broker has sent times that were 5.5 hours ahead, and others send none. The
/// position cannot be newer than that for hours. A clock can also be a bit ahead, and
/// then its time is one that can be.
#[tokio::test]
async fn a_wrong_clock_of_the_broker_holds_up_no_exit() {
    let ahead = |seconds| BrokerClock::Ahead(chrono::TimeDelta::seconds(seconds));
    let clocks = [
        (ahead(330 * 60), "ahead"),
        (ahead(20), "ahead_20"),
        (ahead(55), "ahead_55"),
        (BrokerClock::Silent, "silent"),
    ];
    for (clock, name) in clocks {
        for is_restarted in [false, true] {
            let mut room = behind_a_turn(&format!("clock_{name}_{is_restarted}")).await;
            room.fake().set_broker_clock(clock);
            if is_restarted {
                room.restart();
            }
            room.tell().await;
            let began = room.desk.ctx.clock.now();

            let copies = room.desk.lead("3", Side::Buy, 75).await;
            let exit = room.run(&copies).await.remove(0);

            assert_eq!(end(&exit), (CopyState::Copied, 75, 75), "{name}");
            assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
            let took = room.desk.ctx.clock.now() - began;
            assert!(took.num_seconds() <= 10, "{name}: {took}");
        }
    }
}

#[tokio::test]
async fn too_few_units_on_the_feed_are_no_limit() {
    let room = Room::holding("tick_few", &["F1"], 75).await;
    room.fake().lag_positions("F1");
    let more = room.desk.lead("2", Side::Buy, 75).await;
    room.desk.send(&more).await;
    room.tell().await;
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 150);

    let exit = room.sell("3", 150).await.remove(0);

    assert_eq!(asked_units(&room.exits()), [150]);
    assert_eq!(end(&exit), (CopyState::Copied, 150, 150));
}

/// The stamp is of the end of a read, so this one can have begun before the
/// last fill.
#[tokio::test]
async fn a_read_from_just_after_the_fill_proves_nothing() {
    let room = behind_a_turn("stamp").await;
    let filled_at = room.desk.ctx.clock.now();
    let stamp = filled_at + chrono::TimeDelta::seconds(2);
    room.fake().stamp_positions("F1", stamp);
    room.fake().script(Behaviour::LoseRefresh { times: 99 });

    let copies = room.desk.lead("3", Side::Buy, 75).await;
    let exit = room.run(&copies).await.remove(0);

    assert_ne!(exit.reason, Some(SkipReason::PositionTurned));
    assert_eq!(room.desk.held("F1").await, -75, "nothing is written off");
}

#[tokio::test]
async fn without_a_proof_nothing_is_sent() {
    let room = behind_a_turn("no_proof").await;
    room.fake().script(Behaviour::LoseRefresh { times: 999 });
    let before = room.exits().len();

    let copies = room.desk.lead("3", Side::Buy, 75).await;
    let exit = room.run(&copies).await.remove(0);

    assert_eq!(room.exits().len(), before);
    assert_eq!(
        (end(&exit), exit.attempt),
        ((CopyState::Rejected, 75, 0), 5)
    );
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
    assert_eq!(room.desk.held("F1").await, -75);
}

/// The token is refused, and the user sells more than all during the wait after
/// it. The position looked fine when the try began.
#[tokio::test]
async fn a_position_that_turns_during_the_login_is_left_alone() {
    let room = Room::holding("turned_late", &["F1"], 75).await;
    room.desk.pass(10).await;
    let code = "unauthorized";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    room.after(0, |fake| {
        let product = key(INSTRUMENT).product;
        fake.lead_fill("F1", INSTRUMENT, product, Side::Sell, 150, PRICE);
    });

    let exit = room.sell("2", 75).await.remove(0);

    assert_eq!(room.exits().len(), 1, "only the one with the old token");
    assert_eq!(room.position("F1"), -75, "it is the user's own");
    assert_eq!(exit.reason, Some(SkipReason::PositionTurned));
}

/// The answer to the request for a new read can take its time.
#[tokio::test]
async fn a_slow_refresh_does_not_hold_up_the_reads() {
    let room = behind_a_turn("slow_refresh").await;
    let gates: Vec<_> = (0..9).map(|_| Gate::new()).collect();
    for gate in &gates {
        room.fake().script(Behaviour::HoldRefresh(gate.clone()));
    }
    let copies = room.desk.lead("3", Side::Buy, 75).await;
    // The client gives up a request much later, and then it would go on too.
    let run = tokio::time::timeout(Duration::from_secs(5), room.run(&copies));
    let exit = run.await.expect("the reads do not wait").remove(0);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    gates.iter().for_each(Gate::open);
}

/// The positions of a broker can be behind its orders.
#[tokio::test]
async fn flat_right_after_a_fill_is_asked_again() {
    let room = Room::holding("young_fill", &["F1"], 75).await;
    let code = "already_flat";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });

    let exit = room.sell("2", 75).await.remove(0);

    assert_eq!(attempts(&room.exits()), ["x0", "x1"]);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!(room.position("F1"), 0);
}

/// Flat is said of 75 units, and 75 more are counted before that is saved.
#[tokio::test]
async fn flat_counts_only_for_the_units_it_was_said_of() {
    let (room, tag) = with_a_lost_entry("flat_then_fill").await;
    room.desk.pass(10).await;
    room.by_hand("F1", Side::Sell, 75);
    room.tell().await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let copies = room.desk.lead("3", Side::Sell, 150).await;
    room.desk.renew_lease().await;
    let running = run_copies(&room.desk.ctx, &copies);
    gate.reached().await;
    room.fake().settle(&tag, Settlement::Filled);
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 150);
    gate.open();
    in_time(running).await;
    room.follow_to_the_end().await;

    assert_eq!(room.position("F1"), 0, "the late units are not left open");
    assert_eq!(room.desk.held("F1").await, 0);
}

/// The same, and the 75 more are counted while the end is being saved.
#[tokio::test]
async fn an_end_that_is_outdated_when_it_is_saved_is_dropped() {
    let (room, tag) = with_a_lost_entry("flat_in_save").await;
    room.desk.pass(10).await;
    room.by_hand("F1", Side::Sell, 75);
    room.tell().await;
    let db = &room.desk.world.db;
    let mut turn = db.turn_to_fail().await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let copies = room.desk.lead("3", Side::Sell, 150).await;
    room.desk.renew_lease().await;
    let running = run_copies(&room.desk.ctx, &copies);
    gate.reached().await;
    let slow = doc! {
        "errorCode": 112,
        "errorLabels": ["TransientTransactionError"],
        "blockConnection": true,
        "blockTimeMS": 500,
    };
    let after_the_answer = doc! { "skip": UPDATES_OF_AN_ANSWER };
    db.fail_now(&mut turn, after_the_answer, "update", slow)
        .await;
    gate.open();
    in_time(db.until_failed(&turn)).await;
    let exit = room.desk.copy(&copies[0].id).await;
    assert!(exit.tries[0].is_answered, "the answer is saved");
    assert_eq!(exit.state, CopyState::Sent, "and the end is not");
    room.fake().settle(&tag, Settlement::Filled);
    room.tell_apart().await;
    assert_eq!(room.desk.held("F1").await, 150);
    db.stop_failing(turn).await;

    in_time(running).await;
    room.follow_to_the_end().await;

    assert_eq!(room.position("F1"), 0, "the late units are not left open");
    assert_eq!(room.desk.held("F1").await, 0);
}
