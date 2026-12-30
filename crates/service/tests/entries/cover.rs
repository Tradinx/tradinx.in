//! A sold option is not sent when the follower did not get the bought one.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tradinx::run::entries::{send_entries, take_orders};
use tradinx::run::Ctx;
use tradinx_core::{Copy, CopyState, LeadOrder, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::desk::*;

const EXPIRY: &str = "2027-01-28";

/// The lead buys the call `SMALL` and sells the call `INSTRUMENT`.
async fn desk(name: &str, expiry: &str) -> Desk {
    desk_of(name, expiry, &["F1"]).await
}

async fn desk_of(name: &str, expiry: &str, followers: &[&str]) -> Desk {
    let desk = Desk::new(name, followers).await;
    for (id, expiry) in [(SMALL, EXPIRY), (INSTRUMENT, expiry)] {
        desk.fake().change_instrument(id, |found| {
            found.underlying_symbol = Some("X".into());
            found.option_type = Some("CE".into());
            found.expiry = Some(expiry.into());
        });
    }
    desk
}

async fn bought(desk: &Desk) -> Vec<Copy> {
    let order = LeadOrder {
        key: key(SMALL),
        lot_size: 50,
        ..lead_order("1", Side::Buy, 100)
    };
    desk.step(&order).await.copies
}

/// The follower is refused all of what the lead buys.
async fn refused(desk: &Desk) {
    let code = "invalid_request";
    desk.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    let copies = bought(desk).await;
    assert_eq!(states(&desk.send(&copies).await), [CopyState::Rejected]);
}

fn end(copies: &[Copy]) -> (CopyState, Option<SkipReason>) {
    (copies[0].state, copies[0].reason)
}

#[tokio::test]
async fn a_sold_option_is_left_out_after_the_bought_one_was_refused() {
    for (name, expiry, expected) in [
        (
            "cover_missed",
            EXPIRY,
            (CopyState::Skipped, Some(SkipReason::CoverMissed)),
        ),
        ("cover_other", "2027-02-25", (CopyState::Sent, None)),
    ] {
        let mut desk = desk(name, expiry).await;
        refused(&desk).await;
        // The book has it, and what is known of the contracts is read again.
        desk.restart();
        desk.snapshot("F1").await;

        let copies = desk.lead("2", Side::Sell, 75).await;
        let sent = desk.send(&copies).await;

        assert_eq!(end(&sent), expected, "{name}");
    }
}

/// It was given while the bought one was still on its way.
#[tokio::test]
async fn it_is_looked_at_just_before_it_is_sent() {
    let desk = desk("cover_meanwhile", EXPIRY).await;
    let first = bought(&desk).await;
    let second = desk.lead("2", Side::Sell, 75).await;
    let code = "invalid_request";
    desk.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    desk.send(&first).await;

    let sent = desk.send(&second).await;

    let expected = (CopyState::Skipped, Some(SkipReason::CoverMissed));
    assert_eq!(end(&sent), expected);
    assert_eq!(desk.orders_of("F1").len(), 0);
    assert_eq!(desk.waiting().await, 0);
}

#[tokio::test]
async fn one_that_nobody_knows_is_left_out_too() {
    let mut desk = desk("cover_unknown", EXPIRY).await;
    refused(&desk).await;
    desk.restart();
    desk.snapshot("F1").await;
    let copies = desk.lead("2", Side::Sell, 75).await;
    let code = "instrument_not_found";
    desk.fake()
        .script(Behaviour::RefuseReads { code, times: 99 });

    let sent = desk.send(&copies).await;

    let expected = (CopyState::Skipped, Some(SkipReason::CoverMissed));
    assert_eq!(end(&sent), expected);
}

/// Entries, and who sends them.
type Work = (Ctx, Vec<Copy>);

/// While somebody waits for the first time, `bought` is sent, and the feed tells of
/// it. Before that everything of F2 must be at the broker.
fn send_meanwhile(desk: &mut Desk, bought: Vec<Copy>, of_f2: usize) {
    let slot: Arc<Mutex<Option<Work>>> = Arc::default();
    let (taken, fake) = (slot.clone(), desk.world.fake.clone());
    desk.on_pause(move || {
        let (work, fake) = (taken.lock().unwrap().take(), fake.clone());
        async move {
            let Some((ctx, copies)) = work else { return };
            let orders = |name: &str| {
                let orders = fake.orders().into_iter();
                orders.filter(|row| row.account == name).count()
            };
            while orders("F2") < of_f2 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            send_entries(&ctx, &copies).await;
            let rows: Vec<_> = serde_json::from_str(&fake.order_rows("F1")).unwrap();
            take_orders(&ctx, &account("F1"), &rows, true).await;
        }
    });
    *slot.lock().unwrap() = Some((desk.ctx.clone(), bought));
}

/// The usual case: the lead places both within a second.
#[tokio::test]
async fn it_waits_for_the_bought_one_and_goes_when_that_has_filled() {
    let mut desk = desk("cover_waits", EXPIRY).await;
    let first = bought(&desk).await;
    let second = desk.lead("2", Side::Sell, 75).await;
    send_meanwhile(&mut desk, first, 0);

    let sent = desk.send(&second).await;

    assert_eq!(end(&sent), (CopyState::Sent, None));
    let sides: Vec<_> = desk.orders_of("F1").iter().map(|row| row.side).collect();
    assert_eq!(sides, [Side::Buy, Side::Sell]);
    // The limit is the one from the fill.
    assert_eq!(sent[0].kind, second[0].kind);
}

#[tokio::test]
async fn it_is_left_out_when_the_bought_one_is_refused_meanwhile() {
    let mut desk = desk("cover_waits_refused", EXPIRY).await;
    let first = bought(&desk).await;
    let second = desk.lead("2", Side::Sell, 75).await;
    let code = "invalid_request";
    desk.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    send_meanwhile(&mut desk, first, 0);

    let sent = desk.send(&second).await;

    let expected = (CopyState::Skipped, Some(SkipReason::CoverMissed));
    assert_eq!(end(&sent), expected);
    assert!(desk.orders_of("F1").is_empty());
}

/// Nobody sends the bought one.
#[tokio::test]
async fn it_waits_no_longer_than_the_longest_delay() {
    let desk = desk("cover_waits_long", EXPIRY).await;
    bought(&desk).await;
    let second = desk.lead("2", Side::Sell, 75).await;
    let began = desk.ctx.clock.now();

    let sent = desk.send(&second).await;

    let expected = (CopyState::Skipped, Some(SkipReason::CoverMissed));
    assert_eq!(end(&sent), expected);
    let took = (desk.ctx.clock.now() - began).num_seconds();
    assert!((8..=11).contains(&took), "{took}");
    assert_eq!(desk.fake().placed(), 0);
}

#[tokio::test]
async fn no_other_follower_waits_with_it() {
    let mut desk = desk_of("cover_waits_alone", EXPIRY, &["F1", "F2"]).await;
    let (of_f1, of_f2): (Vec<Copy>, Vec<Copy>) = bought(&desk)
        .await
        .into_iter()
        .partition(|copy| copy.follower == account("F1"));
    desk.send(&of_f2).await;
    desk.snapshot("F2").await;
    let second = desk.lead("2", Side::Sell, 75).await;
    send_meanwhile(&mut desk, of_f1, 2);

    let sent = tokio::time::timeout(Duration::from_secs(20), desk.send(&second)).await;

    let sent = sent.expect("F2 waited for F1");
    assert_eq!(states(&sent), [CopyState::Sent; 2]);
}

#[tokio::test]
async fn nothing_else_waits() {
    let desk = desk("cover_no_wait", "2027-02-25").await;
    bought(&desk).await;
    let second = desk.lead("2", Side::Sell, 75).await;
    let began = desk.ctx.clock.now();

    let sent = desk.send(&second).await;

    assert_eq!(end(&sent), (CopyState::Sent, None));
    assert_eq!(desk.ctx.clock.now(), began);
}

/// Not even for the answer what the bought option is.
#[tokio::test]
async fn what_is_no_option_does_not_wait() {
    let mut desk = desk("cover_no_option", EXPIRY).await;
    desk.parts.timings.market_wait = Duration::from_secs(60);
    desk.restart();
    desk.snapshot("F1").await;
    desk.fake().change_instrument(INSTRUMENT, |found| {
        found.option_type = None;
        found.expiry = None;
    });
    // It is known from now on what this one is.
    desk.send(&desk.lead("0", Side::Sell, 75).await).await;
    desk.snapshot("F1").await;
    let gate = Gate::new();
    desk.fake().script(Behaviour::HoldRead(gate.clone()));
    bought(&desk).await;
    let sold = desk.lead("2", Side::Sell, 75).await;

    let sent = tokio::time::timeout(Duration::from_secs(5), desk.send(&sold)).await;

    assert_eq!(end(&sent.expect("it waited")), (CopyState::Sent, None));
    gate.open();
}
