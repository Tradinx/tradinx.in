//! What the account really holds, before and after an exit is sent.

use tradinx::alerts::AlertKind;
use tradinx_core::{CopyState, Side, SkipReason};
use tradinx_fake_cirrus::Behaviour;

use crate::room::*;

/// Whatever the feed says, only Cirrus knows that nothing is there.
#[tokio::test]
async fn already_flat_clears_what_is_held() {
    for (name, is_lagging) in [("flat_at_cirrus", true), ("flat_on_feed", false)] {
        let mut room = Room::holding(name, &["F1"], 75).await;
        if is_lagging {
            room.fake().lag_positions("F1");
        }
        room.desk.pass(6).await;
        room.by_hand("F1", Side::Sell, 75);
        room.tell().await;

        let exit = room.sell("2", 75).await.remove(0);

        // The positions are read once more, because the units can be there under
        // another product.
        assert_eq!((room.exits().len(), room.refreshes()), (1, 2));
        assert_eq!(end(&exit), (CopyState::Skipped, 75, 0));
        assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
        let held = room.desk.book().await.held.remove(0);
        assert_eq!((held.units, held.shares.len()), (0, 0));
        // An order of the user has closed them, and has come with the order book.
        assert_eq!(room.desk.told(), [(exit.id, AlertKind::ClosedElsewhere)]);
        assert!(room.alerts().await.is_empty());
        let [(kind, text)] = <[_; 1]>::try_from(room.gone().await).unwrap();
        assert_eq!(kind, AlertKind::ClosedElsewhere);
        assert!(text.contains("75 units of I1 in account F1"), "{text}");
    }
}

/// The position that Cirrus has is from long after the last fill, or from right
/// after it. Then a new one is asked for each second, until one is from two seconds
/// after it.
#[tokio::test]
async fn a_turned_position_sends_nothing() {
    for (name, passed, refreshes) in [("turned", 10, 0), ("turned_young", 0, 2)] {
        let mut room = Room::holding(name, &["F1"], 75).await;
        room.desk.pass(passed).await;
        room.by_hand("F1", Side::Sell, 150);
        room.tell().await;

        let exit = room.sell("2", 75).await.remove(0);

        assert_eq!((room.exits().len(), room.refreshes()), (0, refreshes));
        assert_eq!(room.position("F1"), -75, "it is the user's own");
        assert_eq!(end(&exit), (CopyState::Skipped, 75, 0));
        assert_eq!(exit.reason, Some(SkipReason::PositionTurned));
        let told = [(exit.id, AlertKind::PositionTurned)];
        assert_eq!(room.desk.told(), told);
        let held = room.desk.book().await.held.remove(0);
        assert_eq!(held.units, 0);
        assert_eq!(held.realised_today, 0.into(), "no price is known");
    }
}

/// The feed has said nothing about positions since the entry filled.
#[tokio::test]
async fn an_exit_never_waits_for_a_position_that_looks_flat() {
    let room = Room::new("old_flat", &["F1"]).await;
    // Flat, from before the entry.
    room.tell().await;
    room.desk.sent(75).await;
    room.desk.snapshot("F1").await;
    room.silence_feed();
    let began = room.desk.ctx.clock.steady();

    let exit = room.sell("2", 75).await.remove(0);

    assert_eq!((room.refreshes(), room.exits().len()), (0, 1));
    let sent_after = room.desk.ctx.clock.steady() - began;
    assert!(sent_after.as_secs() < 5, "{sent_after:?}");
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!(room.position("F1"), 0);
}

/// It costs time that an exit does not have.
#[tokio::test]
async fn a_position_on_the_right_side_is_never_waited_for() {
    let room = Room::holding("right_side", &["F1"], 75).await;
    room.silence_feed();
    let more = room.desk.lead("2", Side::Buy, 75).await;
    room.desk.send(&more).await;
    room.desk.snapshot("F1").await;
    room.fake().script(Behaviour::RestUnfilled);
    room.after(4, |fake| {
        let tag = fake.orders().last().unwrap().order_tag.clone();
        fake.fill(&tag, 150);
    });
    let exit = room.sell("3", 150).await.remove(0);
    // The feed knew of 75 only.
    assert_eq!(asked_units(&room.exits()), [150]);
    assert_eq!(room.refreshes(), 0);
    assert_eq!(end(&exit), (CopyState::Copied, 150, 150));
}

/// Cirrus knows how much there is, and closes no more.
#[tokio::test]
async fn never_more_than_the_account_holds() {
    let room = Room::holding("less", &["F1"], 225).await;
    room.desk.pass(6).await;
    room.by_hand("F1", Side::Sell, 150);
    room.tell().await;
    let exit = room.sell("2", 225).await.remove(0);
    assert_eq!(asked_units(&room.exits())[0], 225);
    assert_eq!(room.sold("F1"), 75);
    assert_eq!(end(&exit), (CopyState::PartlyCopied, 225, 75));
    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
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
