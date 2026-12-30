//! "Done" when the position of the lead has changed without an order. Nobody sells
//! anything for it.

use chrono::TimeDelta;
use serde_json::json;
use tradinx::alerts::AlertKind;
use tradinx::run::{NotReady, TakeLeadError, TakenOver};
use tradinx_core::{Copy, NotYet, OrderState, SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeInstrument, Settlement};

use crate::exit_now::{pressed, until_position};
use crate::house::*;
use crate::lead_position::{change_lead, changed, resting, until_told};
use crate::old_units::old_and_new;
use crate::world::USER;
use crate::world::{DAY, HOUR};

type Answer = Result<TakenOver, TakeLeadError>;

/// The user has seen that the lead holds this, and chooses "Done".
pub async fn done(house: &House, service: &Service, seen: i64) -> Answer {
    let runner = service.runner.clone();
    let asked = tokio::spawn(async move {
        let key = key(INSTRUMENT);
        runner.take_lead_position(USER, "S1", &key, seen).await
    });
    house.answered(asked).await
}

fn only_by_hand(units: &[(&str, i64)]) -> Answer {
    let units = units.iter().map(|(name, units)| (account(name), *units));
    Ok(TakenOver {
        only_by_hand: units.collect(),
    })
}

/// The units of F1 that go only when the user asks for it.
pub async fn by_hand(house: &House) -> i64 {
    let rows = house.book().await.unwrap().by_hand;
    rows.iter().map(|row| row.units).sum()
}

async fn of_the_lead(house: &House) -> i64 {
    let nets = house.book().await.unwrap().lead_net;
    nets.iter().map(|(_, units)| units).sum()
}

/// The login of F1 ends and comes back, the feed begins anew, the service starts
/// again, and the market opens on Monday.
async fn all_that_asks_for_exits(house: &House, service: Service) -> Service {
    house.change_account("F1", |row| row.status = "login_required");
    house.looked_at().await;
    house.change_account("F1", |row| row.status = "ready");
    house.looked_at().await;
    house.new_stream().await;
    house.looked_at().await;
    house.until_tomorrow().await;
    service.stop().await;
    // 08:30, and then 10:00.
    house.world.time.pass(2 * DAY + 8 * HOUR + HOUR / 2);
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    house.world.time.pass(HOUR + HOUR / 2);
    house.looked_at().await;
    house.looked_at().await;
    service
}

/// The lead holds something else than its 150. What followers hold too much stays,
/// whatever happens, until the user chooses "Exit now".
#[tokio::test]
async fn units_that_the_lead_does_not_hold_any_more_wait_for_the_user() {
    let cases = [
        ("flat", 0, 0),
        ("less", 75, 75),
        ("more", 225, 150),
        ("turned", -75, 0),
    ];
    for (name, real, still_copied) in cases {
        let (house, service) = House::at_night(&format!("take_{name}"), &["F1"]).await;
        house.lead(Side::Buy, 150);
        house.until_held("F1", 150).await;
        change_lead(&house, real - 150);
        until_told(&house, true).await;
        let sent = house.sends();

        let answer = done(&house, &service, real).await;

        let too_many = 150 - still_copied;
        let expected = match too_many {
            0 => only_by_hand(&[]),
            _ => only_by_hand(&[("F1", too_many)]),
        };
        assert_eq!(answer, expected, "{name}");
        assert_eq!(changed(&house).await, None);
        let now = (house.held("F1").await, by_hand(&house).await);
        assert_eq!(now, (still_copied, too_many), "{name}");
        assert_eq!(of_the_lead(&house).await, real);
        let is_named = house.alert(AlertKind::ExitNeeded).await;
        let named = is_named.and_then(|row| row.alert.units);
        assert_eq!(named, Some(too_many).filter(|units| *units > 0), "{name}");

        let service = all_that_asks_for_exits(&house, service).await;

        assert_eq!((house.sends(), house.position("F1")), (sent, 150), "{name}");
        let now = (house.held("F1").await, by_hand(&house).await);
        assert_eq!(now, (still_copied, too_many), "{name}");
        assert_eq!(changed(&house).await, None, "{name}");

        let answer = pressed(&house, &service).await;

        assert_eq!(answer.is_ok(), too_many > 0, "{name}");
        until_position(&house, still_copied).await;
        house
            .pass_until("units are still counted", || async {
                by_hand(&house).await == 0
            })
            .await;
        house.looked_at().await;
        let now = (house.held("F1").await, house.position("F1"));
        assert_eq!(now, (still_copied, still_copied), "{name}");
        assert!(house.alert(AlertKind::ExitNeeded).await.is_none(), "{name}");
    }
}

/// The units that the lead has in addition are its own.
#[tokio::test]
async fn copying_goes_on_from_what_the_lead_holds() {
    let (house, service) = House::holding("take_goes_on", &["F1"], 75).await;
    change_lead(&house, 75);
    until_told(&house, true).await;
    assert_eq!(done(&house, &service, 150).await, only_by_hand(&[]));

    house.lead(Side::Buy, 75);
    house.until_held("F1", 150).await;
    house.lead(Side::Sell, 225);

    house.until_held("F1", 0).await;
    house.pass(40).await;
    house.looked_at().await;
    assert_eq!((house.position("L1"), changed(&house).await), (0, None));
}

/// What the lead holds has changed since the user has looked, so nothing is done.
#[tokio::test]
async fn another_position_than_the_user_has_seen_changes_nothing() {
    let (house, service) = House::holding("take_other", &["F1"], 150).await;
    change_lead(&house, -75);
    until_told(&house, true).await;
    let seen = changed(&house).await.unwrap().alert.lead_holds;
    assert_eq!(seen, Some(75));
    let before = house.book().await;
    change_lead(&house, -75);

    let answer = done(&house, &service, 75).await;

    assert_eq!(answer, Err(TakeLeadError::Changed { held: 0 }));
    let units = |book: Option<tradinx_core::Book>| book.map(|book| (book.held, book.by_hand));
    assert_eq!(units(house.book().await), units(before));
    assert!(changed(&house).await.is_some());
    assert_eq!(
        done(&house, &service, 0).await,
        only_by_hand(&[("F1", 150)])
    );
    // The second click.
    assert_eq!(
        done(&house, &service, 0).await,
        only_by_hand(&[("F1", 150)])
    );
    assert_eq!(house.position("F1"), 150);
}

/// The position has the fill already. When the order gets its ID later, it must not
/// count as a new one. It can also be one from the evening before, which has filled in
/// the morning and is over.
#[tokio::test]
async fn an_order_of_the_lead_without_an_id_holds_it_up_until_the_next_day() {
    let both = |hours: i64| [(Side::Sell, hours), (Side::Buy, hours)];
    for (side, hours) in [both(0), both(24)].concat() {
        let name = format!("take_unnamed_{side:?}_{hours}").to_lowercase();
        let (house, service) = House::at_night(&name, &["F1"]).await;
        house.lead(Side::Buy, 75);
        house.until_held("F1", 75).await;
        let mut row = resting(&house, "FILLED");
        row["order_id"] = json!(null);
        row["filled_qty"] = json!(25);
        let now = house.world.db.clock.now();
        row["created_at"] = json!(now - TimeDelta::hours(hours));
        row["broker_updated_at"] = json!(now);
        row["side"] = json!(match side {
            Side::Buy => "BUY",
            Side::Sell => "SELL",
        });
        house.fake().push_order("L1", &row.to_string());
        change_lead(&house, side.sign() * 25);
        until_told(&house, true).await;
        let real = 75 + side.sign() * 25;

        let answer = done(&house, &service, real).await;

        let refused = TakeLeadError::NotReady(NotReady::OrderNotUsable);
        assert_eq!(answer, Err(refused.clone()));
        assert!(refused.to_string().contains("on the next trading day"));
        assert_eq!((house.held("F1").await, by_hand(&house).await), (75, 0));
        assert!(changed(&house).await.is_some());
    }
}

/// Only what the lead does in this contract matters.
#[tokio::test]
async fn a_lead_that_trades_something_else_does_not_hold_it_up() {
    let (house, service) = House::holding("take_busy", &["F1"], 75).await;
    change_lead(&house, -75);
    until_told(&house, true).await;
    let runner = service.runner.clone();
    let asked = tokio::spawn(async move {
        let key = key(INSTRUMENT);
        runner.take_lead_position(USER, "S1", &key, 0).await
    });
    while !asked.is_finished() {
        house.lead_of("L1", OTHER, Side::Buy, 75);
        house.pass_with_looks(1).await;
    }
    assert_eq!(asked.await.unwrap(), only_by_hand(&[("F1", 75)]));
}

/// Nobody can say yet what F1 will hold.
#[tokio::test]
async fn an_entry_on_its_way_holds_it_up() {
    let (house, service) = House::holding("take_waits", &["F1"], 75).await;
    house.fake().script(Behaviour::UnknownSlice {
        state: OrderState::Unknown,
    });
    house.lead(Side::Buy, 75);
    house
        .until("the entry was not sent", || async {
            house.orders_of("F1").len() == 2
        })
        .await;
    change_lead(&house, -150);

    // Not after more time: the entry is given up after a minute.
    let answer = done(&house, &service, 0).await;

    assert_eq!(answer, Err(TakeLeadError::NotYet(NotYet::OnItsWay)));
    let tag = house.orders_of("F1")[1].order_tag.clone();
    house.fake().settle(&tag, Settlement::Filled);
    house
        .pass_until("the entry is not over", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    assert_eq!(
        done(&house, &service, 0).await,
        only_by_hand(&[("F1", 150)])
    );
}

/// The book still has units of an older contract with the same number. On its last
/// day the new contract has what the lead really holds, and that stays for the day.
#[tokio::test]
async fn what_the_user_has_confirmed_does_not_end_with_the_old_contract() {
    let (house, service) = old_and_new("take_old").await;
    let today = house.day().to_string();
    let change = |found: &mut FakeInstrument| found.expiry = Some(today.clone());
    house.fake().change_instrument(INSTRUMENT, change);
    until_told(&house, true).await;

    let answer = done(&house, &service, 75).await;

    assert_eq!(answer, only_by_hand(&[("F1", 75)]));
    house.pass(40).await;
    house.looked_at().await;
    assert_eq!(
        (of_the_lead(&house).await, changed(&house).await),
        (75, None)
    );
    house.lead(Side::Sell, 75);
    house
        .pass_until("the exit is missing", || async {
            house.held("F1").await == 0 && house.open_copies().await.is_empty()
        })
        .await;
    assert_eq!((house.position("F1"), by_hand(&house).await), (0, 75));
}

/// It is off, and the units are still in its book.
#[tokio::test]
async fn it_works_for_a_setup_that_is_off_too() {
    let (house, service) = House::holding("take_off", &["F1"], 75).await;
    change_lead(&house, -75);
    until_told(&house, true).await;
    house
        .change_setup(|setup| setup.state = SetupState::Off)
        .await;
    house.looked_at().await;

    let answer = done(&house, &service, 0).await;

    assert_eq!(answer, only_by_hand(&[("F1", 75)]));
    assert_eq!((house.position("F1"), changed(&house).await), (75, None));
}

/// The setup is only known here as one that is off.
#[tokio::test]
async fn a_setup_that_does_not_exist_and_a_lost_access_are_said() {
    let (house, service) = House::on("take_none", &["F1"]).await;
    let runner = service.runner.clone();
    let asked = tokio::spawn(async move {
        let key = key(INSTRUMENT);
        runner.take_lead_position(USER, "S9", &key, 0).await
    });
    assert_eq!(house.answered(asked).await, Err(TakeLeadError::NotFound));

    house.fake().script(Behaviour::RevokeAccess);
    house.until_alert(AlertKind::AccessRemoved).await;
    let answer = done(&house, &service, 0).await;
    assert_eq!(answer, Err(TakeLeadError::AccessRemoved));
}

/// Whoever asked would not know that it was done.
#[tokio::test]
async fn nothing_is_taken_over_for_a_caller_that_has_gone() {
    let (house, service) = House::holding("take_gone", &["F1"], 75).await;
    change_lead(&house, -75);
    until_told(&house, true).await;
    let runner = service.runner.clone();
    let asked = tokio::spawn(async move {
        let key = key(INSTRUMENT);
        runner.take_lead_position(USER, "S1", &key, 0).await
    });
    house.pass(2).await;
    assert!(!asked.is_finished());
    asked.abort();
    assert!(asked.await.unwrap_err().is_cancelled());
    house.pass(40).await;
    house.looked_at().await;
    assert_eq!((house.held("F1").await, by_hand(&house).await), (75, 0));
    assert!(changed(&house).await.is_some());
    let open: Vec<Copy> = house.open_copies().await;
    assert_eq!(open, []);
}

/// An order for after the market has closed is made in the evening and fills in the
/// morning. The position has the fill at once, and the feed tells the order later.
#[tokio::test]
async fn a_fill_of_an_order_from_the_evening_before_is_waited_for() {
    for (side, hours) in [(Side::Buy, 0), (Side::Buy, 14), (Side::Sell, 14)] {
        let units = |units: i64| side.sign() * units;
        let (house, service) = House::on(&format!("take_amo_{side:?}_{hours}"), &["F1"]).await;
        house.lead(side, 150);
        house.until_held("F1", units(150)).await;
        let made = house.world.db.clock.now() - TimeDelta::hours(hours);
        let closes = |filled: i64, state: &str| {
            let mut row = resting(&house, state);
            row["side"] = json!(if side == Side::Buy { "SELL" } else { "BUY" });
            row["quantity"] = json!(75);
            row["filled_qty"] = json!(filled);
            row["created_at"] = json!(made);
            let is_new = filled > 0;
            let changed = if is_new {
                house.world.db.clock.now()
            } else {
                made
            };
            row["broker_updated_at"] = json!(changed);
            house.fake().push_order("L1", &row.to_string());
        };
        closes(0, "OPEN");
        house.looked_at().await;
        change_lead(&house, units(-75));
        until_told(&house, true).await;

        let answer = done(&house, &service, units(75)).await;

        assert_eq!(
            answer,
            Err(TakeLeadError::NotReady(NotReady::LeadIsTrading)),
            "{side:?} {hours}"
        );
        closes(75, "FILLED");
        house.until_held("F1", units(75)).await;
        house.pass(150).await;
        house.looked_at().await;
        let held = (house.held("F1").await, by_hand(&house).await);
        assert_eq!(
            (held, of_the_lead(&house).await),
            ((units(75), 0), units(75))
        );
    }
}
