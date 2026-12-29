use chrono::{DateTime, TimeDelta, Utc};
use rust_decimal_macros::dec;
use tradinx_cirrus::{OrderSide, ProductCode, SplitFrom};
use tradinx_core::{AccountId, CopyState, InstrumentId, PositionKey, Product, Side};

use super::*;

const TAG: &str = "tdx-1";

fn at() -> DateTime<Utc> {
    "2027-01-15T05:00:00Z".parse().unwrap()
}

fn entry(units: i64) -> Copy {
    Copy {
        id: "C1".into(),
        setup_id: "S1".into(),
        fill_id: "F1".into(),
        lead_order_id: "20270115-1".into(),
        follower: AccountId("A1".into()),
        key: PositionKey {
            instrument: InstrumentId("I1".into()),
            product: Product::Mis,
        },
        kind: CopyKind::Entry {
            limit: Some(dec!(101)),
        },
        side: Side::Buy,
        units,
        lot_size: 75,
        state: CopyState::Sent,
        reason: None,
        message: None,
        client_tag: Some(TAG.into()),
        order_ids: vec![],
        refused: vec![],
        tries: vec![],
        filled_units: 0,
        average_price: None,
        attempt: 0,
        created_at: at(),
        sent_at: Some(at()),
        is_written_off: false,
        still_open: Vec::new(),
        found_gone: 0,
        closed_late: 0,
        never_placed: 0,
        closed_too_many: 0,
        maybe_too_many: 0,
        known_too_many: 0,
        is_left_behind: false,
        asked_while: None,
    }
}

/// An order of `units` with `filled` of them.
fn row(tag: &str, units: i64, filled: i64, state: OrderState) -> OrderData {
    OrderData {
        order_tag: tag.into(),
        order_id: Some(format!("B-{tag}")),
        client_tag: Some(TAG.into()),
        partner_client_id: None,
        split_from: None,
        account: AccountId("A1".into()),
        instrument_token: InstrumentId("I1".into()),
        instrument_type: None,
        lot_size: Some(75),
        side: OrderSide::Buy,
        product: ProductCode::Mis,
        quantity: units,
        price: dec!(101),
        state,
        filled_qty: filled,
        average_price: (filled > 0).then_some(dec!(100)),
        status_message: None,
        broker_updated_at: Some(at()),
        created_at: at(),
    }
}

fn part(tag: &str, units: i64, filled: i64, state: OrderState) -> OrderData {
    let from = SplitFrom {
        order_id: Some("B-placed".into()),
        order_tag: "T1".into(),
        quantity: 840,
    };
    OrderData {
        order_id: Some(format!("B-part-{tag}")),
        split_from: Some(from),
        ..row(tag, units, filled, state)
    }
}

fn refused(tag: Option<&str>, units: i64) -> Refused {
    Refused {
        order_tag: tag.map(str::to_string),
        units,
    }
}

/// Filled units, and whether it is finished.
fn seen(copy: &Copy, rows: &[OrderData]) -> (i64, bool) {
    let progress = match_entry(copy, rows).unwrap();
    (progress.filled_units, progress.is_finished)
}

use OrderState::{Cancelled, Filled, Open, PartiallyFilled, Rejected, Submitted, Unknown};

#[test]
fn slices_are_added_up() {
    let mut second = row("T2", 75, 75, Filled);
    second.average_price = Some(dec!(101));
    let rows = [row("T1", 150, 150, Filled), second];
    let progress = match_entry(&entry(225), &rows).unwrap();
    assert_eq!(progress.order_ids, ["B-T1", "B-T2"]);
    assert_eq!((progress.filled_units, progress.is_finished), (225, true));
    let average = progress.average_price.unwrap();
    assert_eq!(average.round_dp(6), dec!(100.333333));
}

#[test]
fn nothing_is_known_without_an_order_of_its_own() {
    let copy = entry(75);
    let mut foreign = row("T1", 75, 75, Filled);
    foreign.client_tag = Some("tdx-2".into());
    let mut elsewhere = row("T2", 75, 75, Filled);
    elsewhere.account = AccountId("A2".into());
    let mut untagged = row("T3", 75, 75, Filled);
    untagged.client_tag = None;
    assert_eq!(match_entry(&copy, &[foreign, elsewhere, untagged]), None);
    assert_eq!(match_entry(&copy, &[]), None);
    let unsent = Copy {
        client_tag: None,
        ..copy
    };
    assert_eq!(match_entry(&unsent, &[row("T1", 75, 75, Filled)]), None);
}

#[test]
fn it_is_finished_only_when_every_order_is_over_and_the_units_are_all_there() {
    let copy = entry(150);
    let filled = || row("T1", 75, 75, Filled);
    for (rows, is_finished) in [
        (vec![filled()], false),
        (vec![filled(), row("T2", 75, 0, Open)], false),
        (vec![filled(), row("T2", 75, 0, Unknown)], false),
        (vec![filled(), row("T2", 75, 0, Submitted)], false),
        // Filled, but the units have not arrived yet.
        (vec![filled(), row("T2", 75, 50, Filled)], false),
        (vec![filled(), row("T2", 75, 0, Cancelled)], true),
        (vec![filled(), row("T2", 75, 75, Filled)], true),
        (vec![filled(), row("T2", 150, 0, Cancelled)], false),
    ] {
        let progress = match_entry(&copy, &rows).unwrap();
        assert_eq!(progress.is_finished, is_finished, "{rows:?}");
    }
}

#[test]
fn an_old_state_after_a_newer_one_changes_nothing() {
    let copy = entry(75);
    let states = [
        row("T1", 75, 0, Submitted),
        row("T1", 75, 0, Open),
        row("T1", 75, 25, PartiallyFilled),
        row("T1", 75, 75, Filled),
    ];
    let mut unacknowledged = states[0].clone();
    unacknowledged.order_id = None;
    let backwards = states.iter().rev().cloned().chain([unacknowledged]);
    let backwards: Vec<_> = backwards.collect();
    assert_eq!(seen(&copy, &backwards), (75, true));
    assert_eq!(seen(&copy, &states), (75, true));
}

#[test]
fn a_cancel_that_crosses_with_a_fill_keeps_the_fill() {
    let copy = entry(75);
    let cancelled = row("T1", 75, 50, Cancelled);
    let before = row("T1", 75, 25, PartiallyFilled);
    assert_eq!(seen(&copy, &[cancelled, before]), (50, true));
}

/// The first part keeps the tag of the whole order.
#[test]
fn the_parts_of_a_split_order_count_once_in_any_order() {
    let copy = entry(840);
    let whole = row("T1", 840, 400, PartiallyFilled);
    let first = part("T1", 500, 500, Filled);
    let second = part("T2", 340, 340, Filled);
    let all = [&whole, &first, &second];
    for order in [
        [0, 1, 2],
        [0, 2, 1],
        [1, 0, 2],
        [1, 2, 0],
        [2, 0, 1],
        [2, 1, 0],
    ] {
        let rows = order.map(|at| all[at].clone());
        assert_eq!(seen(&copy, &rows), (840, true), "{order:?}");
        // On the way there it is never too much, and only finished with both
        // parts.
        for length in 1..3 {
            let (filled, is_finished) = seen(&copy, &rows[..length]);
            let has_parts = !order[..length].contains(&0) && length == 2;
            assert!(filled <= 840, "{order:?} {length}");
            assert_eq!(is_finished, has_parts, "{order:?} {length}");
        }
    }
    // Only the parts can be cancelled.
    let open = [whole, part("T1", 500, 100, PartiallyFilled)];
    let progress = match_entry(&copy, &open).unwrap();
    let wanted = OpenOrder {
        order_id: "B-part-T1".into(),
        units: 400,
    };
    assert_eq!(progress.open, [wanted]);
}

/// The whole order has filled 400, and only the second part is known.
#[test]
fn a_whole_order_does_not_count_next_to_its_part() {
    let copy = entry(840);
    let rows = [
        row("T1", 840, 400, PartiallyFilled),
        part("T2", 340, 340, Filled),
    ];
    assert_eq!(seen(&copy, &rows), (340, false));
}

#[test]
fn a_part_without_a_client_tag_is_found_by_its_whole_order() {
    let copy = entry(840);
    let mut second = part("T2", 340, 340, Filled);
    second.client_tag = None;
    let rows = [second, part("T1", 500, 500, Filled)];
    assert_eq!(seen(&copy, &rows), (840, true));
}

#[test]
fn refused_units_count_once() {
    let rejected = |tag| {
        let mut row = row(tag, 75, 0, Rejected);
        row.status_message = Some("no margin".into());
        row
    };
    let other = || row("T2", 75, 75, Filled);
    for tag in [None, Some("T1")] {
        let copy = Copy {
            refused: vec![refused(tag, 75)],
            message: Some("refused".into()),
            ..entry(150)
        };
        // With and without the refused one in the order book.
        assert_eq!(seen(&copy, &[other()]), (75, true), "{tag:?}");
        let rows = [other(), rejected("T1")];
        assert_eq!(seen(&copy, &rows), (75, true), "{tag:?}");
        let progress = match_entry(&copy, &rows).unwrap();
        assert_eq!(progress.order_ids, ["B-T2"], "{tag:?}");
        assert!(!progress.is_refused);
    }
}

/// One slice was refused at once and another accepted, and the exchange rejects
/// that one too.
#[test]
fn an_accepted_order_that_is_rejected_is_not_the_refused_slice() {
    let copy = Copy {
        refused: vec![refused(None, 75)],
        order_ids: vec!["B-T2".into()],
        ..entry(150)
    };
    let progress = match_entry(&copy, &[row("T2", 75, 0, Rejected)]).unwrap();
    assert!(progress.is_finished && progress.is_refused);
    assert_eq!(progress.filled_units, 0);
}

#[test]
fn an_entry_that_was_refused_as_a_whole_is_finished_without_an_order() {
    let copy = Copy {
        refused: vec![refused(None, 75), refused(Some("T2"), 75)],
        message: Some("no margin".into()),
        ..entry(150)
    };
    let progress = match_entry(&copy, &[]).unwrap();
    assert!(progress.is_finished && progress.is_refused);
    assert_eq!(progress.message.as_deref(), Some("no margin"));
    let half = Copy {
        refused: vec![refused(None, 75)],
        ..copy
    };
    let progress = match_entry(&half, &[]).unwrap();
    assert!(!progress.is_finished && !progress.is_refused);
}

#[test]
fn the_limit_stands_in_for_a_price_that_is_not_known() {
    for unknown in [None, Some(dec!(0))] {
        let mut hidden = row("T1", 75, 75, Filled);
        hidden.average_price = unknown;
        let rows = [hidden, row("T2", 75, 75, Filled)];
        let progress = match_entry(&entry(150), &rows).unwrap();
        assert_eq!(progress.average_price, Some(dec!(100.5)));
    }
}

/// The user made the order larger at the broker. Only what was copied counts.
#[test]
fn more_than_was_asked_for_is_never_counted() {
    let progress = match_entry(&entry(75), &[row("T1", 150, 150, Filled)]).unwrap();
    assert_eq!((progress.filled_units, progress.is_finished), (75, false));
}

#[test]
fn the_newest_row_is_the_one_that_says_most() {
    let old = row("T1", 75, 25, PartiallyFilled);
    let mut later = old.clone();
    later.broker_updated_at = Some(at() + TimeDelta::seconds(1));
    assert!(is_newer(&later, &old) && !is_newer(&old, &later));
    assert!(
        is_newer(&old, &old),
        "the last one wins when nothing differs"
    );
}

/// The last word of the broker can say fewer units than it did before.
#[test]
fn a_later_end_ends_an_order_and_keeps_its_units() {
    let partly = row("T1", 150, 75, PartiallyFilled);
    let end = |state, seconds| {
        let mut end = row("T1", 150, 0, state);
        end.broker_updated_at = Some(at() + TimeDelta::seconds(seconds));
        end
    };
    for state in [Cancelled, Rejected] {
        let end = end(state, 1);
        for rows in [
            vec![partly.clone(), end.clone()],
            vec![end.clone(), partly.clone()],
            vec![partly.clone(), end.clone(), partly.clone()],
        ] {
            let progress = match_entry(&entry(150), &rows).unwrap();
            assert_eq!((progress.filled_units, progress.is_finished), (75, true));
            assert_eq!(progress.average_price, Some(dec!(100)));
            assert_eq!((progress.open, progress.is_refused), (vec![], false));
        }
    }
    // One that is not later is an old state.
    let old = end(Cancelled, 0);
    assert_eq!(seen(&entry(150), &[partly, old]), (75, false));
}
