//! Exits beside the real feed, over a real socket and with real waits. The
//! orders fill in several parts, a few milliseconds apart.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::time::sleep;
use tokio_util::sync::CancellationToken;
use tradinx::clock::Clock;
use tradinx::run::entries::{take_orders, take_positions};
use tradinx::run::exits::run_copies;
use tradinx::run::{Ctx, UserTokens};
use tradinx_cirrus::{open_feed, FeedEvent};
use tradinx_core::{CopyState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeCirrus};

use crate::desk::*;
use crate::room::in_time;
use crate::world::USER;

/// Together with the followers more than 200 exits.
const ROUNDS: u64 = 21;
const FOLLOWERS: [&str; 10] = ["F1", "F2", "F3", "F4", "F5", "F6", "F7", "F8", "F9", "F10"];

/// The time of the tests goes on like the one on the wall.
fn with_real_time(desk: &mut Desk) {
    let (clock, time) = (desk.parts.clock.clone(), desk.world.time.clone());
    let last = Arc::new(Mutex::new(Instant::now()));
    let go_on = move || {
        let mut last = last.lock().unwrap();
        time.pass_by(last.elapsed());
        *last = Instant::now();
    };
    let (now, go_on_too) = (clock.clone(), go_on.clone());
    desk.parts.clock = Clock::new(
        move || {
            go_on();
            now.now()
        },
        move || {
            go_on_too();
            clock.steady()
        },
        sleep,
    );
    desk.restart();
}

/// Hands the feed on, as the service does.
fn follow_feed(desk: &Desk, stop: &CancellationToken) {
    let tokens = UserTokens {
        tokens: desk.world.tokens.clone(),
        user: USER.into(),
    };
    let mut feed = open_feed(desk.fake().url(), tokens, stop.clone());
    let ctx: Ctx = desk.ctx.clone();
    tokio::spawn(async move {
        while let Some(event) = feed.recv().await {
            match event {
                FeedEvent::Orders { account, orders } => {
                    take_orders(&ctx, &account, &orders, true).await;
                }
                FeedEvent::Order { account, order } => {
                    take_orders(&ctx, &account, &[*order], false).await;
                }
                FeedEvent::Positions { account, rows } => take_positions(&ctx, &account, &rows),
                _ => {}
            }
        }
    });
}

/// Fills what is left of every order in `parts`, each some milliseconds after
/// the one before. It goes on until it is stopped.
async fn fill_in_parts(fake: Arc<FakeCirrus>, parts: Vec<i64>, wait: u64) {
    let mut tags: Vec<String> = Vec::new();
    loop {
        let orders = fake.orders().into_iter();
        let new = orders.filter(|row| row.side == Side::Sell && !row.state.is_final());
        let new = new.map(|row| row.order_tag);
        let new: Vec<_> = new.filter(|tag| !tags.contains(tag)).collect();
        for (place, tag) in (tags.len() as u64..).zip(&new) {
            let (fake, tag, parts) = (fake.clone(), tag.clone(), parts.clone());
            tokio::spawn(async move {
                for units in parts {
                    sleep(Duration::from_millis((wait + 3 * place) % 31)).await;
                    fake.fill(&tag, units);
                }
            });
        }
        tags.extend(new);
        sleep(Duration::from_millis(1)).await;
    }
}

async fn until_all_hold(desk: &Desk, units: i64) {
    let hold = async {
        loop {
            let book = desk.book().await;
            let held = book.held.iter().filter(|row| row.units == units);
            if held.count() == FOLLOWERS.len() && book.waiting.is_empty() {
                return;
            }
            sleep(Duration::from_millis(5)).await;
        }
    };
    in_time(hold).await;
}

fn sold(desk: &Desk, follower: &str) -> i64 {
    let orders = desk.orders_of(follower).into_iter();
    let sells = orders.filter(|row| row.side == Side::Sell);
    sells.map(|row| row.filled).sum()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_exit_that_fills_in_parts_sells_no_more_than_its_units() {
    let mut desk = Desk::new("exits_live", &FOLLOWERS).await;
    with_real_time(&mut desk);
    let stop = CancellationToken::new();
    follow_feed(&desk, &stop);
    let bought = desk.lead("first", Side::Buy, 300).await;
    desk.send(&bought).await;
    until_all_hold(&desk, 300).await;

    for round in 1..=ROUNDS {
        // Two parts and three in turn.
        let (first, rest) = match round % 2 {
            0 => (75, vec![75]),
            _ => (50, vec![50, 50]),
        };
        for _ in FOLLOWERS {
            desk.fake().script(Behaviour::FillPart(first));
        }
        let exits = desk.lead(&format!("s{round}"), Side::Sell, 150).await;
        assert_eq!(exits.len(), FOLLOWERS.len());
        let filling = tokio::spawn(fill_in_parts(desk.world.fake.clone(), rest, round));
        let ended = in_time(run_copies(&desk.ctx, &exits)).await;
        filling.abort();

        for exit in &ended {
            let is = (exit.state, exit.units, exit.filled_units);
            assert_eq!(is, (CopyState::Copied, 150, 150), "round {round}");
            let sold = sold(&desk, &exit.follower.0);
            assert_eq!(sold, 150 * round as i64, "round {round}, {exit:?}");
        }
        desk.fake().clear_script();
        let bought = desk.lead(&format!("b{round}"), Side::Buy, 150).await;
        desk.send(&bought).await;
        until_all_hold(&desk, 300).await;
    }
    let requests = desk.requests_to("POST", "/v1/positions/exit").len();
    assert_eq!(requests, ROUNDS as usize * FOLLOWERS.len());
    stop.cancel();
}
