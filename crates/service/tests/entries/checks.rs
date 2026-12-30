//! What is looked at again just before an entry is sent.

use tradinx_core::{CopyState, FollowerState, LeadOrder, SetupState, Side, SkipReason};

use crate::desk::*;

/// The state of each copy, with its reason.
async fn assert_only_the_second_is_sent(
    desk: &Desk,
    reason: SkipReason,
    sent: Vec<tradinx_core::Copy>,
) {
    assert_eq!(states(&sent), [CopyState::Skipped, CopyState::Sent]);
    assert_eq!(sent[0].reason, Some(reason));
    assert_eq!(sent[0], desk.copy(&sent[0].id).await);
    assert_eq!(desk.waiting().await, 1, "a skipped entry has ended");
    assert!(desk.orders_of("F1").is_empty());
    assert_eq!(desk.orders_of("F2").len(), 1);
}

#[tokio::test]
async fn a_follower_that_was_stopped_or_paused_meanwhile_is_left_out() {
    let paused = FollowerState::Paused { until: None };
    for (name, state, reason) in [
        (
            "stopped",
            FollowerState::Stopped,
            SkipReason::FollowerStopped,
        ),
        ("paused", paused, SkipReason::FollowerPaused),
    ] {
        let desk = Desk::new(name, &["F1", "F2"]).await;
        let copies = desk.buy(75).await;
        desk.change_setup(|setup| setup.followers[0].state = state)
            .await;
        let sent = desk.send(&copies).await;
        assert_only_the_second_is_sent(&desk, reason, sent).await;
    }
}

#[tokio::test]
async fn nothing_is_sent_for_a_setup_that_is_off() {
    let desk = Desk::new("off", &["F1", "F2"]).await;
    let copies = desk.buy(75).await;
    desk.change_setup(|setup| setup.state = SetupState::Off)
        .await;
    let sent = desk.send(&copies).await;
    assert_eq!(states(&sent), [CopyState::Skipped; 2]);
    assert_eq!(sent[0].reason, Some(SkipReason::SetupPaused));
    assert_eq!((desk.requests().len(), desk.waiting().await), (0, 0));
}

/// Its exit did not fill, so the entry would only close what it holds.
#[tokio::test]
async fn a_follower_that_still_holds_the_other_side_is_left_out() {
    let desk = Desk::new("other_side", &["F1", "F2"]).await;
    let copies = desk.buy(75).await;
    // F2 never got in.
    desk.send(&copies[..1]).await;
    desk.snapshot("F1").await;
    assert_eq!(desk.held("F1").await, 75);

    // The lead turns from long to short.
    let copies = desk.lead("2", Side::Sell, 150).await;
    let entries: Vec<_> = copies.into_iter().filter(|copy| copy.units > 0).collect();
    let sent = desk.send(&entries).await;

    assert_eq!(states(&sent), [CopyState::Skipped, CopyState::Sent]);
    assert_eq!(sent[0].reason, Some(SkipReason::HoldsOtherSide));
}

#[tokio::test]
async fn an_entry_above_the_maximum_is_left_out() {
    let desk = Desk::new("maximum", &["F1", "F2"]).await;
    let copies = desk.buy(150).await;
    desk.change_setup(|setup| setup.followers[0].max_lots = Some(1))
        .await;
    let sent = desk.send(&copies).await;
    assert_only_the_second_is_sent(&desk, SkipReason::MaxLots, sent).await;
}

/// 10 seconds after the lead's fill is still in time, one more is not.
#[tokio::test]
async fn an_entry_that_is_too_late_is_left_out() {
    let desk = Desk::new("too_late", &["F1", "F2"]).await;
    desk.change_setup(|setup| setup.followers[1].max_delay_secs = Some(11))
        .await;
    let copies = desk.buy(75).await;
    desk.world.time.pass(11);
    let sent = desk.send(&copies).await;
    assert_only_the_second_is_sent(&desk, SkipReason::TooLate, sent).await;
}

#[tokio::test]
async fn after_closing_only_commodities_are_sent() {
    let mut desk = Desk::new("closed", &["F1"]).await;
    // From 10:30 to 15:29:55, in India.
    desk.jump(5 * 3600 - 5).await;
    let before = desk.buy(75).await;
    assert_eq!(states(&desk.send(&before).await), [CopyState::Sent]);
    let stock = desk.lead("2", Side::Buy, 75).await;
    let copper = LeadOrder {
        key: key(COPPER),
        ..lead_order("3", Side::Buy, 75)
    };
    let copper = desk.step(&copper).await.copies;
    desk.pass(6).await;

    let sent = desk.send(&[stock, copper].concat()).await;

    assert_eq!(states(&sent), [CopyState::Skipped, CopyState::Sent]);
    assert_eq!(sent[0].reason, Some(SkipReason::MarketClosed));
    assert_eq!(desk.orders_of("F1").len(), 2);
}

/// The setup was turned off and on again. The new book knows nothing of the
/// entry, and the lead may be out by now.
#[tokio::test]
async fn an_entry_of_an_older_book_is_not_sent() {
    let desk = Desk::new("older_book", &["F1"]).await;
    let copies = desk.buy(75).await;
    let version = desk.book().await.version;
    let orders = [lead_order("1", Side::Buy, 75)];
    let fresh = tradinx_core::Book::begin("S1", &orders, &[(key(INSTRUMENT), 75)]);
    let setup = desk.setup().await;
    let store = &desk.ctx.store;
    let begun = store.create_book(
        &desk.lease,
        crate::world::USER,
        &setup,
        Some(version),
        &fresh,
    );
    begun.await.unwrap();

    let sent = desk.send(&copies).await;

    assert_eq!(states(&sent), [CopyState::Skipped]);
    assert_eq!(desk.requests().len(), 0);
}
