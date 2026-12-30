//! Asking Cirrus on which market an instrument is. It must never hold up an
//! entry for which the answer does not matter.

use std::time::Duration;

use tokio::time::timeout;
use tradinx_core::{Copy, CopyState, LeadOrder, Side};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::desk::*;
use crate::markets::{instrument, until};

/// Far longer than it takes when nothing is held.
const LONGEST_WAIT: Duration = Duration::from_secs(10);
/// How long an entry waits for a market here.
const MARKET_WAIT: Duration = Duration::from_millis(100);

/// `seconds` after 10:30, with an instrument that is traded until 15:45.
async fn desk_at(name: &str, seconds: u64, market_wait: Duration) -> Desk {
    let mut desk = Desk::new(name, &["F1", "F2"]).await;
    let contract = instrument(INSTRUMENT, "NSE", "OPTIDX", "NIFTY");
    desk.fake().add_instrument(contract);
    desk.parts.timings.market_wait = market_wait;
    desk.jump(seconds).await;
    desk
}

async fn three_orders(desk: &Desk) -> Vec<Copy> {
    let mut copies = Vec::new();
    for number in ["1", "2", "3"] {
        copies.extend(desk.lead(number, Side::Buy, 75).await);
    }
    copies
}

async fn send_in_time(desk: &Desk, copies: &[Copy]) -> Vec<Copy> {
    let sent = timeout(LONGEST_WAIT, desk.send(copies)).await;
    sent.expect("the entries do not wait for the market")
}

#[tokio::test]
async fn a_lookup_that_hangs_does_not_delay_entries_at_any_hour() {
    for (name, seconds) in [("lookup_hangs", 0), ("lookup_night", until(20, 30))] {
        let desk = desk_at(name, seconds, MARKET_WAIT).await;
        let copies = three_orders(&desk).await;
        let gate = Gate::new();
        desk.fake().script(Behaviour::HoldRead(gate.clone()));

        let sent = send_in_time(&desk, &copies).await;

        assert_eq!(states(&sent), [CopyState::Sent; 6], "{name}");
        assert_eq!((desk.requests().len(), desk.lookups()), (3, 1), "{name}");
        gate.open();
    }
}

#[tokio::test]
async fn a_lookup_that_took_too_long_is_still_remembered() {
    let desk = desk_at("lookup_goes_on", until(15, 29), MARKET_WAIT).await;
    let gate = Gate::new();
    desk.fake().script(Behaviour::HoldRead(gate.clone()));
    let copies = desk.buy(75).await;
    let sent = send_in_time(&desk, &copies).await;
    assert_eq!(states(&sent), [CopyState::Sent; 2]);

    gate.open();
    desk.pass(120).await;
    let copies = desk.lead("2", Side::Buy, 75).await;
    let sent = send_in_time(&desk, &copies).await;

    assert_eq!(states(&sent), [CopyState::Sent; 2]);
    assert_eq!(desk.lookups(), 1);
}

#[tokio::test]
async fn an_instrument_is_read_once_for_all_followers_and_fills() {
    let desk = desk_at("one_lookup", 0, LONGEST_WAIT).await;
    let sent = desk.send(&three_orders(&desk).await).await;
    desk.send(&desk.lead("4", Side::Buy, 75).await).await;
    assert_eq!(states(&sent), [CopyState::Sent; 6]);
    assert_eq!(desk.lookups(), 1);
}

/// Cirrus does not know the instrument, and takes its time to say so.
#[tokio::test]
async fn sends_that_wait_together_share_a_failure() {
    let desk = desk_at("shared_failure", 0, LONGEST_WAIT).await;
    let mut copies = Vec::new();
    for number in ["1", "2", "3"] {
        let order = LeadOrder {
            key: key("NOWHERE"),
            ..lead_order(number, Side::Buy, 75)
        };
        copies.extend(desk.step(&order).await.copies);
    }
    let gate = Gate::new();
    desk.fake().script(Behaviour::HoldRead(gate.clone()));

    let (sent, ()) = tokio::join!(send_in_time(&desk, &copies), async {
        gate.reached().await;
        gate.open();
    });

    assert_eq!(sent.len(), 6);
    assert_eq!(desk.lookups(), 1);
}

#[tokio::test]
async fn a_failure_is_remembered_for_5_seconds() {
    let desk = desk_at("failure_kept", 0, LONGEST_WAIT).await;
    let code = "instruments_unavailable";
    desk.fake()
        .script(Behaviour::RefuseReads { code, times: 1 });
    for (number, seconds, lookups) in [("1", 0, 1), ("2", 4, 1), ("3", 1, 2), ("4", 9, 2)] {
        desk.pass(seconds).await;
        let copies = desk.lead(number, Side::Buy, 75).await;
        let sent = desk.send(&copies).await;
        assert_eq!(states(&sent), [CopyState::Sent; 2]);
        assert_eq!(desk.lookups(), lookups, "order {number}");
    }
}
