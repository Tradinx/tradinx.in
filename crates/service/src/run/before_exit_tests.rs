use chrono::{DateTime, TimeDelta, Utc};
use serde_json::{json, Value};
use tradinx_cirrus::{OrderData, PositionRow};
use tradinx_core::AccountId;

use super::super::known::Known;
use crate::samples::key;

fn at(second: i64) -> DateTime<Utc> {
    let start: DateTime<Utc> = "2027-01-15T05:00:00Z".parse().unwrap();
    start + TimeDelta::seconds(second)
}

/// `app` is ours. `from` is the order that this one is a part of.
fn order(tag: &str, app: &str, (side, filled): (&str, i64), from: Option<&str>) -> OrderData {
    let from = from.map(|tag| json!({ "order_tag": tag, "order_id": "9", "quantity": 75 }));
    let row = json!({
        "order_tag": tag, "order_id": tag, "partner_client_id": app, "account": "F1",
        "instrument_token": "I1", "side": side, "product": "MIS", "quantity": 75,
        "price": 100, "state": "PARTIALLY_FILLED", "filled_qty": filled,
        "split_from": from, "created_at": at(0),
    });
    serde_json::from_value(row).unwrap()
}

struct Account(Known);

impl Account {
    /// An exit leaves at second 100, and the account showed these units before.
    fn after_exit_of(units: i64) -> Account {
        let account = Account(Known::default());
        account.shows(units);
        account.exit_leaves(100, true);
        account
    }

    fn shows(&self, units: i64) {
        let row: Value = json!({
            "account": "F1", "instrument_token": "I1", "tradingsymbol": "I1",
            "exchange": "NFO", "product": "MIS", "net_qty": units,
            "average_price": 100, "last_price": 100,
        });
        let row: PositionRow = serde_json::from_value(row).unwrap();
        self.0.take_positions(&f1(), &[row]);
    }

    fn hears(&self, second: i64, row: OrderData) {
        self.0.take(&f1(), &[row], false, (at(second), "app"));
    }

    fn exit_leaves(&self, second: i64, is_all_shown: bool) {
        let place = (&f1(), &key("I1"));
        self.0.exit_leaves(place, is_all_shown, at(second));
    }

    fn must_hold(&self, second: i64) -> Option<i64> {
        self.0.net_after_exit(&f1(), &key("I1"), at(second))
    }
}

fn f1() -> AccountId {
    AccountId("F1".into())
}

#[test]
fn an_exit_counts_before_the_account_shows_it() {
    let account = Account::after_exit_of(150);
    account.hears(102, order("O1", "app", ("SELL", 75), None));
    // Cirrus sends old quantities again.
    account.shows(150);
    assert_eq!(account.must_hold(103), Some(75));
}

/// What it shows can lack what we have bought there just before.
#[test]
fn an_exit_right_after_a_fill_says_nothing() {
    for (filled, is_all_shown, expected) in [
        (39, true, Some(75)),
        (40, true, None),
        (99, true, None),
        (39, false, None),
    ] {
        // Also when an earlier exit had left when all was shown.
        let account = Account::after_exit_of(75);
        account.hears(filled, order("O1", "app", ("BUY", 75), None));
        account.exit_leaves(100, is_all_shown);
        assert_eq!(account.must_hold(101), expected, "{filled} {is_all_shown}");
    }
}

#[test]
fn fills_from_before_the_exit_do_not_count() {
    let account = Account(Known::default());
    account.hears(10, order("O1", "app", ("BUY", 75), None));
    account.shows(75);
    account.exit_leaves(100, true);
    assert_eq!(account.must_hold(101), Some(75));
}

#[test]
fn the_parts_of_a_split_order_count_once() {
    let account = Account::after_exit_of(150);
    account.hears(101, order("O1", "app", ("SELL", 75), None));
    account.hears(102, order("P1", "app", ("SELL", 40), Some("O1")));
    account.hears(103, order("P2", "app", ("SELL", 35), Some("O1")));
    assert_eq!(account.must_hold(104), Some(75));
}

/// The account shows something else than an exit can explain, or it is flat and shows units
/// again.
#[test]
fn what_the_user_does_after_the_exit_is_not_overlooked() {
    for shown in [&[225][..], &[0, 75], &[-75, 75]] {
        let account = Account::after_exit_of(75);
        account.hears(101, order("O1", "app", ("SELL", 75), None));
        shown.iter().for_each(|units| account.shows(*units));
        assert_eq!(account.must_hold(102), None, "{shown:?}");
    }
    let account = Account::after_exit_of(75);
    account.hears(101, order("O1", "app", ("SELL", 75), None));
    account.hears(102, order("U1", "other", ("BUY", 75), None));
    assert_eq!(account.must_hold(103), None);
}

#[test]
fn after_a_while_the_account_is_believed() {
    let account = Account::after_exit_of(75);
    account.hears(110, order("O1", "app", ("SELL", 75), None));
    assert_eq!(account.must_hold(169), Some(0));
    assert_eq!(account.must_hold(170), None);
    // The next exit begins with what is shown then.
    account.exit_leaves(200, true);
    assert_eq!(account.must_hold(201), Some(75));
}

#[test]
fn nothing_is_known_after_the_connection_was_lost() {
    for is_all in [false, true] {
        let account = Account::after_exit_of(75);
        account.hears(101, order("O1", "app", ("SELL", 75), None));
        match is_all {
            true => account.0.forget_all_positions(),
            false => account.0.forget_positions(&f1()),
        }
        account.shows(75);
        assert_eq!(account.must_hold(101), None);
    }
}
