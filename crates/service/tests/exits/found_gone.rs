//! Orders that show up when their units have left the book already: the account
//! was seen without them, or an exit of an earlier book had them.

use chrono::Days;
use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx::run::exits::run_copies;
use tradinx_cirrus::OrderData;
use tradinx_core::{with_expired, with_expiry, Copy, CopyState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::aside;
use crate::by_hand::{names, only_the_sale_is_told};
use crate::desk::*;
use crate::endings::{begun_again, turned_on_again};
use crate::lost::{never_placed, FORGOTTEN};
use crate::room::*;

const RATE_LIMITED: Behaviour = Behaviour::RefuseTimes {
    code: "rate_limited",
    times: 1,
};

/// F1 holds 75 copied units and `own` of the user. The exit of the copied ones
/// fills, and nobody knows it.
async fn filled_unseen(name: &str, own: i64) -> (Room, Copy) {
    let room = Room::holding(name, &["F1"], 75).await;
    if own > 0 {
        room.by_hand("F1", Side::Buy, own);
        room.tell().await;
    }
    room.desk.pass(10).await;
    room.fake().script(Behaviour::PlaceUnseen);
    let lost = room.sell("2", 75).await.remove(0);
    room.fake().leave_out_orders();
    assert_eq!(end(&lost), (CopyState::Unknown, 75, 0));
    (room, lost)
}

async fn settled(room: &Room, lost: &Copy) {
    room.desk.pass(FORGOTTEN).await;
    let settled = room.follow_until_known(&lost.id).await;
    assert_eq!(end(&settled), (CopyState::Rejected, 75, 0));
}

async fn shows_up(room: &Room, lost: &Copy) {
    room.fake().show_orders();
    room.tell().await;
    room.follow_for(3).await;
    let found = room.desk.copy(&lost.id).await;
    assert_eq!(end(&found), (CopyState::Copied, 75, 75));
}

/// The next exit found nothing in the account, because the lost one had filled.
#[tokio::test]
async fn an_order_that_explains_an_empty_account_was_not_too_much() {
    let (room, lost) = filled_unseen("gone_explained", 0).await;
    settled(&room, &lost).await;
    room.follow_to_the_end().await;
    assert_eq!((room.sold("F1"), room.desk.held("F1").await), (75, 0));
    // Until then nobody can say who has closed them.
    assert_eq!(room.gone().await.len(), 1);

    shows_up(&room, &lost).await;

    assert_eq!(room.gone().await, []);
    assert!(room.alerts().await.is_empty());
    assert_eq!(room.desk.held("F1").await, 0);
}

/// The contract was over before anybody heard that the order had filled. Nobody
/// holds it any more, so nothing was closed that should have stayed.
#[tokio::test]
async fn an_order_of_a_contract_that_is_over_was_not_too_much() {
    let (room, lost) = filled_unseen("gone_expired", 0).await;
    let book = room.desk.book().await;
    let today = book.held[0].day;
    let known = with_expiry(&book, &key(INSTRUMENT).instrument, today, today);
    let over = with_expired(&known, today + Days::new(1));
    assert_eq!(over.lead_net, []);
    aside::save(&room, book.version, over, Vec::new()).await;

    shows_up(&room, &lost).await;

    assert_eq!(room.alert_kinds().await, []);
}

/// The user is told of units that the order may have closed only now.
pub async fn told_as_unclear(room: &Room, units: i64) {
    assert_eq!(room.alert_kinds().await, [AlertKind::ExitedTooMuch]);
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    let units = format!(" {units} units of I1 in account F1 may have been sold by it");
    assert!(text.contains(&units), "{text}");
}

/// It has filled before or after the units were bought, and nothing says which.
#[tokio::test]
async fn an_order_from_before_the_account_was_empty_takes_no_new_units() {
    let (room, lost) = filled_unseen("gone_bought", 0).await;
    settled(&room, &lost).await;
    room.follow_to_the_end().await;
    let bought = room.desk.lead("3", Side::Buy, 150).await;
    room.run(&bought).await;
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 150);

    shows_up(&room, &lost).await;

    assert_eq!(room.desk.held("F1").await, 150);
    told_as_unclear(&room, 75).await;
    room.desk.pass(10).await;
    room.sell("4", 150).await;
    assert_eq!((room.sold("F1"), room.position("F1")), (225, 0));
    assert_eq!(room.desk.held("F1").await, 0);
    told_as_unclear(&room, 75).await;
}

/// Two exits of the same 75 units have filled, and the account is empty. Only 75
/// of the 150 are explained by that.
#[tokio::test]
async fn an_empty_account_explains_only_the_units_that_were_copied() {
    let (room, first) = filled_unseen("gone_twice", 75).await;
    let requests = room.exits().len();
    room.fake().script(Behaviour::PlaceUnseen);
    settled(&room, &first).await;
    room.follow_to_the_end().await;
    assert!(room.exits().len() > requests);
    let second = room.desk.copy(&format!("{}:next", first.id)).await;
    assert_eq!(end(&second), (CopyState::Unknown, 75, 0));
    room.fake().leave_out_orders();
    settled(&room, &second).await;
    room.follow_to_the_end().await;
    assert_eq!((room.position("F1"), room.desk.held("F1").await), (0, 0));
    assert!(room.alerts().await.is_empty());

    shows_up(&room, &first).await;

    let second = room.desk.copy(&second.id).await;
    assert_eq!(end(&second), (CopyState::Copied, 75, 75));
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(text.contains("75 units of I1 in account F1"), "{text}");
    assert_eq!(room.alerts().await[0].count, 1);
}

/// The first order of the exit was cancelled, and the next try finds nothing. So
/// it was that order, and the broker says so later.
#[tokio::test]
async fn an_exit_that_found_nothing_takes_no_new_units_itself() {
    let room = Room::holding("gone_itself", &["F1"], 75).await;
    room.fake().script(Behaviour::RestUnfilled);
    room.after(9, |fake| {
        let product = key(INSTRUMENT).product;
        fake.lead_fill("F1", INSTRUMENT, product, Side::Sell, 75, PRICE);
    });
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    let bought = room.desk.lead("3", Side::Buy, 75).await;
    room.run(&bought).await;

    room.fake().fill_after_cancel(&exit.tries[0].order_tags[0]);
    room.tell().await;
    room.follow_for(3).await;

    let exit = room.desk.copy(&exit.id).await;
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!(room.desk.held("F1").await, 75);
    told_as_unclear(&room, 75).await;
}

/// Its units were counted before the account was seen empty.
#[tokio::test]
async fn a_late_price_still_corrects_the_result_once_the_account_is_empty() {
    let room = Room::holding("gone_price", &["F1"], 150).await;
    let sold = room.sell("2", 75).await.remove(0);
    room.by_hand("F1", Side::Sell, 75);
    room.tell().await;
    room.desk.pass(10).await;
    let last = room.sell("3", 75).await.remove(0);
    assert_eq!(last.reason, Some(SkipReason::AlreadyFlat));
    let result = async || room.desk.book().await.held.remove(0).realised_today;
    let before = result().await;
    let mut rows = room.desk.rows("F1").await.into_iter();
    let is_its = |row: &OrderData| row.order_tag == sold.tries[0].order_tags[0];
    let row = rows.find(is_its).unwrap();

    let dearer = sold.average_price.unwrap() + dec!(1);
    let row = OrderData {
        average_price: Some(dearer),
        broker_updated_at: row
            .broker_updated_at
            .map(|at| at + chrono::TimeDelta::seconds(1)),
        ..row
    };
    room.desk.update("F1", row).await;

    assert_eq!(result().await - before, dec!(75));
}

/// The user has 75 of their own. The next exit was refused once and waits when
/// the setup is turned on again.
async fn next_exit_waits(name: &str, answer: Behaviour) -> (Room, Copy, Held) {
    let (room, lost) = filled_unseen(name, 75).await;
    room.fake().script(answer);
    let held = room.hold_after_next_exit();
    settled(&room, &lost).await;
    held.reached().await;
    room.fake().clear_script();
    turned_on_again(&room, 75).await;
    (room, lost, held)
}

async fn only_the_copied_units_were_sold(room: &Room) {
    assert_eq!((room.sold("F1"), room.position("F1")), (75, 75));
    let alerts = room.alerts().await;
    assert!(alerts.is_empty(), "{alerts:?}");
}

#[tokio::test]
async fn an_order_exits_what_the_next_exit_has_left_behind() {
    let (room, lost, held) = next_exit_waits("gone_next_ended", RATE_LIMITED).await;
    held.let_go();
    room.follow_to_the_end().await;
    let next = room.desk.copy(&format!("{}:next", lost.id)).await;
    assert_eq!(next.reason, Some(SkipReason::TurnedOnAgain));
    let text = room.text_of(AlertKind::LeftBehind).await;
    assert!(text.contains(" 75 units of I1 in account F1"), "{text}");

    shows_up(&room, &lost).await;

    assert_eq!((room.sold("F1"), room.position("F1")), (75, 75));
    only_the_sale_is_told(&room, 75).await;
}

#[tokio::test]
async fn an_order_exits_what_the_next_exit_is_still_on_its_way_for() {
    let (room, lost, held) = next_exit_waits("gone_next_runs", RATE_LIMITED).await;

    shows_up(&room, &lost).await;
    assert!(room.alerts().await.is_empty());
    held.let_go();
    room.follow_to_the_end().await;

    let next = room.desk.copy(&format!("{}:next", lost.id)).await;
    assert_eq!(next.reason, Some(SkipReason::TurnedOnAgain));
    only_the_copied_units_were_sold(&room).await;
}

/// Nobody has answered the request of the next exit, and it never reached the
/// broker. When it was repeated now, it would sell what the user has bought.
#[tokio::test]
async fn an_exit_of_an_earlier_book_is_not_repeated_once_its_units_are_sold() {
    let (room, lost, held) = next_exit_waits("gone_next_repeats", never_placed()).await;

    shows_up(&room, &lost).await;
    held.let_go();
    room.follow_to_the_end().await;

    only_the_copied_units_were_sold(&room).await;
}

/// The setup is turned on again while an exit asks, and the account is empty.
/// This is the exit, and `traded` is what the lead did before that.
async fn flat_after_turning_on(room: &Room, copies: &[Copy], traded: &[(Side, i64)]) -> Copy {
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let running = run_copies(&room.desk.ctx, copies);
    gate.reached().await;
    begun_again(room, traded).await;
    gate.open();
    in_time(running).await.remove(0)
}

#[tokio::test]
async fn units_that_are_gone_are_not_left_behind_by_an_earlier_book() {
    let room = Room::holding("gone_behind", &["F1"], 75).await;
    room.by_hand("F1", Side::Sell, 75);
    room.tell().await;
    room.desk.pass(10).await;
    let copies = room.desk.lead("2", Side::Sell, 75).await;

    let traded = [(Side::Buy, 75), (Side::Sell, 75)];
    let exit = flat_after_turning_on(&room, &copies, &traded).await;

    assert_eq!(room.exits().len(), 1);
    assert_eq!(end(&exit), (CopyState::Skipped, 75, 0));
    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    assert!(room.alerts().await.is_empty());
}

/// The exit that finds the account empty is of an earlier book, and the lost one
/// is why.
#[tokio::test]
async fn an_order_explains_what_an_exit_of_an_earlier_book_has_found_gone() {
    let (room, lost) = filled_unseen("gone_behind_found", 0).await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    settled(&room, &lost).await;
    gate.reached().await;
    turned_on_again(&room, 75).await;
    gate.open();
    room.follow_to_the_end().await;
    assert!(room.alerts().await.is_empty());

    shows_up(&room, &lost).await;

    assert!(room.alerts().await.is_empty());
}

/// F1 still had 75 units from before when the setup was turned on again. Then
/// it copied 75 more, and the user has sold all of them. Gives the exit for the
/// new ones.
async fn left_behind_and_sold(name: &str) -> (Room, Vec<Copy>) {
    let room = Room::holding(name, &["F1"], 75).await;
    room.fake().script(Behaviour::RefuseTimes {
        code: "invalid_request",
        times: 1,
    });
    room.sell("2", 75).await;
    turned_on_again(&room, 75).await;
    room.text_of(AlertKind::LeftBehind).await;
    let bought = room.desk.lead("3", Side::Buy, 75).await;
    room.run(&bought).await;
    room.tell_apart().await;
    room.by_hand("F1", Side::Sell, 150);
    room.tell().await;
    room.desk.pass(10).await;
    let copies = room.desk.lead("4", Side::Sell, 75).await;
    (room, copies)
}

#[tokio::test]
async fn an_empty_account_has_nothing_left_behind_whichever_exit_finds_it() {
    let (room, copies) = left_behind_and_sold("gone_all_now").await;
    let exit = room.run(&copies).await.remove(0);
    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    assert_eq!(room.alert_kinds().await, []);

    let (room, copies) = left_behind_and_sold("gone_all_earlier").await;
    let once = [(Side::Buy, 75), (Side::Sell, 75)];
    let exit = flat_after_turning_on(&room, &copies, &[once, once].concat()).await;
    assert_eq!(exit.reason, Some(SkipReason::AlreadyFlat));
    assert_eq!(room.alert_kinds().await, []);
}

/// F1 has copied and exited 75 more since the setup was turned on again, and the
/// exit found nothing: the user had sold all of the position. Then F1 copies
/// another 75.
async fn emptied_and_bought_again(room: &Room) {
    room.text_of(AlertKind::LeftBehind).await;
    let bought = room.desk.lead("3", Side::Buy, 75).await;
    room.run(&bought).await;
    room.tell_apart().await;
    room.by_hand("F1", Side::Sell, room.position("F1"));
    room.tell().await;
    room.desk.pass(10).await;
    let flat = room.sell("4", 75).await.remove(0);
    assert_eq!(flat.reason, Some(SkipReason::AlreadyFlat));
    assert_eq!(room.alert_kinds().await, []);
    let bought = room.desk.lead("5", Side::Buy, 75).await;
    room.run(&bought).await;
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 75);
}

/// The units that the lost exit was for were left behind, and later the account
/// was empty. So its order may have closed what was bought after that.
#[tokio::test]
async fn an_order_of_units_that_are_not_left_behind_any_more_is_told() {
    let (room, lost) = filled_unseen("gone_since", 0).await;
    turned_on_again(&room, 75).await;
    settled(&room, &lost).await;
    emptied_and_bought_again(&room).await;

    shows_up(&room, &lost).await;

    assert_eq!(room.desk.held("F1").await, 75);
    let kinds = [AlertKind::LeftBehindClosed, AlertKind::ExitedTooMuch];
    assert_eq!(room.alert_kinds().await, kinds);
    names(&room, AlertKind::LeftBehindClosed, 75).await;
    let text = room.text_of(AlertKind::ExitedTooMuch).await;
    assert!(
        text.contains(" 75 units of I1 in account F1 may have"),
        "{text}"
    );
}

/// The same when the next exit had left them behind.
#[tokio::test]
async fn an_order_of_units_that_the_next_exit_had_left_behind_is_told() {
    let (room, lost, held) = next_exit_waits("gone_next_since", RATE_LIMITED).await;
    held.let_go();
    room.follow_to_the_end().await;
    emptied_and_bought_again(&room).await;

    shows_up(&room, &lost).await;

    assert_eq!(room.desk.held("F1").await, 75);
    told_as_unclear(&room, 75).await;
}

/// The alert says that they are still there, so it was those that the order has
/// closed and not what was bought since.
#[tokio::test]
async fn an_order_of_units_that_are_still_left_behind_is_clear() {
    let (own, first) = filled_unseen("gone_told", 75).await;
    turned_on_again(&own, 75).await;
    settled(&own, &first).await;
    let (others, second, held) = next_exit_waits("gone_next_told", RATE_LIMITED).await;
    held.let_go();
    others.follow_to_the_end().await;
    for (room, lost) in [(own, first), (others, second)] {
        room.text_of(AlertKind::LeftBehind).await;
        let bought = room.desk.lead("3", Side::Buy, 75).await;
        room.run(&bought).await;
        room.tell().await;
        assert_eq!(room.desk.held("F1").await, 75);

        shows_up(&room, &lost).await;

        assert_eq!((room.sold("F1"), room.position("F1")), (75, 150));
        only_the_sale_is_told(&room, 75).await;
    }
}

/// The next exit was refused once, or has no answer, and waits when the order of
/// the lost one arrives. Nobody has said yet whose it is.
#[tokio::test]
async fn an_order_that_no_exit_has_yet_is_looked_for_before_the_next_try() {
    let answers = [("refused", RATE_LIMITED), ("unanswered", never_placed())];
    for (name, answer) in answers {
        let (room, lost) = filled_unseen(&format!("gone_next_{name}"), 75).await;
        room.fake().script(answer);
        let held = room.hold_after_next_exit();
        settled(&room, &lost).await;
        held.reached().await;
        room.fake().clear_script();
        room.fake().show_orders();
        room.tell().await;

        held.let_go();
        room.ends_by_itself(&format!("{}:next", lost.id)).await;

        assert_eq!(room.sold("F1"), 75, "{name}");
        only_the_copied_units_were_sold(&room).await;
        assert_eq!(room.desk.held("F1").await, 0, "{name}");
    }
}
