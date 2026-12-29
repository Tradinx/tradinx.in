//! A sold option is not sent when the follower did not get the bought one.

use tradinx_core::{Copy, CopyState, LeadOrder, Side, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::desk::*;

const EXPIRY: &str = "2027-01-28";

/// The lead buys the call `SMALL` and sells the call `INSTRUMENT`.
async fn desk(name: &str, expiry: &str) -> Desk {
    let desk = Desk::new(name, &["F1"]).await;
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
