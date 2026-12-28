//! What shows that a lost exit was never placed, and what follows when that was
//! wrong.

use tradinx::alerts::AlertKind;
use tradinx_core::{Copy, CopyState, OrderState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeInstrument, Gate, Settlement};

use crate::desk::*;
use crate::endings::turned_on_again;
use crate::lost::{never_placed, with_own_units, FORGOTTEN};
use crate::room::*;

/// The units that nobody knows the end of.
async fn in_doubt(room: &Room) -> i64 {
    let book = room.desk.book().await;
    book.in_doubt.iter().map(|row| row.units).sum()
}

/// The exit has filled, and Cirrus does not know it.
#[tokio::test]
async fn an_old_order_book_does_not_show_that_nothing_was_placed() {
    let (room, first) = with_own_units("old_list", Behaviour::PlaceUnseen).await;
    room.fake().stop_order_reads("F1", true);

    room.desk.pass(FORGOTTEN).await;
    for _ in 0..3 {
        room.follow_for(10).await;
        room.desk.pass(20).await;
    }

    assert_eq!(room.sold("F1"), 75);
    let lost = room.desk.copy(&first.id).await;
    assert_eq!(end(&lost), (CopyState::Unknown, 75, 0));
    assert_eq!(in_doubt(&room).await, 75);
    let text = room.text_of(AlertKind::UnknownResult).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");

    room.fake().stop_order_reads("F1", false);
    let found = room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;

    assert_eq!(end(&found), (CopyState::Copied, 75, 75));
    assert_eq!((room.sold("F1"), room.position("F1")), (75, 225));
    assert_eq!((room.desk.held("F1").await, in_doubt(&room).await), (75, 0));
    assert!(room.alerts().await.is_empty());
}

/// This read ends half a minute after the ten, so it can have begun before.
#[tokio::test]
async fn an_order_book_from_too_early_settles_nothing() {
    let (room, first) = with_own_units("read_early", Behaviour::PlaceUnseen).await;
    room.fake().leave_out_orders();
    // It was given up after 5 minutes.
    room.desk.pass(5 * 60 + 30).await;
    room.refresh("F1").await;
    room.fake().stop_order_reads("F1", true);
    room.desk.pass(5 * 60).await;
    room.follow_for(10).await;
    let lost = room.desk.copy(&first.id).await;
    assert_eq!((lost.state, room.sold("F1")), (CopyState::Unknown, 75));
}

/// The order book of the broker was behind as well. The units were exited anew,
/// so what the lost order closed belongs to the user or to the lead's rest.
#[tokio::test]
async fn an_order_that_shows_up_after_all_is_counted_and_told() {
    let (room, first) = with_own_units("after_all", Behaviour::PlaceUnseen).await;
    room.fake().leave_out_orders();
    room.sell("3", 75).await;
    room.desk.pass(FORGOTTEN).await;
    let settled = room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;
    assert_eq!(end(&settled), (CopyState::Rejected, 75, 0));
    assert_eq!((room.sold("F1"), room.desk.held("F1").await), (225, 0));
    assert!(room.alerts().await.is_empty());

    room.fake().show_orders();
    room.tell().await;
    room.follow_for(3).await;

    let found = room.desk.copy(&first.id).await;
    assert_eq!(end(&found), (CopyState::Copied, 75, 75));
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
    assert_eq!((room.sold("F1"), room.position("F1")), (225, 75));
    // Nothing more comes of it.
    room.follow_for(3).await;
    assert_eq!(room.alerts().await[0].count, 1);
}

/// The lead still holds 75, so these were copied, and still too many.
#[tokio::test]
async fn an_order_that_closes_units_of_the_lead_after_all_is_told() {
    let (room, first) = with_own_units("after_all_held", Behaviour::PlaceUnseen).await;
    room.fake().leave_out_orders();
    room.desk.pass(FORGOTTEN).await;
    room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;
    assert_eq!((room.sold("F1"), room.desk.held("F1").await), (150, 75));

    room.fake().show_orders();
    room.tell().await;
    room.follow_for(3).await;

    assert_eq!(room.desk.held("F1").await, 0);
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
}

/// An order that somebody else explains is not taken for the lost one.
#[tokio::test]
async fn later_exits_are_not_taken_for_one_that_was_settled() {
    let (room, first) = with_own_units("not_later", never_placed()).await;
    room.desk.pass(FORGOTTEN).await;
    room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;
    let more = room.desk.lead("3", Side::Buy, 75).await;
    room.run(&more).await;
    room.tell().await;
    room.exit_unseen("other", 75).await;
    room.tell().await;
    room.follow_for(3).await;
    let first = room.desk.copy(&first.id).await;
    assert_eq!(end(&first), (CopyState::Rejected, 75, 0));
    assert!(room.alerts().await.is_empty());
}

/// The broker made two orders of it, and they show up one after the other.
#[tokio::test]
async fn all_orders_that_show_up_after_all_are_counted() {
    let room = Room::holding("after_all_parts", &["F1"], 150).await;
    room.by_hand("F1", Side::Buy, 300);
    room.tell().await;
    room.fake().add_instrument(FakeInstrument {
        freeze_qty: Some(75),
        ..FakeInstrument::new(INSTRUMENT, LOT, PRICE)
    });
    room.fake().script(Behaviour::PlaceUnseen);
    room.fake().leave_out_orders();
    let first = room.sell("2", 150).await.remove(0);
    room.desk.pass(FORGOTTEN).await;
    let settled = room.follow_until_known(&first.id).await;
    assert_eq!(end(&settled), (CopyState::Rejected, 150, 0));
    room.follow_to_the_end().await;

    for (filled, state) in [(75, CopyState::PartlyCopied), (150, CopyState::Copied)] {
        room.fake().show_one_order();
        room.tell().await;
        room.follow_for(3).await;
        let found = room.desk.copy(&first.id).await;
        assert_eq!(end(&found), (state, 150, filled));
        let text = room.text_of(AlertKind::ExitedTooMuch).await;
        assert!(text.contains(&format!(" {filled} units of I1")), "{text}");
    }
}

/// The order book was read since, but it does not reach us at first. Then it
/// does, and nobody has to ask for a new read.
#[tokio::test]
async fn only_an_order_book_that_arrives_settles_anything() {
    let (room, first) = with_own_units("arrives", never_placed()).await;
    room.desk.pass(FORGOTTEN).await;
    room.refresh("F1").await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldRead(gate.clone()));
    room.follow().await;
    gate.reached().await;
    let code = "service_unavailable";
    room.fake()
        .script(Behaviour::RefuseReads { code, times: 1 });
    gate.open();
    room.follow_for(5).await;
    let lost = room.desk.copy(&first.id).await;
    assert_eq!((lost.state, room.sold("F1")), (CopyState::Unknown, 0));

    room.desk.pass(20).await;
    let settled = room.follow_until_known(&first.id).await;
    assert_eq!(settled.state, CopyState::Rejected);
    assert_eq!(room.refreshes(), 1, "only the one of this test");
}

/// The setup was turned on again meanwhile, and its new book does not know the
/// units that were never exited.
#[tokio::test]
async fn units_of_an_earlier_book_that_were_never_exited_are_told() {
    let room = Room::holding("settled_behind", &["F1"], 75).await;
    room.fake().script(never_placed());
    let first = room.sell("2", 75).await.remove(0);
    room.fake().clear_script();
    turned_on_again(&room, 75).await;
    room.desk.pass(FORGOTTEN).await;
    let settled = room.follow_until_known(&first.id).await;
    assert_eq!(end(&settled), (CopyState::Rejected, 75, 0));
    assert_eq!(room.alert_kinds().await, [AlertKind::LeftBehind]);
    let text = room.text_of(AlertKind::LeftBehind).await;
    assert!(text.contains(" 75 units of I1 in account F1"), "{text}");
}

/// Cirrus answered the exit with the tag of its order, and nobody knows what the
/// broker did with it. Gives the tag.
pub async fn answered_with_a_tag(name: &str) -> (Room, Copy, String) {
    let state = OrderState::Submitted;
    let (room, lost) = with_own_units(name, Behaviour::UnknownSlice { state }).await;
    let tag = room.sells("F1").pop().unwrap().order_tag;
    (room, lost, tag)
}

/// The feed has said that the order waits at the broker. The order book that is
/// read later does not have it.
#[tokio::test]
async fn an_order_that_is_known_to_be_open_is_not_taken_for_never_placed() {
    let (room, lost, tag) = answered_with_a_tag("known_open").await;
    room.fake().settle(&tag, Settlement::Resting);
    room.tell().await;
    room.fake().leave_out_order(&tag);

    room.desk.pass(FORGOTTEN).await;
    for _ in 0..3 {
        room.follow_for(10).await;
        room.desk.pass(20).await;
    }

    assert_eq!(room.exits().len(), 1, "its units are not sold again");
    let known = room.desk.copy(&lost.id).await;
    assert_eq!(end(&known), (CopyState::Unknown, 75, 0));
    room.fake().fill(&tag, 75);
    room.fake().show_orders();
    room.tell().await;
    let found = room.follow_until_known(&lost.id).await;
    assert_eq!(end(&found), (CopyState::Copied, 75, 75));
    assert_eq!((room.sold("F1"), room.desk.held("F1").await), (75, 75));
    assert!(room.alerts().await.is_empty());
}

/// Cirrus lists the order later without the name of the app. The feed does not
/// take it for one of ours then, but the exit knows its tag.
#[tokio::test]
async fn an_order_that_has_lost_its_app_is_not_taken_for_never_placed() {
    let (room, lost, tag) = answered_with_a_tag("no_app").await;
    room.fake().leave_out_order(&tag);
    room.tell().await;
    room.fake().settle(&tag, Settlement::Filled);
    room.fake().forget_app(&tag);
    room.fake().show_orders();

    room.desk.pass(FORGOTTEN).await;
    for _ in 0..3 {
        room.follow_for(10).await;
        room.desk.pass(20).await;
    }

    assert_eq!(room.exits().len(), 1, "its units are not sold again");
    assert_eq!(room.position("F1"), 225);
    let known = room.desk.copy(&lost.id).await;
    assert_eq!(known.state, CopyState::Unknown);
}
