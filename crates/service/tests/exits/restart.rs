//! The service stops in the middle of an exit and goes on after a restart.

use tradinx::run::exits::run_copies;
use tradinx_core::{Copy, CopyState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::room::*;

/// Runs the exit of a close until the code waits, and stops there for good.
pub async fn stopped_at_a_wait(
    room: &mut Room,
    units: i64,
    is_there: impl Fn(&Copy) -> bool,
) -> Copy {
    let copies = room.desk.lead("2", Side::Sell, units).await;
    room.stop_service();
    drop(run_copies(&room.desk.ctx, &copies));
    let there = async {
        loop {
            let copy = room.desk.copy(&copies[0].id).await;
            if is_there(&copy) {
                return copy;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    };
    let copy = in_time(there).await;
    room.restart();
    copy
}

/// It was sent, and the answer never came. After the restart only the same
/// request goes out, so it is placed once.
#[tokio::test]
async fn a_try_without_an_answer_is_repeated_after_a_restart() {
    let mut room = Room::holding("restart_unclear", &["F1"], 150).await;
    room.fake().script(Behaviour::DropAnswerAfterPlacing);
    let is_sent = |copy: &Copy| !copy.tries.is_empty();
    let copy = stopped_at_a_wait(&mut room, 75, is_sent).await;
    assert!(!copy.tries[0].is_answered);
    room.tell().await;

    room.follow_to_the_end().await;

    let requests = room.exits();
    assert!(attempts(&requests).iter().all(|end| end == "x0"));
    assert_eq!(asked_units(&requests), vec![75; requests.len()]);
    assert_eq!(room.sells("F1").len(), 1);
    let copy = room.desk.copy(&copy.id).await;
    assert_eq!(end(&copy), (CopyState::Copied, 75, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (75, 75));
}

/// The orders of the first try are known by their tags.
#[tokio::test]
async fn a_try_with_an_answer_is_followed_after_a_restart() {
    let mut room = Room::holding("restart_answered", &["F1"], 75).await;
    let is_answered = |copy: &Copy| copy.tries.iter().any(|one| one.is_answered);
    let copy = stopped_at_a_wait(&mut room, 75, is_answered).await;
    room.follow_to_the_end().await;
    assert_eq!(room.exits().len(), 1);
    let copy = room.desk.copy(&copy.id).await;
    assert_eq!(end(&copy), (CopyState::Copied, 75, 75));
}

/// Planned a second time, the same close would be taken from the shares twice.
#[tokio::test]
async fn the_plan_is_made_once() {
    let mut room = Room::new("planned_once", &["F1"]).await;
    // The user has turned the position and back, and the feed still tells the one
    // between, on the other side. So the exit waits for a new one after it was planned.
    room.desk.sent(225).await;
    room.by_hand("F1", Side::Sell, 300);
    room.fake().lag_positions("F1");
    room.tell().await;
    room.by_hand("F1", Side::Buy, 225);
    room.desk.snapshot("F1").await;
    let is_planned = |copy: &Copy| copy.state == CopyState::Sent;
    let copy = stopped_at_a_wait(&mut room, 75, is_planned).await;
    assert_eq!((copy.units, copy.tries.len()), (75, 0));
    let planned = room.desk.book().await;

    // The lead closes more before the service is back.
    room.desk.lead("3", Side::Sell, 75).await;
    room.follow_to_the_end().await;

    let copy = room.desk.copy(&copy.id).await;
    assert_eq!(end(&copy), (CopyState::Copied, 75, 75));
    assert_eq!(asked_units(&room.exits()), [75, 75]);
    let book = room.desk.book().await;
    let share = |book: &tradinx_core::Book| {
        let shares = book.held[0].shares.iter();
        shares
            .map(|(_, units)| *units)
            .sum::<rust_decimal::Decimal>()
    };
    assert_eq!((share(&planned), share(&book)), (150.into(), 75.into()));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (75, 0));
}

/// Another process has taken over.
#[tokio::test]
async fn nothing_is_sent_without_the_lease() {
    let room = Room::holding("no_lease", &["F1"], 75).await;
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    room.stop_service();
    room.desk.world.time.pass(40);
    let store = &room.desk.ctx.store;
    let now = room.desk.world.db.clock.now();
    store.take_lease("B", now).await.unwrap().unwrap();
    drop(run_copies(&room.desk.ctx, &copies));
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(room.exits().is_empty());
    let copy = room.desk.copy(&copies[0].id).await;
    assert_eq!((copy.state, copy.units), (CopyState::Pending, 0));
}
