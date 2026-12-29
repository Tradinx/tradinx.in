use serde_json::json;

use super::*;
use crate::samples::key;

fn at(second: i64) -> DateTime<Utc> {
    let start: DateTime<Utc> = "2027-01-15T05:00:00Z".parse().unwrap();
    start + TimeDelta::seconds(second)
}

/// So many of 75 units have filled, and the broker says this time.
fn row(filled: i64, time: Option<DateTime<Utc>>) -> OrderData {
    let row = json!({
        "order_tag": "O1", "order_id": "7", "partner_client_id": "app", "account": "F1",
        "instrument_token": "I1", "side": "BUY", "product": "MIS", "quantity": 75,
        "price": 100, "state": "PARTIALLY_FILLED", "filled_qty": filled,
        "broker_updated_at": time, "created_at": at(0),
    });
    serde_json::from_value(row).unwrap()
}

/// The last fill after these rows, each heard at its second. It is asked for at 60.
fn last_fill(heard: &[(i64, OrderData)]) -> Option<DateTime<Utc>> {
    let (known, account) = (Known::default(), AccountId("F1".into()));
    for (second, row) in heard {
        known.take(
            &account,
            std::slice::from_ref(row),
            false,
            (at(*second), "app"),
        );
    }
    known.last_fill(&account, &key("I1"), at(60))
}

#[test]
fn a_fill_is_from_no_later_than_when_it_was_heard() {
    let far_ahead = at(0) + TimeDelta::minutes(330);
    for time in [None, Some(far_ahead)] {
        let first = (10, row(25, time));
        assert_eq!(last_fill(std::slice::from_ref(&first)), Some(at(10)));
        // Heard again, and nothing has filled since.
        let again = [first.clone(), (20, row(25, time))];
        assert_eq!(last_fill(&again), Some(at(10)));
        let more = [first, (20, row(50, time))];
        assert_eq!(last_fill(&more), Some(at(20)));
    }
    assert_eq!(last_fill(&[(10, row(25, Some(at(8))))]), Some(at(8)));
    // Nobody hears of a fill before it. This clock is ahead.
    assert_eq!(last_fill(&[(10, row(25, Some(at(30))))]), Some(at(10)));
    assert_eq!(last_fill(&[(10, row(0, None))]), None);
}
