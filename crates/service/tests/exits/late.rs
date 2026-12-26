//! Entries that fill after they were given up, and the exits for them.

use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx_core::{Copy, CopyState, Follower, FollowerState, OrderState, Setup, Side, Size};
use tradinx_fake_cirrus::{Behaviour, Settlement};

use crate::desk::*;
use crate::room::*;

/// An entry that nobody knows the end of, and the tag of its order.
async fn given_up(room: &Room, copies: &[Copy]) -> (Copy, String) {
    let state = OrderState::Submitted;
    room.fake().script(Behaviour::UnknownSlice { state });
    let sent = room.desk.send(copies).await.remove(0);
    room.desk.follow_for(61).await;
    let copy = room.desk.copy(&sent.id).await;
    assert_eq!(copy.state, CopyState::Unknown);
    let tag = room.desk.orders_of("F1").pop().unwrap().order_tag;
    (copy, tag)
}

#[tokio::test]
async fn the_exit_for_a_late_fill_is_sent() {
    let room = Room::new("late_exit", &["F1"]).await;
    let copies = room.desk.buy(75).await;
    let (_, tag) = given_up(&room, &copies).await;
    let flat = room.sell("2", 75).await;
    assert!(flat.is_empty(), "nothing was held");
    room.fake().settle(&tag, Settlement::Filled);
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 75);

    room.follow_to_the_end().await;

    assert_eq!(asked_units(&room.exits()), [75]);
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
    // Now it is known what became of the entry.
    assert!(room.alerts().await.is_empty());
}

#[tokio::test]
async fn units_that_nothing_exits_are_an_alert_that_is_saved() {
    let room = Room::new("late_alert", &["F1"]).await;
    let copies = room.desk.buy(75).await;
    let (copy, tag) = given_up(&room, &copies).await;
    let stop = |setup: &mut Setup| setup.followers[0].state = FollowerState::Stopped;
    room.desk.change_setup(stop).await;
    room.fake().settle(&tag, Settlement::Filled);
    room.tell().await;
    let alert = room.alerts().await.remove(0).alert;
    assert_eq!(alert.kind, AlertKind::LateFillNotExited);
    assert_eq!(alert.copy_id, Some(copy.id));
    assert!(alert.text.contains("75 units of I1 in account F1"));
}

/// The lead has 1 lot from before and sells 3. The follower copies three times
/// as much. Its sell is late. The lead buys 3 again, and then the sell fills.
#[tokio::test]
async fn a_late_fill_that_closes_wanted_units_is_told() {
    let size = Size::Multiplier(dec!(3));
    let setup = Setup {
        followers: vec![Follower::with_starting_limits(account("F1"), size)],
        ..setup(&[])
    };
    let mut room = Room::starting("holds_less", setup, 75).await;
    let sold = room.desk.lead("1", Side::Sell, 225).await;
    let (late, tag) = given_up(&room, &sold).await;
    assert_eq!(late.units, 450);
    let bought = room.desk.lead("2", Side::Buy, 225).await;
    room.run(&bought).await;
    room.tell().await;
    let held = room.desk.held("F1").await;
    assert_eq!(held, 225);
    room.desk.told();

    room.fake().settle(&tag, Settlement::Filled);
    room.tell().await;

    let told = room.desk.told();
    assert_eq!(told, [(late.id.clone(), AlertKind::HoldsLess)]);
    let alert = room.alerts().await.remove(0).alert;
    assert_eq!(alert.kind, AlertKind::HoldsLess);
    assert!(alert.text.contains("holds 0 long units"), "{}", alert.text);
    assert!(alert.text.contains("would be 225"), "{}", alert.text);
    assert!(alert.text.contains("Nothing is bought back"));

    // What is left over was never wanted.
    room.follow_to_the_end().await;
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
}
