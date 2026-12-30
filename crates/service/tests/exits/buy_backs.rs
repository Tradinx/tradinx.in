//! A follower that closes a spread buys back first: without the bought option the
//! sold one needs far more margin, and the broker refuses.

use std::time::{Duration, Instant};

use tradinx::run::exits::run_copies;
use tradinx_core::{Copy, CopyState, LeadOrder, Side};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::desk::*;
use crate::room::*;

/// Longer than an exit needs that waits for nothing.
const A_WHILE: Duration = Duration::from_millis(500);

fn of_small(number: &str, side: Side) -> LeadOrder {
    LeadOrder {
        key: key(SMALL),
        lot_size: 50,
        ..lead_order(number, side, 50)
    }
}

/// F1 has bought 75 of I1 and sold 50 of S1, and the lead closes both. The exit
/// that sells comes first.
pub async fn with_a_spread(name: &str) -> (Room, Vec<Copy>) {
    let room = Room::holding(name, &["F1"], 75).await;
    let sold = of_small("2", Side::Sell);
    let copies = room.desk.step(&sold).await.copies;
    room.desk.send(&copies).await;
    room.tell().await;
    let sells = room.desk.lead("3", Side::Sell, 75).await;
    let buys = room.desk.step(&of_small("4", Side::Buy)).await.copies;
    (room, sells.into_iter().chain(buys).collect())
}

#[tokio::test]
async fn an_exit_that_sells_waits_for_the_one_that_buys_back() {
    let (room, copies) = with_a_spread("buy_back_first").await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));

    let running = run_copies(&room.desk.ctx, &copies);
    gate.reached().await;
    tokio::time::sleep(A_WHILE).await;
    assert_eq!(asked_units(&room.exits()), [50]);
    gate.open();
    let ended = in_time(running).await;

    assert_eq!(states(&ended), [CopyState::Copied; 2]);
    assert_eq!(asked_units(&room.exits()), [50, 75]);
}

/// The service ended before it sent anything, and the lead has sold its cover first. All
/// exits must be in line before the first one starts.
#[tokio::test]
async fn after_a_restart_sold_units_are_bought_back_first() {
    let (mut room, _) = with_a_spread("buy_back_restart").await;
    room.restart();
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));

    room.follow().await;
    in_time(gate.reached()).await;
    tokio::time::sleep(A_WHILE).await;

    assert_eq!(asked_units(&room.exits()), [50]);
    gate.open();
    room.follow_to_the_end().await;
    assert_eq!(asked_units(&room.exits()), [50, 75]);
}

#[tokio::test]
async fn it_waits_at_most_three_seconds() {
    let (room, copies) = with_a_spread("buy_back_stuck").await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let began = Instant::now();

    let running = run_copies(&room.desk.ctx, &copies);
    gate.reached().await;
    in_time(async {
        while room.exits().len() < 2 {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;

    let took = began.elapsed();
    let longest = Duration::from_secs(3);
    assert!(took >= longest && took < longest + A_WHILE, "{took:?}");
    gate.open();
    assert_eq!(states(&in_time(running).await), [CopyState::Copied; 2]);
}

/// Nor does an exit wait that buys back.
#[tokio::test]
async fn nothing_waits_for_an_exit_that_sells_or_of_another_follower() {
    let (room, copies) = with_a_spread("buy_back_other").await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let sells = run_copies(&room.desk.ctx, &copies[..1]);
    gate.reached().await;
    let began = Instant::now();

    let bought = in_time(run_copies(&room.desk.ctx, &copies[1..])).await;

    assert_eq!(states(&bought), [CopyState::Copied]);
    assert!(began.elapsed() < Duration::from_secs(2));
    gate.open();
    assert_eq!(states(&in_time(sells).await), [CopyState::Copied]);
}

/// Two that sell give each other no margin.
#[tokio::test]
async fn exits_that_sell_do_not_wait_for_each_other() {
    let room = Room::holding("both_sell", &["F1"], 75).await;
    let bought = room.desk.step(&of_small("2", Side::Buy)).await.copies;
    room.desk.send(&bought).await;
    room.tell().await;
    let first = room.desk.lead("3", Side::Sell, 75).await;
    let second = room.desk.step(&of_small("4", Side::Sell)).await.copies;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let held = run_copies(&room.desk.ctx, &first);
    gate.reached().await;
    let began = Instant::now();

    let sold = in_time(run_copies(&room.desk.ctx, &second)).await;

    assert_eq!(states(&sold), [CopyState::Copied]);
    assert!(began.elapsed() < Duration::from_secs(2));
    gate.open();
    assert_eq!(states(&in_time(held).await), [CopyState::Copied]);
}
