//! Exits while nobody has said what the account holds: after a start, and while
//! there is no connection. That is not the same as a position that is flat.

use mongodb::bson::doc;
use tradinx::alerts::AlertKind;
use tradinx::run::exits::run_copies;
use tradinx_core::{Copy, CopyState, ExitTry, Side, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::desk::*;
use crate::restart::stopped_at_a_wait;
use crate::room::*;
use crate::world::USER;

/// What the store sends to MongoDB to save the plan of an exit with its book.
const UPDATES_OF_A_PLAN: i32 = 2;

/// F1 holds 75 copied units. The lead sells them, and the service stops before
/// it does anything about that.
async fn stopped_before_the_exit(name: &str) -> (Room, Copy) {
    let mut room = Room::holding(name, &["F1"], 75).await;
    room.desk.pass(10).await;
    let exit = room.desk.lead("2", Side::Sell, 75).await.remove(0);
    room.restart();
    room.silence_feed();
    (room, exit)
}

async fn check_left_alone(room: &Room, exit: &Copy) {
    assert_eq!(room.position("F1"), -75, "it is the user's own");
    let exit = room.desk.copy(&exit.id).await;
    assert_eq!(end(&exit), (CopyState::Skipped, 75, 0));
    assert_eq!(exit.reason, Some(SkipReason::PositionTurned));
    let text = room.text_of(AlertKind::PositionTurned).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
}

#[tokio::test]
async fn a_position_that_turned_while_the_service_was_down_is_left_alone() {
    let (room, exit) = stopped_before_the_exit("turned_down").await;
    room.by_hand("F1", Side::Sell, 150);
    room.follow_to_the_end().await;
    assert!(room.exits().is_empty());
    check_left_alone(&room, &exit).await;
}

#[tokio::test]
async fn a_position_that_nobody_told_is_exited_after_a_proof() {
    let (room, exit) = stopped_before_the_exit("proven_down").await;
    room.follow_to_the_end().await;
    let exit = room.desk.copy(&exit.id).await;
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!((room.exits().len(), room.position("F1")), (1, 0));
    let path = "/v1/portfolio/positions";
    assert_eq!(room.desk.requests_to("GET", path).len(), 1);
}

/// The feed had said that the position is long, and then it lost the connection
/// or, with `is_missing`, the account.
async fn check_unheard_turn(name: &str, is_missing: bool) {
    let room = Room::holding(name, &["F1"], 75).await;
    room.desk.pass(10).await;
    match is_missing {
        true => room.lose_account("F1"),
        false => room.lose_feed(),
    }
    room.by_hand("F1", Side::Sell, 150);
    let exit = room.sell("2", 75).await.remove(0);
    assert!(room.exits().is_empty());
    check_left_alone(&room, &exit).await;
}

#[tokio::test]
async fn a_position_that_turned_without_a_connection_is_left_alone() {
    check_unheard_turn("turned_offline", false).await;
}

#[tokio::test]
async fn a_position_that_turned_while_the_account_was_missing_is_left_alone() {
    check_unheard_turn("turned_missing", true).await;
}

/// The first request never arrived, so a repeat of it would close what is there
/// by now.
#[tokio::test]
async fn a_repeat_after_a_restart_looks_at_the_position_first() {
    let mut room = Room::holding("repeat_down", &["F1"], 75).await;
    room.desk.pass(10).await;
    let code = "broker_outcome_unknown";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    let is_sent = |copy: &Copy| !copy.tries.is_empty();
    let exit = stopped_at_a_wait(&mut room, 75, is_sent).await;
    room.silence_feed();
    room.by_hand("F1", Side::Sell, 150);

    room.follow_to_the_end().await;

    assert_eq!(attempts(&room.exits()), ["x0"]);
    assert_eq!(room.position("F1"), -75, "it is the user's own");
    let exit = room.desk.copy(&exit.id).await;
    assert_eq!(end(&exit), (CopyState::Unknown, 75, 0));
}

/// The connection is lost while a new token is fetched, and the position turns.
#[tokio::test]
async fn a_connection_lost_during_the_login_calls_for_a_proof() {
    let room = Room::holding("offline_login", &["F1"], 75).await;
    room.desk.pass(10).await;
    let code = "unauthorized";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    room.lose_feed_after(0);
    room.after(0, |fake| {
        let product = key(INSTRUMENT).product;
        fake.lead_fill("F1", INSTRUMENT, product, Side::Sell, 150, PRICE);
    });
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(room.exits().len(), 1, "only the one with the old token");
    check_left_alone(&room, &exit).await;
}

/// The exit of 75 units runs until the store fails after so many updates, and
/// the service stops there.
async fn stopped_after(room: &mut Room, updates: i32) -> Copy {
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    room.stop_service();
    let db = &room.desk.world.db;
    let later = doc! { "skip": updates };
    let turn = db.fail(later, "update", doc! { "errorCode": 96 }).await;
    drop(run_copies(&room.desk.ctx, &copies));
    in_time(db.until_failed(&turn)).await;
    db.stop_failing(turn).await;
    room.restart();
    room.silence_feed();
    room.desk.copy(&copies[0].id).await
}

/// The service stops right after it has saved that nothing is sent.
#[tokio::test]
async fn a_try_that_is_not_sent_is_saved_with_the_reason() {
    let mut room = Room::holding("not_sent_saved", &["F1"], 75).await;
    room.desk.pass(10).await;
    room.by_hand("F1", Side::Sell, 150);
    room.tell().await;
    let exit = stopped_after(&mut room, UPDATES_OF_A_PLAN + 1).await;
    assert_eq!((exit.state, exit.tries.len()), (CopyState::Sent, 1));

    room.follow_to_the_end().await;

    assert!(room.exits().is_empty());
    check_left_alone(&room, &exit).await;
}

/// A try without units says nothing about what was sent, so the next one does
/// the work.
#[tokio::test]
async fn a_try_without_units_never_leaves() {
    let mut room = Room::holding("no_units", &["F1"], 75).await;
    room.desk.pass(10).await;
    let planned = stopped_after(&mut room, UPDATES_OF_A_PLAN).await;
    assert_eq!((planned.units, planned.tries.len()), (75, 0));
    let empty = ExitTry {
        sent_at: room.desk.ctx.clock.now(),
        ..ExitTry::default()
    };
    let tried = Copy {
        tries: vec![empty],
        ..planned.clone()
    };
    let (store, lease) = (&room.desk.ctx.store, &room.desk.lease);
    let saved = store.save_copy(lease, USER, &planned, &tried, None);
    saved.await.unwrap();

    room.follow_to_the_end().await;

    assert_eq!(asked_units(&room.exits()), [75]);
    assert_eq!(attempts(&room.exits()), ["x1"]);
    let exit = room.desk.copy(&planned.id).await;
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
}
