//! What the account really holds, before and after an exit is sent.

use tradinx::alerts::AlertKind;
use tradinx_core::{CopyState, Side, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::room::*;

/// Cirrus knows it before the feed does.
#[tokio::test]
async fn already_flat_clears_what_is_held() {
    let mut room = Room::holding("flat_at_cirrus", &["F1"], 75).await;
    room.fake().lag_positions("F1");
    room.by_hand("F1", Side::Sell, 75);

    let exit = room.sell("2", 75).await.remove(0);

    assert_eq!(room.exits().len(), 1);
    assert_eq!(end(&exit), (CopyState::Skipped, 75, 0));
    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    let held = room.desk.book().await.held.remove(0);
    assert_eq!((held.units, held.shares.len()), (0, 0));
    assert_eq!(room.desk.told(), []);
    assert!(room.alerts().await.is_empty());
}

#[tokio::test]
async fn a_flat_position_sends_nothing() {
    let room = Room::holding("flat_on_feed", &["F1"], 75).await;
    room.by_hand("F1", Side::Sell, 75);
    room.tell().await;
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    assert_eq!((room.exits().len(), room.refreshes()), (0, 0));
    assert_eq!(room.desk.held("F1").await, 0);
}

#[tokio::test]
async fn a_turned_position_sends_nothing() {
    let mut room = Room::holding("turned", &["F1"], 75).await;
    room.by_hand("F1", Side::Sell, 150);
    room.tell().await;

    let exit = room.sell("2", 75).await.remove(0);

    assert_eq!((room.exits().len(), room.refreshes()), (0, 0));
    assert_eq!(room.position("F1"), -75, "it is the user's own");
    assert_eq!(end(&exit), (CopyState::Skipped, 75, 0));
    assert_eq!(exit.reason, Some(SkipReason::PositionTurned));
    let told = [(exit.id, AlertKind::PositionTurned)];
    assert_eq!(room.desk.told(), told);
    let held = room.desk.book().await.held.remove(0);
    assert_eq!(held.units, 0);
    assert_eq!(held.realised_today, 0.into(), "no price is known");
}

/// The feed has said nothing about positions since the entry filled.
#[tokio::test]
async fn an_old_position_is_read_again_before_it_counts() {
    let room = Room::new("old_flat", &["F1"]).await;
    // Flat, from before the entry.
    room.fake().lag_positions("F1");
    room.tell().await;
    room.desk.sent(75).await;
    room.desk.snapshot("F1").await;
    assert_eq!(room.desk.held("F1").await, 75);

    let exit = room.sell("2", 75).await.remove(0);

    assert_eq!((room.refreshes(), room.exits().len()), (1, 1));
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!(room.position("F1"), 0);
}

#[tokio::test]
async fn a_position_that_stays_old_is_not_trusted() {
    let room = Room::new("stays_old", &["F1"]).await;
    room.tell().await;
    room.desk.sent(75).await;
    room.desk.snapshot("F1").await;
    room.lose_feed(true);

    let exit = room.sell("2", 75).await.remove(0);

    // Six tries, each with one refresh, and nothing was sent.
    assert_eq!((room.refreshes(), room.exits().len()), (6, 0));
    assert_eq!(end(&exit), (CopyState::Rejected, 75, 0));
    assert_eq!(room.desk.held("F1").await, 75);
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitNeeded]);
}

/// It costs time that an exit does not have.
#[tokio::test]
async fn a_position_on_the_right_side_is_never_waited_for() {
    let room = Room::holding("right_side", &["F1"], 75).await;
    room.lose_feed(true);
    let more = room.desk.lead("2", Side::Buy, 75).await;
    room.desk.send(&more).await;
    room.desk.snapshot("F1").await;
    room.fake().script(Behaviour::RestUnfilled);
    room.after(4, |fake| {
        let tag = fake.orders().last().unwrap().order_tag.clone();
        fake.fill(&tag, 150);
    });
    let exit = room.sell("3", 150).await.remove(0);
    // The feed knew of 75 only. Older than the last fill, so it is no limit.
    assert_eq!(asked_units(&room.exits()), [150]);
    assert_eq!(room.refreshes(), 0);
    assert_eq!(end(&exit), (CopyState::Copied, 150, 150));
}

#[tokio::test]
async fn never_more_than_the_account_holds() {
    let room = Room::holding("less", &["F1"], 225).await;
    room.by_hand("F1", Side::Sell, 150);
    room.tell().await;
    let exit = room.sell("2", 225).await.remove(0);
    assert_eq!(asked_units(&room.exits()), [75]);
    assert_eq!(end(&exit), (CopyState::PartlyCopied, 225, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
}

/// The user holds more units of the same instrument than were copied.
#[tokio::test]
async fn never_more_than_was_copied() {
    let room = Room::holding("more", &["F1"], 75).await;
    room.by_hand("F1", Side::Buy, 150);
    room.tell().await;
    room.sell("2", 75).await;
    assert_eq!(asked_units(&room.exits()), [75]);
    assert_eq!(room.position("F1"), 150);
}

/// The position turned, and neither the feed nor Cirrus had told it yet.
#[tokio::test]
async fn an_exit_that_reached_the_other_side_is_told_and_not_repeated() {
    let mut room = Room::holding("reached_other", &["F1"], 75).await;
    room.fake().lag_positions("F1");
    room.by_hand("F1", Side::Sell, 225);
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(room.exits().len(), 1);
    assert_eq!(exit.reason, Some(SkipReason::PositionTurned));
    assert_eq!(room.desk.held("F1").await, 0);
    let told = [(exit.id, AlertKind::PositionTurned)];
    assert_eq!(room.desk.told(), told);
    let text = room.alerts().await.remove(0).alert.text;
    assert!(text.contains("may have closed units"), "{text}");
}
