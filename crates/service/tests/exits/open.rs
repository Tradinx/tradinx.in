//! Units that the lead does not hold any more and that no exit takes: one open
//! alert always names all of them, with the number of now.

use tradinx::alerts::AlertKind;
use tradinx_core::{Copy, CopyState, FollowerState, OrderState, Setup, SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, Settlement};

use crate::by_hand::only_the_sale_is_told;
use crate::endings::{begun_again, turned_on_again};
use crate::lost::{never_placed, FORGOTTEN};
use crate::owed::stop;
use crate::room::*;
use crate::unseen;

/// The one open alert is of this kind and about so many units.
async fn names(room: &Room, kind: AlertKind, units: i64) {
    assert_eq!(room.alert_kinds().await, [kind], "for {units} units");
    // The number can come first, and it is not the end of a larger one.
    let text = format!(" {}", room.text_of(kind).await);
    let units = format!(" {units} units of I1 in account F1");
    assert!(text.contains(&units), "{units}: {text}");
}

/// The lead buys, and the entry stays at the broker, which refuses to cancel
/// it. Gives the tag of its order.
async fn with_a_resting_entry(room: &Room, units: i64, at_first: Behaviour) -> String {
    room.fake().script(at_first);
    room.desk.sent(units).await;
    let reason = "static_ip_unavailable";
    (0..60).for_each(|_| room.fake().script(Behaviour::RefuseCancel { reason }));
    room.tell().await;
    room.desk.orders_of("F1").remove(0).order_tag.clone()
}

/// The lead sells, and the follower is stopped before the exit is sent.
async fn sold_and_dropped(room: &Room, number: &str, units: i64) -> Copy {
    let copies = room.desk.lead(number, Side::Sell, units).await;
    room.desk.change_setup(stop).await;
    let exit = room.run(&copies).await.remove(0);
    assert_eq!(exit.state, CopyState::Skipped);
    exit
}

#[tokio::test]
async fn units_that_fill_after_their_exit_was_dropped_are_named() {
    let room = Room::new("open_rests", &["F1"]).await;
    let tag = with_a_resting_entry(&room, 75, Behaviour::RestUnfilled).await;
    sold_and_dropped(&room, "2", 75).await;

    room.fake().fill(&tag, 75);
    room.tell().await;

    assert_eq!(room.desk.held("F1").await, 75);
    names(&room, AlertKind::LateFillNotExited, 75).await;
}

#[tokio::test]
async fn an_alert_names_the_units_that_fill_later_as_well() {
    let room = Room::new("open_parts", &["F1"]).await;
    let tag = with_a_resting_entry(&room, 150, Behaviour::FillPart(75)).await;
    assert_eq!(room.desk.held("F1").await, 75);
    sold_and_dropped(&room, "2", 150).await;
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains(" 75 units of I1 in account F1"), "{text}");

    room.fake().fill(&tag, 75);
    room.tell().await;

    assert_eq!(room.desk.held("F1").await, 150);
    names(&room, AlertKind::LateFillNotExited, 150).await;
}

/// The entry can still be cancelled, so nothing of it fills later.
#[tokio::test]
async fn the_entries_before_an_exit_that_is_dropped_are_ended() {
    let room = Room::new("open_cancelled", &["F1"]).await;
    room.fake().script(Behaviour::RestUnfilled);
    let entry = room.desk.sent(75).await.remove(0);
    room.tell().await;
    sold_and_dropped(&room, "2", 75).await;
    assert_eq!(room.desk.copy(&entry.id).await.state, CopyState::Skipped);
    assert_eq!(room.desk.orders_of("F1")[0].state, OrderState::Cancelled);
    assert!(room.alerts().await.is_empty());
}

/// The user has sold all 150 by hand, and nobody knows the end of the exit of
/// 75. The next exit finds nothing, and the setup is turned on again.
#[tokio::test]
async fn units_that_were_written_off_are_not_named_by_a_later_book() {
    let room = Room::holding("open_written_off", &["F1"], 150).await;
    room.by_hand("F1", Side::Sell, 150);
    room.desk.pass(10).await;
    room.fake().script(never_placed());
    let lost = room.sell("2", 75).await.remove(0);
    room.fake().clear_script();
    assert_eq!(lost.state, CopyState::Unknown);
    room.sell("3", 75).await;
    assert_eq!(room.desk.held("F1").await, 0);
    begun_again(
        &room,
        &[(Side::Buy, 150), (Side::Sell, 75), (Side::Sell, 75)],
    )
    .await;
    // Only that its order may still be there, and no units.
    assert_eq!(room.alert_kinds().await, [AlertKind::UnknownResult]);
    unseen::is_told(&room).await;

    room.desk.pass(FORGOTTEN).await;
    let lost = room.follow_until_known(&lost.id).await;

    assert_eq!(end(&lost), (CopyState::Rejected, 75, 0));
    assert!(room.alerts().await.is_empty());
}

/// F1 held 75 when the lead sold them. Nobody answered the exit, the setup was
/// turned on again, and then the exit was taken for never placed.
async fn settled_behind(name: &str) -> (Room, Copy) {
    let room = Room::holding(name, &["F1"], 75).await;
    room.fake().script(Behaviour::PlaceUnseen);
    let lost = room.sell("2", 75).await.remove(0);
    room.fake().leave_out_orders();
    turned_on_again(&room, 75).await;
    room.desk.pass(FORGOTTEN).await;
    let settled = room.follow_until_known(&lost.id).await;
    assert_eq!(end(&settled), (CopyState::Rejected, 75, 0));
    names(&room, AlertKind::LeftBehind, 75).await;
    (room, settled)
}

/// Its 75 units were exited once, so nothing is open. The user may have exited
/// them by hand, so the sale is told.
#[tokio::test]
async fn an_order_of_an_earlier_book_that_shows_up_after_all_takes_its_place() {
    let (room, settled) = settled_behind("open_found_behind").await;

    room.fake().show_orders();
    room.tell().await;
    room.follow_for(3).await;

    let found = room.desk.copy(&settled.id).await;
    assert_eq!(end(&found), (CopyState::Copied, 75, 75));
    only_the_sale_is_told(&room, 75).await;
}

/// The units had been exited a second time before the setup was turned on again.
#[tokio::test]
async fn an_order_of_an_earlier_book_that_was_exited_twice_is_told() {
    let room = Room::holding("open_twice_behind", &["F1"], 150).await;
    room.by_hand("F1", Side::Buy, 75);
    room.tell().await;
    room.fake().script(Behaviour::PlaceUnseen);
    let lost = room.sell("2", 75).await.remove(0);
    room.fake().leave_out_orders();
    room.desk.pass(FORGOTTEN).await;
    room.follow_until_known(&lost.id).await;
    room.follow_to_the_end().await;
    assert_eq!(room.sold("F1"), 150);
    begun_again(&room, &[(Side::Buy, 150), (Side::Sell, 75)]).await;
    // The lead still holds as many, and nobody exits these with it any more.
    names(&room, AlertKind::LeftBehind, 75).await;

    room.fake().show_orders();
    room.tell().await;
    room.follow_for(3).await;

    // The order has closed others, so both are told.
    let mut kinds = room.alert_kinds().await;
    kinds.sort_by_key(|kind| *kind != AlertKind::LeftBehind);
    assert_eq!(kinds, [AlertKind::LeftBehind, AlertKind::ExitedTooMuch]);
    for kind in kinds {
        let text = format!(" {}", room.text_of(kind).await);
        assert!(text.contains(" 75 units of I1 in account F1"), "{text}");
    }
}

/// The next exit had failed, so the units were only exited by the order that
/// shows up.
#[tokio::test]
async fn an_order_that_shows_up_exits_what_an_earlier_book_has_left() {
    let room = Room::holding("open_once_behind", &["F1"], 75).await;
    room.fake().script(Behaviour::PlaceUnseen);
    let lost = room.sell("2", 75).await.remove(0);
    room.fake().leave_out_orders();
    room.desk.pass(FORGOTTEN).await;
    let code = "invalid_request";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    room.follow_until_known(&lost.id).await;
    room.follow_to_the_end().await;
    names(&room, AlertKind::ExitNeeded, 75).await;
    turned_on_again(&room, 75).await;
    names(&room, AlertKind::LeftBehind, 75).await;

    room.fake().show_orders();
    room.tell().await;
    room.follow_for(3).await;

    let found = room.desk.copy(&lost.id).await;
    assert_eq!(end(&found), (CopyState::Copied, 75, 75));
    only_the_sale_is_told(&room, 75).await;
}

/// The same in the book of the exit: nothing was exited twice.
#[tokio::test]
async fn an_order_that_shows_up_exits_what_is_still_owed() {
    let room = Room::holding("open_once", &["F1"], 75).await;
    room.fake().script(Behaviour::PlaceUnseen);
    let lost = room.sell("2", 75).await.remove(0);
    room.fake().leave_out_orders();
    room.desk.pass(FORGOTTEN).await;
    let code = "invalid_request";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    room.follow_until_known(&lost.id).await;
    room.follow_to_the_end().await;
    names(&room, AlertKind::ExitNeeded, 75).await;

    room.fake().show_orders();
    room.tell().await;
    room.follow_for(3).await;

    let found = room.desk.copy(&lost.id).await;
    assert_eq!(end(&found), (CopyState::Copied, 75, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
    assert!(room.alerts().await.is_empty());
}

/// Cirrus had answered with the tag of the order, and the broker had it in no
/// list for ten minutes. The lead still holds the units that it closes.
#[tokio::test]
async fn an_order_with_an_answer_that_shows_up_after_all_is_told_as_well() {
    let room = Room::holding("open_answered", &["F1"], 150).await;
    room.by_hand("F1", Side::Buy, 75);
    room.tell().await;
    let state = OrderState::Submitted;
    room.fake().script(Behaviour::UnknownSlice { state });
    let lost = room.sell("2", 75).await.remove(0);
    assert_eq!(end(&lost), (CopyState::Unknown, 75, 0));
    assert!(lost.tries[0].is_answered, "{:?}", lost.tries);
    let tag = room.sells("F1").pop().unwrap().order_tag;
    room.fake().leave_out_order(&tag);
    room.desk.pass(FORGOTTEN).await;
    let settled = room.follow_until_known(&lost.id).await;
    room.follow_to_the_end().await;
    assert_eq!(end(&settled), (CopyState::Rejected, 75, 0));
    assert_eq!((room.sold("F1"), room.desk.held("F1").await), (75, 75));

    let filled = Settlement::Filled;
    room.fake().settle(&tag, filled);
    room.fake().show_orders();
    room.tell().await;
    room.follow_for(3).await;

    assert_eq!(room.desk.held("F1").await, 0);
    names(&room, AlertKind::ExitedTooMuch, 75).await;
}

#[tokio::test]
async fn what_the_lead_sells_while_a_follower_is_stopped_is_named() {
    let room = Room::holding("open_missed", &["F1"], 150).await;
    sold_and_dropped(&room, "2", 75).await;
    names(&room, AlertKind::ExitNeeded, 75).await;

    let copies = room.desk.lead("3", Side::Sell, 75).await;

    assert!(copies.is_empty(), "it gets no exits");
    names(&room, AlertKind::ExitNeeded, 150).await;
}

/// The lead buys and sells again after that, and the exit of those units ends.
/// It says nothing about the 75 from before.
#[tokio::test]
async fn turning_on_names_what_the_earlier_book_still_owes() {
    let room = Room::holding("open_turned_on", &["F1"], 75).await;
    let code = "invalid_request";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    room.sell("2", 75).await;
    names(&room, AlertKind::ExitNeeded, 75).await;

    turned_on_again(&room, 75).await;
    names(&room, AlertKind::LeftBehind, 75).await;

    let bought = room.desk.lead("3", Side::Buy, 75).await;
    room.run(&bought).await;
    room.tell().await;
    room.sell("4", 75).await;
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 75));
    names(&room, AlertKind::LeftBehind, 75).await;
}

/// 150 are held, and the exit of 75 of them is lost. The setup is turned off,
/// and the lead sells the rest.
#[tokio::test]
async fn turning_on_names_units_in_doubt_as_well() {
    let room = Room::holding("open_doubt_on", &["F1"], 150).await;
    room.fake().script(never_placed());
    let lost = room.sell("2", 75).await.remove(0);
    room.fake().clear_script();
    let off = |setup: &mut Setup| setup.state = SetupState::Off;
    room.desk.change_setup(off).await;
    room.desk.lead("3", Side::Sell, 75).await;
    let kinds = [AlertKind::UnknownResult, AlertKind::ExitNeeded];
    assert_eq!(room.alert_kinds().await, kinds);

    begun_again(
        &room,
        &[(Side::Buy, 150), (Side::Sell, 75), (Side::Sell, 75)],
    )
    .await;

    let two = |text: String| text.matches(" 75 units of I1 in account F1").count();
    assert_eq!(room.alert_kinds().await, [AlertKind::LeftBehind]);
    assert_eq!(two(room.text_of(AlertKind::LeftBehind).await), 2);

    room.desk.pass(FORGOTTEN).await;
    room.follow_until_known(&lost.id).await;
    assert_eq!(room.alert_kinds().await, [AlertKind::LeftBehind]);
    assert_eq!(two(room.text_of(AlertKind::LeftBehind).await), 2);
}

/// A follower that goes on copying is not sent an exit for what it has missed.
#[tokio::test]
async fn what_was_missed_stays_named_when_the_follower_goes_on() {
    let room = Room::holding("open_goes_on", &["F1"], 150).await;
    room.desk.change_setup(stop).await;
    room.desk.lead("2", Side::Sell, 75).await;
    names(&room, AlertKind::ExitNeeded, 75).await;
    let go_on = |setup: &mut Setup| setup.followers[0].state = FollowerState::On;
    room.desk.change_setup(go_on).await;
    let more = room.desk.lead("3", Side::Buy, 75).await;
    room.run(&more).await;
    room.tell().await;
    names(&room, AlertKind::ExitNeeded, 75).await;

    room.sell("4", 150).await;

    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
    assert!(room.alerts().await.is_empty());
}
