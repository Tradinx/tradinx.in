use rust_decimal_macros::dec;
use tradinx_cirrus::{OrderSide, ProductCode, SplitFrom};
use tradinx_core::ExitTry;

use super::super::samples::exit;
use super::super::still_open::still_open;
use super::*;

fn order(tag: &str, units: i64, filled: i64) -> OrderData {
    OrderData {
        order_tag: tag.into(),
        order_id: Some(format!("B-{tag}")),
        client_tag: None,
        partner_client_id: Some("app".into()),
        split_from: None,
        account: exit().follower,
        instrument_token: exit().key.instrument,
        instrument_type: None,
        lot_size: Some(75),
        side: OrderSide::Sell,
        product: ProductCode::Mis,
        quantity: units,
        price: Decimal::ZERO,
        state: match filled == units {
            true => OrderState::Filled,
            false => OrderState::Open,
        },
        filled_qty: filled,
        average_price: Some(dec!(100)),
        status_message: None,
        broker_updated_at: None,
        created_at: Default::default(),
    }
}

/// Its one try gave these orders.
fn sent(tags: &[&str], ids: &[&str], placed_units: i64) -> Copy {
    let texts = |all: &[&str]| all.iter().map(|text| text.to_string()).collect();
    Copy {
        tries: vec![ExitTry {
            units: 150,
            placed_units,
            is_answered: true,
            order_tags: texts(tags),
            order_ids: texts(ids),
            ..ExitTry::default()
        }],
        ..exit()
    }
}

/// Its tag can be saved before what it has filled.
#[test]
fn a_known_order_is_only_counted_when_its_units_are_in_the_copy() {
    let copy = sent(&["T1"], &[], 150);
    let rows = [order("T1", 150, 75), order("T2", 150, 150)];
    let filled = |filled_units| Copy {
        filled_units,
        ..copy.clone()
    };
    assert!(!is_counted(&filled(0), &rows));
    assert!(is_counted(&filled(75), &rows));
}

#[test]
fn only_orders_of_its_own_tries_count() {
    let copy = sent(&["T1"], &["B-T2"], 150);
    let rows = [
        order("T1", 75, 75),
        order("T2", 75, 25),
        order("T3", 75, 75),
    ];
    let progress = progress(&copy, &rows);
    assert_eq!((progress.filled_units, progress.is_finished), (100, false));
    let open = OpenOrder {
        order_id: "B-T2".into(),
        units: 50,
    };
    assert_eq!(progress.open, [open]);
}

#[test]
fn an_order_that_has_not_shown_up_is_waited_for() {
    let copy = sent(&["T1", "T2"], &[], 150);
    assert!(!progress(&copy, &[]).is_finished);
    assert!(!progress(&copy, &[order("T1", 75, 75)]).is_finished);
    let both = [order("T1", 75, 75), order("T2", 75, 75)];
    assert!(progress(&copy, &both).is_finished);
}

/// The whole order is still known when its first part arrives.
#[test]
fn a_split_order_counts_once() {
    let part = |tag: &str, units, filled| OrderData {
        split_from: Some(SplitFrom {
            order_id: Some("B-T1".into()),
            order_tag: "T1".into(),
            quantity: 150,
        }),
        ..order(tag, units, filled)
    };
    let copy = sent(&["T1"], &[], 150);
    let first = [order("T1", 150, 75), part("T9", 75, 75)];
    let progress_of = |rows: &[OrderData]| {
        let progress = progress(&copy, rows);
        (progress.filled_units, progress.is_finished)
    };
    assert_eq!(progress_of(&first), (75, false));
    let all = [part("T1", 75, 75), part("T9", 75, 75)];
    assert_eq!(progress_of(&all), (150, true));
}

/// A market order has the price 0. Counted like that, it would look like a very
/// large loss until the broker says the price.
#[test]
fn a_missing_price_is_never_zero() {
    let hidden = OrderData {
        average_price: None,
        ..order("T1", 75, 75)
    };
    let rows = [hidden, order("T2", 75, 75)];
    let progress = progress(&sent(&["T1", "T2"], &[], 150), &rows);
    assert!(!progress.is_priced);
    assert_eq!(progress.average_price(dec!(90)), Some(dec!(95)));
}

#[test]
fn a_stand_in_never_replaces_a_price() {
    let copy = Copy {
        filled_units: 75,
        average_price: Some(dec!(110)),
        ..sent(&["T1"], &[], 75)
    };
    let hidden = OrderData {
        average_price: None,
        ..order("T1", 75, 75)
    };
    let counted = |row| {
        let progress = progress(&copy, &[row]);
        updated(&copy, &progress, progress.average_price(dec!(90))).average_price
    };
    assert_eq!(counted(hidden), Some(dec!(110)));
    assert_eq!(counted(order("T1", 75, 75)), Some(dec!(100)));
}

/// A broker counts its IDs from the start again each day, and each segment can
/// have its own.
#[test]
fn an_id_alone_is_not_enough() {
    let copy = sent(&[], &["B-T1"], 75);
    let same = order("T1", 75, 75);
    assert!(is_of(&copy, &same));
    let next_day = OrderData {
        created_at: same.created_at + chrono::TimeDelta::days(1),
        ..same.clone()
    };
    let instrument = OrderData {
        instrument_token: tradinx_core::InstrumentId("I2".into()),
        ..same.clone()
    };
    let product = OrderData {
        product: ProductCode::Delivery,
        ..same.clone()
    };
    let side = OrderData {
        side: OrderSide::Buy,
        ..same.clone()
    };
    let account = OrderData {
        account: tradinx_core::AccountId("G".into()),
        ..same
    };
    for other in [next_day, instrument, product, side, account] {
        assert!(!is_of(&copy, &other), "{other:?}");
    }
}

#[test]
fn an_unknown_exit_stays_so_until_every_try_is_known() {
    let state = |second: ExitTry| {
        let first = sent(&["T1"], &[], 75);
        let copy = Copy {
            state: CopyState::Unknown,
            tries: vec![first.tries[0].clone(), second],
            ..first
        };
        let progress = progress(&copy, &[order("T1", 75, 75)]);
        updated(&copy, &progress, None).state
    };
    let answered = ExitTry {
        is_answered: true,
        ..ExitTry::default()
    };
    let lost_part = ExitTry {
        refusal: Some("part_unknown".into()),
        ..answered.clone()
    };
    assert_eq!(state(ExitTry::default()), CopyState::Unknown);
    assert_eq!(state(lost_part), CopyState::Unknown);
    assert_eq!(state(answered), CopyState::PartlyCopied);
}

/// Two tries for the same units have filled, and the exit is for 150.
#[test]
fn units_beyond_those_of_the_exit_count_with_their_price() {
    let copy = sent(&["T1", "T2"], &[], 225);
    let dear = OrderData {
        average_price: Some(dec!(130)),
        ..order("T2", 75, 75)
    };
    let progress = progress(&copy, &[order("T1", 150, 150), dear]);
    let after = updated(&copy, &progress, progress.average_price(dec!(0)));
    assert_eq!((after.units, after.filled_units), (150, 225));
    assert_eq!(after.average_price, Some(dec!(110)));
}

/// 75 have filled, also before they are counted. The last try is for 75 more.
#[test]
fn a_try_is_due_only_while_its_units_are_left() {
    let copy = |filled_units, units| Copy {
        filled_units,
        tries: vec![
            sent(&["T1"], &[], 150).tries.remove(0),
            ExitTry {
                units,
                ..ExitTry::default()
            },
        ],
        ..exit()
    };
    let rows = |filled| [order("T1", 150, filled)];
    assert!(is_still_due(&copy(75, 75), &rows(75)));
    assert!(!is_still_due(&copy(75, 75), &rows(150)));
    assert!(!is_still_due(&copy(75, 150), &rows(75)));
    // The feed says nothing of the time before a restart.
    assert!(!is_still_due(&copy(75, 150), &[]));
}

/// The broker may not have given it an ID yet. One that is over is not open,
/// however little it has filled.
#[test]
fn an_order_can_still_fill_until_its_state_is_final() {
    let copy = sent(&["T1"], &[], 150);
    for (state, open_units) in [
        (OrderState::Submitted, Some(75)),
        (OrderState::Open, Some(75)),
        (OrderState::Cancelled, None),
    ] {
        let row = OrderData {
            order_id: None,
            state,
            ..order("T1", 150, 75)
        };
        let open = still_open(&copy, &[row], Default::default());
        let open = open.first().map(|order| order.open_units);
        assert_eq!(open, open_units, "{state:?}");
    }
}
