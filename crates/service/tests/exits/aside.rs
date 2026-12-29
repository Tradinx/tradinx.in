//! Units that go only when the user asks for it, because the lead has lost its
//! own without an order.

use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx_core::{
    exit_by_hand, take_lead_position, units_by_hand, Book, Copy, CopyState, SkipReason, Step,
};
use tradinx_fake_cirrus::Behaviour;

use crate::behind::buy;
use crate::desk::*;
use crate::endings::turned_on_again;
use crate::room::*;
use crate::still_open::*;
use crate::world::USER;

pub async fn save(room: &Room, version: u64, book: Book, copies: Vec<Copy>) {
    let desk = &room.desk;
    desk.renew_lease().await;
    let (setup, store) = (desk.setup().await, &desk.ctx.store);
    let step = Step {
        book,
        fill: None,
        copies,
        late_price: None,
    };
    let saved = store.save_step(&desk.lease, USER, &setup, version, &step);
    saved.await.unwrap();
}

/// The user has seen that the lead holds nothing any more.
pub async fn put_aside(room: &Room) {
    let book = room.desk.book().await;
    let today = room.desk.ctx.clock.now().date_naive();
    let taken = take_lead_position(&book, &key(INSTRUMENT), 0, &[], today).unwrap();
    save(room, book.version, taken, Vec::new()).await;
}

/// The user asks for the exit, and it runs to its end.
async fn exit_now(room: &Room, id: &str) -> Copy {
    let book = room.desk.book().await;
    let (follower, now) = (account("F1"), room.desk.ctx.clock.now());
    let exit = exit_by_hand(&book, &follower, &key(INSTRUMENT), id, now);
    let (after, exit) = exit.expect("something to exit");
    save(room, book.version, after, vec![exit.clone()]).await;
    room.run(&[exit]).await.remove(0)
}

async fn aside(room: &Room) -> i64 {
    let book = room.desk.book().await;
    units_by_hand(&book, &account("F1"), &key(INSTRUMENT))
}

/// F1 holds 75 units that go only by hand.
async fn with_units_aside(name: &str) -> Room {
    let room = Room::holding(name, &["F1"], 75).await;
    put_aside(&room).await;
    room.desk.pass(10).await;
    assert_eq!((aside(&room).await, room.desk.held("F1").await), (75, 0));
    room
}

async fn told_of(room: &Room, units: i64) {
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitNeeded]);
    let text = room.text_of(AlertKind::ExitNeeded).await;
    let units = format!("{units} units of I1 in account F1");
    assert!(text.contains(&units) && text.contains("Exit now"), "{text}");
}

#[tokio::test]
async fn units_that_go_only_by_hand_are_named_until_the_user_exits_them() {
    let room = with_units_aside("aside_exited").await;
    told_of(&room, 75).await;
    room.follow_for(3).await;
    assert!(room.exits().is_empty());

    let exit = exit_now(&room, "now-1").await;

    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!((room.position("F1"), aside(&room).await), (0, 0));
    assert!(room.alerts().await.is_empty());
}

/// It is not tried again by itself, and the text does not say so.
#[tokio::test]
async fn an_exit_that_the_user_asked_for_and_that_fails_waits_for_the_user() {
    let room = with_units_aside("aside_failed").await;
    let refused = Behaviour::RefuseTimes {
        code: "invalid_request",
        times: 1,
    };
    room.fake().script(refused);
    let exit = exit_now(&room, "now-1").await;
    assert_eq!(exit.state, CopyState::Rejected, "{exit:?}");
    told_of(&room, 75).await;
    let text = room.text_of(AlertKind::ExitNeeded).await;
    assert!(text.contains("did not go through"), "{text}");
    let requests = room.exits().len();
    room.follow_for(3).await;
    assert_eq!(room.exits().len(), requests);

    exit_now(&room, "now-2").await;
    assert_eq!((room.position("F1"), aside(&room).await), (0, 0));
    assert!(room.alerts().await.is_empty());
}

/// The units that were seen to be gone are remembered with the exit, so that an
/// old order that shows up later is explained by them.
#[tokio::test]
async fn an_exit_that_finds_nothing_ends_the_units_that_go_only_by_hand() {
    let room = with_units_aside("aside_gone").await;
    sold_by_hand(&room, 75).await;

    let exit = exit_now(&room, "now-1").await;

    let why = Some(SkipReason::AlreadyFlat);
    assert_eq!((exit.state, exit.reason), (CopyState::Skipped, why));
    assert_eq!((exit.found_gone, aside(&room).await), (75, 0));
    assert!(room.alerts().await.is_empty());
}

/// They count as closed at what they had cost, as with every exit. On a later
/// day the book has no other row that could say it.
#[tokio::test]
async fn an_exit_by_hand_without_any_price_books_no_result() {
    let room = with_units_aside("aside_no_price").await;
    let book = room.desk.book().await;
    let alone = Book {
        held: Vec::new(),
        ..book.clone()
    };
    save(&room, book.version, alone, Vec::new()).await;
    let code = "broker_outcome_unknown";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 99 });
    let exit = exit_now(&room, "now-1").await;
    assert_eq!(exit.state, CopyState::Unknown);
    room.fake().clear_script();
    room.exit_unseen("market", 75).await;
    let rows = room.desk.rows("F1").await.into_iter();
    let mut row = rows.max_by_key(|row| row.created_at).unwrap();
    (row.price, row.average_price) = (dec!(0), None);
    room.desk.update("F1", row).await;

    room.follow().await;

    let row = room.desk.book().await.by_hand.remove(0);
    assert_eq!((row.units, row.realised_today), (0, dec!(0)));
}

/// An order whose end was never heard can have sold them as well as others.
#[tokio::test]
async fn an_order_that_nobody_heard_of_may_have_closed_units_that_go_by_hand() {
    let (room, _) = resting("aside_unheard").await;
    sold_by_hand(&room, 150).await;
    found_empty(&room).await;
    both_buy(&room).await;
    put_aside(&room).await;
    assert_eq!(aside(&room).await, 75);
    room.desk.pass(14 * 3600).await;
    room.follow().await;

    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains(" 75 units of I1 in account F1 may"), "{text}");
}

#[tokio::test]
async fn units_that_go_only_by_hand_are_left_behind_by_a_new_start() {
    let room = with_units_aside("aside_behind").await;
    turned_on_again(&room, 75).await;
    assert_eq!(room.alert_kinds().await, [AlertKind::LeftBehind]);
    let text = room.text_of(AlertKind::LeftBehind).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
    buy(&room, "8", 75).await;
    assert_eq!(room.position("F1"), 150);
    room.sell("9", 75).await;
    assert_eq!(room.position("F1"), 75);
}
