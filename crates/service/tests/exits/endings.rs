//! How exits end: nothing to send, a stopped follower, a closed market, the
//! next exit, and prices that come late.

use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx::run::exits::run_copies;
use tradinx_core::{
    Book, CopyState, Follower, FollowerState, LeadOrder, Setup, SetupState, Side, Size, SkipReason,
};
use tradinx_fake_cirrus::{Behaviour, FakeInstrument, Gate};

use crate::desk::*;
use crate::room::*;
use crate::world::USER;

/// The follower copies a third, so one lot of the lead's three is no lot for it.
pub fn a_third() -> Setup {
    let size = Size::Multiplier(dec!(0.34));
    Setup {
        followers: vec![Follower::with_starting_limits(account("F1"), size)],
        ..setup(&[])
    }
}

#[tokio::test]
async fn less_than_a_lot_is_not_sent() {
    let room = Room::with("no_lot", a_third()).await;
    room.open(450).await;
    let held = room.desk.held("F1").await;
    assert_eq!(held, 150);
    // The order of the lead goes on, so its last lot may still come.
    let open = LeadOrder {
        state: tradinx_core::OrderState::PartiallyFilled,
        ..lead_order("2", Side::Sell, 75)
    };
    let copies = room.desk.step(&open).await.copies;
    let exit = room.run(&copies).await.remove(0);
    assert_eq!(end(&exit), (CopyState::Skipped, 0, 0));
    assert_eq!(exit.reason, Some(SkipReason::BelowOneLot));
    assert!(room.exits().is_empty());
    assert!(room.desk.book().await.exiting.is_empty());
    assert_eq!(room.desk.held("F1").await, held);
}

#[tokio::test]
async fn an_exit_of_a_stopped_follower_is_dropped() {
    let cases = [
        ("stopped", SkipReason::FollowerStopped),
        ("off", SkipReason::SetupPaused),
    ];
    for (name, reason) in cases {
        let mut room = Room::holding(name, &["F1"], 75).await;
        let copies = room.desk.lead("2", Side::Sell, 75).await;
        room.desk
            .change_setup(|setup| match name {
                "off" => setup.state = SetupState::Off,
                _ => setup.followers[0].state = FollowerState::Stopped,
            })
            .await;
        let exit = room.run(&copies).await.remove(0);
        assert_eq!(
            (exit.state, exit.reason),
            (CopyState::Skipped, Some(reason))
        );
        assert!(room.exits().is_empty(), "{name}");
        assert!(room.desk.book().await.exiting.is_empty());
        assert_eq!(room.desk.told(), [(exit.id, AlertKind::ExitNeeded)]);
    }
}

#[tokio::test]
async fn an_exit_of_a_paused_follower_goes_on() {
    let room = Room::holding("paused", &["F1"], 75).await;
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    let pause = |setup: &mut Setup| {
        setup.followers[0].state = FollowerState::Paused { until: None };
    };
    room.desk.change_setup(pause).await;
    let exit = room.run(&copies).await.remove(0);
    assert_eq!(exit.state, CopyState::Copied);
}

/// The first try is at the broker when the user stops the follower. It is
/// followed to its end, and no other try is sent.
#[tokio::test]
async fn an_exit_on_its_way_is_followed_when_the_follower_stops() {
    let room = Room::holding("stopped_later", &["F1"], 150).await;
    let gate = Gate::new();
    room.fake().script(Behaviour::HoldAnswer(gate.clone()));
    let copies = room.desk.lead("2", Side::Sell, 150).await;
    room.by_hand("F1", Side::Sell, 75);
    let running = run_copies(&room.desk.ctx, &copies);
    gate.reached().await;
    let stop = |setup: &mut Setup| setup.followers[0].state = FollowerState::Stopped;
    room.desk.change_setup(stop).await;
    gate.open();

    let exit = in_time(running).await.remove(0);

    assert_eq!(room.exits().len(), 1);
    assert_eq!(end(&exit), (CopyState::PartlyCopied, 150, 75));
    assert_eq!(exit.reason, Some(SkipReason::FollowerStopped));
    assert_eq!(room.desk.held("F1").await, 75);
}

/// Options can be exited until 15:45 in India.
pub fn trades_options(room: &Room) {
    room.fake().add_instrument(FakeInstrument {
        exchange: "NFO".into(),
        kind: Some("OPTIDX".into()),
        expiry: Some("2027-01-28".into()),
        ..FakeInstrument::new(INSTRUMENT, LOT, PRICE)
    });
}

/// 10:30 in India plus 6 hours.
#[tokio::test]
async fn nothing_is_sent_after_the_market_has_closed() {
    let mut room = Room::holding("closed", &["F1"], 75).await;
    trades_options(&room);
    room.desk.jump(6 * 60 * 60).await;
    room.restart();
    let exit = room.sell("2", 75).await.remove(0);
    assert!(room.exits().is_empty());
    assert_eq!(exit.state, CopyState::Rejected);
    let alert = room.alerts().await.remove(0).alert;
    assert_eq!(alert.kind, AlertKind::ExitNeeded);
    assert!(alert.text.contains("The market is closed."));
    assert_eq!(room.desk.held("F1").await, 75);
}

#[tokio::test]
async fn a_paper_account_is_exited_after_the_market_has_closed() {
    let mut room = Room::holding("closed_paper", &["F1"], 75).await;
    trades_options(&room);
    room.desk.use_broker("F1", Some("paper"));
    room.desk.jump(6 * 60 * 60).await;
    room.restart();
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    assert_eq!(room.desk.held("F1").await, 0);
}

/// Between two tries. The repeats of a clear refusal end with the market.
#[tokio::test]
async fn no_try_follows_after_the_market_has_closed() {
    let mut room = Room::holding("closing", &["F1"], 75).await;
    trades_options(&room);
    // 15:44:50 in India.
    room.desk.jump(5 * 60 * 60 + 14 * 60 + 50).await;
    room.restart();
    room.tell().await;
    let code = "stale_quote";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 9 });
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!(attempts(&room.exits()), ["x0", "x1", "x2"]);
    assert_eq!(exit.state, CopyState::Rejected);
    let text = room.alerts().await.remove(0).alert.text;
    assert!(text.contains("The market is closed."), "{text}");
}

/// The token is refused, and the market closes during the wait after it.
#[tokio::test]
async fn the_clock_is_read_last_before_an_exit_leaves() {
    let mut room = Room::holding("closing_token", &["F1"], 75).await;
    trades_options(&room);
    // 15:44:58 in India.
    room.desk.jump(5 * 60 * 60 + 14 * 60 + 58).await;
    room.restart();
    room.tell().await;
    let code = "unauthorized";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 1 });
    let exit = room.sell("2", 75).await.remove(0);
    assert_eq!((room.exits().len(), room.position("F1")), (1, 75));
    assert_eq!(exit.state, CopyState::Rejected);
}

/// The first exit takes all that is held then. An entry fills meanwhile that
/// was given up before, and the lead is flat: its units need another exit.
#[tokio::test]
async fn what_is_owed_when_an_exit_ends_gets_the_next_one() {
    let room = Room::new("next_exit", &["F1"]).await;
    let state = tradinx_core::OrderState::Submitted;
    room.fake().script(Behaviour::UnknownSlice { state });
    let lost = room.desk.sent(75).await.remove(0);
    room.desk.follow_for(61).await;
    assert_eq!(room.desk.copy(&lost.id).await.state, CopyState::Unknown);
    let tag = room.desk.orders_of("F1")[0].order_tag.clone();
    let more = room.desk.lead("2", Side::Buy, 75).await;
    room.desk.send(&more).await;
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 75);
    room.fake().script(Behaviour::RestUnfilled);
    room.after(2, move |fake| {
        fake.settle(&tag, tradinx_fake_cirrus::Settlement::Filled);
    });
    room.after(5, |fake| {
        let tag = fake.orders().last().unwrap().order_tag.clone();
        fake.fill(&tag, 75);
    });

    let exit = room.sell("3", 150).await.remove(0);

    assert_eq!(end(&exit), (CopyState::Copied, 75, 75));
    let next = room.desk.copy(&format!("{}:next", exit.id)).await;
    assert_eq!(end(&next), (CopyState::Copied, 75, 75));
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 0));
}

#[tokio::test]
async fn a_price_that_comes_late_corrects_the_result() {
    let room = Room::holding("late_price", &["F1"], 75).await;
    room.fake().script(Behaviour::RestUnfilled);
    room.after(2, |fake| {
        let tag = fake.orders().last().unwrap().order_tag.clone();
        fake.hide_price(&tag);
        fake.fill(&tag, 75);
    });
    let exit = room.sell("2", 75).await.remove(0);
    let before = room.desk.book().await.held.remove(0).realised_today;
    // The price of the order itself stands in.
    assert_eq!(before, dec!(-75));
    let rows = room.desk.rows("F1").await.into_iter();
    let mut row = rows.max_by_key(|row| row.order_tag.clone()).unwrap();
    assert_eq!(row.average_price.unwrap_or_default(), 0.into());
    row.average_price = Some(dec!(110));

    room.desk.update("F1", row).await;

    let exit = room.desk.copy(&exit.id).await;
    assert_eq!(exit.average_price, Some(dec!(110)));
    let after = room.desk.book().await.held.remove(0).realised_today;
    // Bought at the limit of 101.
    assert_eq!(after, dec!(675));
}

/// A market order has no price of its own that could stand in.
#[tokio::test]
async fn units_without_any_price_book_no_result() {
    let room = Room::holding("no_price", &["F1"], 75).await;
    let code = "broker_outcome_unknown";
    room.fake()
        .script(Behaviour::RefuseTimes { code, times: 99 });
    let exit = room.sell("2", 75).await.remove(0);
    room.fake().clear_script();
    room.exit_unseen("market", 75).await;
    let rows = room.desk.rows("F1").await.into_iter();
    let mut row = rows.max_by_key(|row| row.created_at).unwrap();
    (row.price, row.average_price) = (dec!(0), None);
    room.desk.update("F1", row.clone()).await;

    room.follow().await;

    let held = room.desk.book().await.held.remove(0);
    assert_eq!((held.units, held.realised_today), (0, dec!(0)));

    row.average_price = Some(dec!(110));
    room.desk.update("F1", row).await;
    let exit = room.desk.copy(&exit.id).await;
    assert_eq!(exit.average_price, Some(dec!(110)));
    let held = room.desk.book().await.held.remove(0);
    assert_eq!(held.realised_today, dec!(675));
}

/// The text for the user, and what must never be in it.
#[tokio::test]
async fn an_alert_holds_no_token() {
    let room = Room::holding("no_token", &["F1"], 75).await;
    room.fake().disconnect(USER);
    room.sell("2", 75).await;
    let texts = format!("{:?}", room.alerts().await);
    for secret in room.fake().issued() {
        assert!(!texts.contains(&secret));
    }
}

/// The setup was switched off and on again, so the book is a new one and knows
/// nothing of what was held before. The lead has bought and sold `traded` units.
pub async fn turned_on_again(room: &Room, traded: i64) {
    begun_again(room, &[(Side::Buy, traded), (Side::Sell, traded)]).await;
}

/// The same after these orders of the lead, which have the numbers from 1 on.
pub async fn begun_again(room: &Room, traded: &[(Side, i64)]) {
    let desk = &room.desk;
    desk.change_setup(|setup| setup.state = SetupState::Off)
        .await;
    let setup = desk.setup().await;
    let (version, lead) = (desk.book().await.version, desk.rows("L1").await);
    assert!(lead.is_empty(), "the lead of these tests has no orders");
    let orders = (1..).zip(traded);
    let orders =
        orders.map(|(number, (side, units))| lead_order(&number.to_string(), *side, *units));
    let orders: Vec<LeadOrder> = orders.collect();
    let net = traded.iter().map(|(side, units)| side.sign() * units).sum();
    let new = Book::begin("S1", &orders, &[(key(INSTRUMENT), net)]);
    let store = &desk.ctx.store;
    let begun = store.create_book(&desk.lease, USER, &setup, Some(version), &new);
    begun.await.unwrap();
    desk.change_setup(|setup| setup.state = SetupState::On)
        .await;
}

#[tokio::test]
async fn an_exit_of_an_earlier_book_is_not_sent() {
    let room = Room::holding("old_book", &["F1"], 75).await;
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    turned_on_again(&room, 75).await;
    let exit = room.run(&copies).await.remove(0);
    let why = Some(SkipReason::TurnedOnAgain);
    assert_eq!((exit.state, exit.reason), (CopyState::Skipped, why));
    assert!(room.exits().is_empty());
    // Its units were never worked out.
    let text = room.text_of(AlertKind::LeftBehind).await;
    assert!(text.contains("I1 in account F1"), "{text}");
    let digits: String = text.chars().filter(char::is_ascii_digit).collect();
    assert_eq!(digits, "11", "only those of the names: {text}");
}

/// The follower is stopped as well, which is seen first.
#[tokio::test]
async fn units_of_an_earlier_book_are_told_when_the_follower_is_stopped() {
    let room = Room::holding("old_stopped", &["F1"], 75).await;
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    turned_on_again(&room, 75).await;
    let stop = |setup: &mut Setup| setup.followers[0].state = FollowerState::Stopped;
    room.desk.change_setup(stop).await;
    let exit = room.run(&copies).await.remove(0);
    assert_eq!(exit.reason, Some(SkipReason::FollowerStopped));
    room.text_of(AlertKind::LeftBehind).await;
}

/// The new book never knew the units, so that it holds nothing says nothing.
#[tokio::test]
async fn only_an_empty_account_ends_the_alert_about_an_earlier_book() {
    let room = Room::holding("old_alert", &["F1"], 75).await;
    let copies = room.desk.lead("2", Side::Sell, 75).await;
    turned_on_again(&room, 75).await;
    room.run(&copies).await;
    let bought = room.desk.lead("3", Side::Buy, 75).await;
    room.run(&bought).await;
    room.tell().await;
    room.sell("4", 75).await;
    assert_eq!((room.desk.held("F1").await, room.position("F1")), (0, 75));
    // The position is read with its time and is not flat.
    let bought = room.desk.lead("5", Side::Buy, 75).await;
    room.run(&bought).await;
    room.tell().await;
    room.lose_feed();
    room.sell("6", 75).await;
    assert_eq!(room.alert_kinds().await, [AlertKind::LeftBehind]);

    let bought = room.desk.lead("7", Side::Buy, 75).await;
    room.run(&bought).await;
    room.tell_apart().await;
    room.by_hand("F1", Side::Sell, 150);
    room.desk.pass(10).await;
    room.lose_feed();
    room.sell("8", 75).await;
    assert_eq!(room.position("F1"), 0);
    assert!(room.alerts().await.is_empty());
}

/// The new book has not counted that exit, so another price of it changes
/// nothing there.
#[tokio::test]
async fn a_late_price_changes_only_the_book_that_counted_it() {
    let room = Room::holding("old_price", &["F1"], 75).await;
    room.sell("2", 75).await;
    turned_on_again(&room, 75).await;
    let before = room.desk.book().await;
    let rows = room.desk.rows("F1").await.into_iter();
    let mut row = rows.max_by_key(|row| row.order_tag.clone()).unwrap();
    row.average_price = Some(dec!(110));
    row.broker_updated_at = row
        .broker_updated_at
        .map(|at| at + chrono::TimeDelta::seconds(1));
    room.desk.update("F1", row).await;
    assert_eq!(room.desk.book().await, before);
}
