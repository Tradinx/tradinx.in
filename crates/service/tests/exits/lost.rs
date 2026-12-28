//! Exits that Cirrus lost, while the user holds units of the same instrument
//! that were not copied.

use tradinx::alerts::AlertKind;
use tradinx_core::{Copy, CopyState, OrderState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeInstrument, Settlement};

use crate::desk::*;
use crate::room::*;
use crate::unseen;

/// By then Cirrus has forgotten the key, and an order book that is read shows
/// all that has come out of the request.
pub const FORGOTTEN: u64 = 11 * 60;

/// 150 copied units and 150 of the user's own. Nobody answers the exit of the
/// first 75.
pub async fn with_own_units(name: &str, lost: Behaviour) -> (Room, Copy) {
    let room = Room::holding(name, &["F1"], 150).await;
    room.by_hand("F1", Side::Buy, 150);
    room.tell().await;
    room.desk.pass(10).await;
    room.fake().script(lost);
    let first = room.sell("2", 75).await.remove(0);
    room.fake().clear_script();
    assert_eq!(end(&first), (CopyState::Unknown, 75, 0));
    (room, first)
}

pub fn never_placed() -> Behaviour {
    let code = "broker_outcome_unknown";
    Behaviour::RefuseTimes { code, times: 99 }
}

#[tokio::test]
async fn an_exit_that_shows_up_late_is_not_sold_a_second_time() {
    let (room, first) = with_own_units("lost_placed", Behaviour::PlaceUnseen).await;

    let second = room.sell("3", 75).await.remove(0);

    assert_eq!(end(&second), (CopyState::Copied, 75, 75));
    assert_eq!(room.sold("F1"), 150);
    let text = room.text_of(AlertKind::UnknownResult).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
    room.fake().show_orders();
    room.tell().await;
    let first = room.follow_until_known(&first.id).await;
    assert_eq!(end(&first), (CopyState::Copied, 75, 75));
    room.follow_for(3).await;
    assert_eq!((room.sold("F1"), room.position("F1")), (150, 150));
    assert_eq!(room.desk.held("F1").await, 0);
    assert!(room.alerts().await.is_empty());
}

#[tokio::test]
async fn an_exit_that_was_never_placed_is_sent_anew() {
    let (room, first) = with_own_units("lost_unplaced", never_placed()).await;
    let second = room.sell("3", 75).await.remove(0);
    assert_eq!(end(&second), (CopyState::Copied, 75, 75));
    room.follow_for(3).await;
    assert_eq!(room.sold("F1"), 75, "nobody knows yet");

    room.desk.pass(FORGOTTEN).await;
    let first = room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;

    assert_eq!(end(&first), (CopyState::Rejected, 75, 0));
    assert_eq!((room.sold("F1"), room.position("F1")), (150, 150));
    assert_eq!(room.desk.held("F1").await, 0);
    assert!(room.alerts().await.is_empty());
}

/// Nothing of it is known for certain while Cirrus still knows the key.
#[tokio::test]
async fn nothing_is_settled_before_ten_minutes() {
    let (room, first) = with_own_units("too_early", never_placed()).await;
    // It was given up after 5 minutes, and a read that ends in the first
    // minute after the ten can have begun before.
    room.desk.pass(5 * 60 + 30).await;
    room.follow_for(5).await;
    let first = room.desk.copy(&first.id).await;
    assert_eq!((first.state, room.sold("F1")), (CopyState::Unknown, 0));
}

/// Other orders of the user since then do not hold it up.
#[tokio::test]
async fn orders_that_cannot_be_it_settle_it_all_the_same() {
    let (room, first) = with_own_units("cannot_be", never_placed()).await;
    room.by_hand("F1", Side::Buy, 75);
    let product = key(SMALL).product;
    room.fake()
        .lead_fill("F1", SMALL, product, Side::Sell, 50, PRICE);
    room.desk.pass(FORGOTTEN).await;
    let first = room.follow_until_known(&first.id).await;
    room.follow_to_the_end().await;
    assert_eq!(end(&first), (CopyState::Rejected, 75, 0));
    assert_eq!(room.sold("F1"), 75);
}

/// The first try closed 75, and nobody knows what became of the second. What
/// is heard of the first says nothing about it.
#[tokio::test]
async fn an_exit_is_lost_until_all_its_tries_are_known() {
    let room = Room::holding("second_lost", &["F1"], 150).await;
    // Cirrus has only 75 to exit at first.
    room.by_hand("F1", Side::Sell, 75);
    room.after(1, |fake| {
        fake.lead_fill(
            "F1",
            INSTRUMENT,
            key(INSTRUMENT).product,
            Side::Buy,
            75,
            PRICE,
        );
        fake.script(never_placed());
    });
    let exit = room.sell("2", 150).await.remove(0);
    room.fake().clear_script();
    assert_eq!(attempts(&room.exits())[..2], ["x0", "x1"]);
    assert_eq!(end(&exit), (CopyState::Unknown, 150, 75));
    let text = room.text_of(AlertKind::UnknownResult).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");

    let rows = room.desk.rows("F1").await.into_iter();
    let mut own = rows.filter(|row| row.client_tag.is_none() && row.partner_client_id.is_some());
    let mut row = own.next().unwrap();
    row.average_price = Some(rust_decimal_macros::dec!(110));
    let later = |at| at + chrono::TimeDelta::seconds(1);
    row.broker_updated_at = row.broker_updated_at.map(later);
    room.desk.update("F1", row).await;
    let exit = room.desk.copy(&exit.id).await;
    assert_eq!(exit.average_price, Some(rust_decimal_macros::dec!(110)));
    assert_eq!(end(&exit), (CopyState::Unknown, 150, 75));

    room.desk.pass(FORGOTTEN).await;
    let exit = room.follow_until_known(&exit.id).await;
    room.follow_to_the_end().await;
    assert_eq!(end(&exit), (CopyState::PartlyCopied, 150, 75));
    assert_eq!((room.sold("F1"), room.desk.held("F1").await), (150, 0));
    assert!(room.alerts().await.is_empty());
}

/// The user has sold as many by hand. Cirrus names no app for an order that it
/// has lost, so it could be that one.
#[tokio::test]
async fn an_order_that_could_be_it_settles_nothing() {
    let (room, first) = with_own_units("could_be", never_placed()).await;
    room.by_hand("F1", Side::Sell, 75);
    room.desk.pass(FORGOTTEN).await;
    room.follow_for(10).await;
    let first = room.desk.copy(&first.id).await;
    assert_eq!((first.state, room.sold("F1")), (CopyState::Unknown, 0));
    room.text_of(AlertKind::UnknownResult).await;
}

#[tokio::test]
async fn a_failed_read_settles_nothing() {
    let (code, times) = ("service_unavailable", 999);
    let cases = [
        ("no_read", Behaviour::RefuseReads { code, times }),
        // Then the order book can be from long ago.
        ("no_refresh", Behaviour::RefuseRefresh { code, times }),
    ];
    for (name, refused) in cases {
        let (room, first) = with_own_units(name, never_placed()).await;
        room.desk.pass(FORGOTTEN).await;
        room.fake().script(refused);
        room.follow_for(10).await;
        let first = room.desk.copy(&first.id).await;
        assert_eq!((first.state, room.sold("F1")), (CopyState::Unknown, 0));
    }
}

/// The first exit of 75 was lost but went through. The account is flat when the
/// next one comes, so all is written off. Then the lead buys again, and the
/// order of the first exit shows up.
#[tokio::test]
async fn units_that_were_written_off_are_not_counted_again() {
    let room = Room::holding("written_off", &["F1"], 150).await;
    room.desk.pass(10).await;
    room.fake().script(Behaviour::PlaceUnseen);
    let first = room.sell("2", 75).await.remove(0);
    assert_eq!(first.state, CopyState::Unknown);
    room.by_hand("F1", Side::Sell, 75);
    room.sell("3", 75).await;
    assert_eq!(room.desk.held("F1").await, 0);
    unseen::is_told(&room).await;
    let more = room.desk.lead("4", Side::Buy, 75).await;
    room.run(&more).await;
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 75);

    room.fake().show_orders();
    room.tell().await;
    let first = room.follow_until_known(&first.id).await;

    assert_eq!(end(&first), (CopyState::Copied, 75, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (75, 75));
    assert!(!room.alert_kinds().await.contains(&AlertKind::UnknownResult));
}

/// The lead turns to short and back. The sell of the follower for that was
/// lost, and it closes the units of the lost exit before that one shows up. So
/// that one has closed units of the user's own.
#[tokio::test]
async fn an_order_that_closed_more_than_was_copied_is_told() {
    let room = Room::starting("too_much", setup(&["F1"]), 75).await;
    let state = OrderState::Submitted;
    room.fake().script(Behaviour::UnknownSlice { state });
    let sold = room.desk.lead("1", Side::Sell, 150).await;
    room.desk.send(&sold).await;
    room.desk.follow_for(61).await;
    let tag = room.desk.orders_of("F1").pop().unwrap().order_tag;
    let bought = room.desk.lead("2", Side::Buy, 150).await;
    room.run(&bought).await;
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 75);
    room.by_hand("F1", Side::Buy, 75);
    room.fake().script(Behaviour::PlaceUnseen);
    let lost = room.sell("3", 75).await.remove(0);
    assert_eq!(lost.state, CopyState::Unknown);
    room.fake().settle(&tag, Settlement::Filled);
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 0);

    room.fake().show_orders();
    room.tell().await;
    room.follow_until_known(&lost.id).await;

    assert_eq!(room.position("F1"), 0);
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
}

/// The broker made two orders of the exit, and the book shows one of them
/// first. The other one is not to be sold again.
#[tokio::test]
async fn a_part_of_the_orders_is_read_twice_before_it_counts() {
    let room = Room::holding("half_shown", &["F1"], 150).await;
    room.by_hand("F1", Side::Buy, 150);
    room.tell().await;
    room.fake().add_instrument(FakeInstrument {
        freeze_qty: Some(75),
        ..FakeInstrument::new(INSTRUMENT, LOT, PRICE)
    });
    room.fake().script(Behaviour::PlaceUnseen);
    room.after(1, |fake| {
        fake.forget_keys();
        let code = "stale_quote";
        fake.script(Behaviour::RefuseTimes { code, times: 1 });
        fake.show_one_order();
    });
    room.after(2, |fake| fake.show_orders());

    room.sell("2", 150).await;

    assert_eq!((room.sold("F1"), room.position("F1")), (150, 150));
}

/// Also of one for all that is held.
#[tokio::test]
async fn units_in_doubt_stay_out_of_every_later_exit() {
    let (room, _) = with_own_units("later_exits", Behaviour::PlaceUnseen).await;
    let more = room.desk.lead("3", Side::Buy, 75).await;
    room.run(&more).await;
    room.tell().await;
    let all = room.sell("4", 150).await.remove(0);
    assert_eq!(end(&all), (CopyState::Copied, 150, 150));
    assert_eq!((room.sold("F1"), room.position("F1")), (225, 150));
}
