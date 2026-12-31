//! Big orders of the lead that its broker gets in pieces, copied as one order.

mod common;

use chrono::TimeDelta;
use common::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    on_lead_orders, together, Book, CopyKind, CopyState, LeadOrder, OrderState, Seen, Setup, Side,
    Size, SkipReason, Step,
};

const LOT: i64 = 20;
const HALF: TimeDelta = TimeDelta::milliseconds(500);

fn combining(size: Size) -> Setup {
    Setup {
        combine_ms: Some(500),
        ..setup(&[follower("F", size)])
    }
}

/// Filled at once, in lots of 20.
fn piece(id: &str, side: Side, units: i64) -> LeadOrder {
    LeadOrder {
        state: OrderState::Filled,
        lot_size: LOT,
        ..order(id, side, units)
    }
}

fn three(side: Side, names: [&str; 3]) -> Vec<LeadOrder> {
    names.map(|id| piece(id, side, 1_000)).to_vec()
}

fn steps_of(book: &Book, setup: &Setup, orders: &[LeadOrder]) -> Step {
    on_lead_orders(
        book,
        setup,
        orders,
        dec!(0.05),
        OWN_APP,
        Seen::Live,
        &conditions(setup),
    )
}

/// All of these orders, together where they count as one. Gives the units of each copy.
fn all_of(book: &Book, setup: &Setup, orders: &[LeadOrder]) -> (Book, Vec<i64>) {
    let (mut book, mut units) = (book.clone(), Vec::new());
    let mut left: Vec<&LeadOrder> = orders.iter().collect();
    while !left.is_empty() {
        let now = together(&book, &left, setup.combine_time(), OWN_APP, Seen::Live);
        let given: Vec<LeadOrder> = now.iter().map(|at| left[*at].clone()).collect();
        let step = steps_of(&book, setup, &given);
        book = step.book.clone();
        for copy in &step.copies {
            let (after, sent, _) = settle_part(&book, copy, 10);
            units.push(sent);
            book = after;
        }
        units.retain(|units| *units > 0);
        let rest = left.iter().enumerate().filter(|(at, _)| !now.contains(at));
        left = rest.map(|(_, order)| *order).collect();
    }
    (book, units)
}

#[test]
fn three_pieces_give_one_entry_and_one_exit() {
    let setup = combining(times(dec!(0.06)));
    let (book, units) = all_of(&lead_holds(0), &setup, &three(Side::Buy, ["1", "2", "3"]));
    assert_eq!(units, [180]);
    assert_eq!(held_by_f(&book), 180);
    let (book, units) = all_of(&book, &setup, &three(Side::Sell, ["4", "5", "6"]));
    assert_eq!(units, [180]);
    assert_eq!((held_by_f(&book), net(&book, &key("I1"))), (0, 0));
}

#[test]
fn without_the_choice_each_piece_is_copied() {
    let setup = setup(&[follower("F", times(dec!(0.06)))]);
    let (_, units) = all_of(&lead_holds(0), &setup, &three(Side::Buy, ["1", "2", "3"]));
    assert_eq!(units, [60, 60, 60]);
}

/// 0.05 of 50 lots is 2.5 lots. Of the 150 lots together it is 7.5.
#[test]
fn it_is_rounded_once() {
    let orders = three(Side::Buy, ["1", "2", "3"]);
    let (_, units) = all_of(&lead_holds(0), &combining(times(dec!(0.05))), &orders);
    assert_eq!(units, [140]);
}

#[test]
fn fixed_lots_are_bought_once() {
    let orders = three(Side::Buy, ["1", "2", "3"]);
    let (_, units) = all_of(&lead_holds(0), &combining(Size::FixedLots(2)), &orders);
    assert_eq!(units, [40]);
}

#[test]
fn the_price_is_the_average_of_all_pieces() {
    let at = |id, units, price| LeadOrder {
        average_price: Some(price),
        ..piece(id, Side::Buy, units)
    };
    let orders = [at("1", 1_000, dec!(100)), at("2", 500, dec!(130))];
    let step = steps_of(&lead_holds(0), &combining(times(dec!(1))), &orders);
    let fill = step.fill.unwrap();
    assert_eq!((fill.units, fill.price), (1_500, Some(dec!(110))));
    let limit = Some(dec!(111.10));
    assert_eq!(step.copies[0].kind, CopyKind::Entry { limit });
}

/// The broker says the price of one piece later than the others.
#[test]
fn the_entry_waits_until_every_piece_has_a_price() {
    let setup = combining(times(dec!(1)));
    let known = piece("1", Side::Buy, 1_000);
    let unknown = LeadOrder {
        average_price: None,
        ..piece("2", Side::Buy, 1_000)
    };
    let step = steps_of(&lead_holds(0), &setup, &[known, unknown]);
    assert_eq!(step.copies[0].kind, CopyKind::Entry { limit: None });
    let later = steps_of(&step.book, &setup, &[piece("2", Side::Buy, 1_000)]);
    let whole = step.copies[0].lead_order_id.clone();
    assert_eq!(later.late_price, Some((whole, dec!(100))));
    assert_eq!(later.copies, []);
}

/// 1000 of the second piece fill later. They belong to the same order still.
#[test]
fn what_a_piece_fills_later_goes_on_with_the_same_order() {
    let setup = combining(times(dec!(0.05)));
    let part = LeadOrder {
        state: OrderState::PartiallyFilled,
        ..piece("2", Side::Buy, 500)
    };
    let first = steps_of(
        &lead_holds(0),
        &setup,
        &[piece("1", Side::Buy, 1_000), part],
    );
    // 0.05 of 75 lots.
    assert_eq!(first.copies[0].units, 60);
    let rest = steps_of(&settle_all(&first), &setup, &[piece("2", Side::Buy, 1_500)]);
    // 0.05 of 125 lots is 6.25, and 3 of them are bought.
    assert_eq!(rest.copies[0].units, 60);
    assert_eq!(rest.copies[0].lead_order_id, first.copies[0].lead_order_id);
    assert_ne!(rest.copies[0].id, first.copies[0].id);
}

#[test]
fn less_than_a_lot_is_told_once_when_all_pieces_have_ended() {
    let setup = combining(times(dec!(0.005)));
    let open = LeadOrder {
        state: OrderState::PartiallyFilled,
        ..piece("2", Side::Buy, 1_000)
    };
    let orders = [piece("1", Side::Buy, 1_000), open];
    let first = steps_of(&lead_holds(0), &setup, &orders);
    assert_eq!(first.copies, []);
    let end = steps_of(&first.book, &setup, &[piece("2", Side::Buy, 1_000)]);
    let told: Vec<_> = end
        .copies
        .iter()
        .map(|copy| (copy.state, copy.reason))
        .collect();
    assert_eq!(told, [(CopyState::Skipped, Some(SkipReason::BelowOneLot))]);
}

/// As after a save of which nobody knew whether it arrived, or a new order book.
#[test]
fn the_same_pieces_again_change_nothing() {
    let setup = combining(times(dec!(0.06)));
    let orders = three(Side::Buy, ["1", "2", "3"]);
    let (book, _) = all_of(&lead_holds(0), &setup, &orders);
    assert_eq!(all_of(&book, &setup, &orders), (book.clone(), vec![]));
    let off = Setup {
        combine_ms: None,
        ..setup
    };
    assert_eq!(all_of(&book, &off, &orders), (book.clone(), vec![]));
}

/// Each fill is still known by the real order, so that no other setup counts it again.
#[test]
fn every_piece_keeps_its_own_row() {
    let setup = combining(times(dec!(1)));
    let step = steps_of(&lead_holds(0), &setup, &three(Side::Buy, ["1", "2", "3"]));
    let whole = step.fill.unwrap().order_id;
    let pieces = step.book.pieces_of(&whole);
    let pieces: Vec<_> = pieces.map(|(id, row)| (id, row.filled_units)).collect();
    assert_eq!(pieces, [("1", 1_000), ("2", 1_000), ("3", 1_000)]);
}

fn indexes(book: &Book, orders: &[LeadOrder], within: Option<TimeDelta>, seen: Seen) -> Vec<usize> {
    let orders: Vec<&LeadOrder> = orders.iter().collect();
    together(book, &orders, within, OWN_APP, seen)
}

#[test]
fn only_new_orders_for_the_same_position_and_side_go_together() {
    let empty = lead_holds(0);
    let live = |orders: &[LeadOrder]| indexes(&empty, orders, Some(HALF), Seen::Live);
    let buy = |id| piece(id, Side::Buy, 1_000);
    let other = LeadOrder {
        key: key("I2"),
        ..buy("2")
    };
    assert_eq!(live(&[]), [0; 0]);
    assert_eq!(live(&[buy("1"), other, buy("3")]), [0, 2]);
    let turned = [buy("1"), buy("2"), piece("3", Side::Sell, 1_000), buy("4")];
    assert_eq!(live(&turned), [0, 1]);
    let unfilled = LeadOrder {
        state: OrderState::Open,
        ..piece("2", Side::Buy, 0)
    };
    assert_eq!(live(&[buy("1"), unfilled]), [0]);
    let own = LeadOrder {
        partner_client_id: Some(OWN_APP.to_string()),
        ..buy("2")
    };
    assert_eq!(live(&[buy("1"), own.clone()]), [0]);
    assert_eq!(live(&[own, buy("1")]), [0]);
    let nameless = LeadOrder {
        order_id: None,
        ..buy("2")
    };
    assert_eq!(live(&[buy("1"), nameless]), [0]);
    let days = [buy("20270114-1"), buy("20270115-1")];
    assert_eq!(live(&days), [0]);
    assert_eq!(
        indexes(&empty, &[buy("1"), buy("2")], None, Seen::Live),
        [0]
    );
}

#[test]
fn an_order_that_is_counted_already_stays_alone() {
    let setup = combining(times(dec!(1)));
    let part = |units| LeadOrder {
        state: OrderState::PartiallyFilled,
        ..piece("1", Side::Buy, units)
    };
    let book = steps_of(&lead_holds(0), &setup, &[part(500)]).book;
    let orders = [part(1_000), piece("2", Side::Buy, 1_000)];
    assert_eq!(indexes(&book, &orders, Some(HALF), Seen::Live), [0]);
    // One that was open without a fill until now is new.
    let open = LeadOrder {
        state: OrderState::Open,
        ..piece("1", Side::Buy, 0)
    };
    let book = steps_of(&lead_holds(0), &setup, &[open]).book;
    assert_eq!(indexes(&book, &orders, Some(HALF), Seen::Live), [0, 1]);
}

/// An order book has all orders of the day.
#[test]
fn in_an_order_book_only_those_of_the_same_moment_go_together() {
    let at = |id, millis| LeadOrder {
        broker_updated_at: Some(now() + TimeDelta::milliseconds(millis)),
        ..piece(id, Side::Buy, 1_000)
    };
    let of =
        |orders: &[LeadOrder]| indexes(&lead_holds(0), orders, Some(HALF), Seen::AfterReconnect);
    assert_eq!(of(&[at("1", 0), at("2", 1_000), at("3", 60_000)]), [0, 1]);
    let no_time = piece("2", Side::Buy, 1_000);
    assert_eq!(of(&[at("1", 0), no_time]), [0]);
}

/// With a limit of 10 seconds and a wait of half a second.
#[test]
fn the_wait_does_not_count_as_a_delay() {
    let late = |setup: &Setup, millis| {
        let order = LeadOrder {
            broker_updated_at: Some(now() - TimeDelta::milliseconds(millis)),
            ..piece("1", Side::Buy, 1_000)
        };
        steps_of(&lead_holds(0), setup, &[order]).copies[0].reason
    };
    let with = combining(times(dec!(1)));
    let without = Setup {
        combine_ms: None,
        ..with.clone()
    };
    assert_eq!(late(&with, 10_500), None);
    assert_eq!(late(&with, 10_501), Some(SkipReason::TooLate));
    assert_eq!(late(&without, 10_500), Some(SkipReason::TooLate));
}

/// Whatever way the lead's units come in, a follower that copies one to one has them all
/// in the end, and one that copies a part has the same as with one big order.
#[test]
fn pieces_end_where_one_order_ends() {
    let mut seed = 7_u64;
    let mut next = |most: u64| {
        seed = seed
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (seed >> 33) % most
    };
    let size = |tenths: u64| times(Decimal::from(tenths + 1) / Decimal::TEN);
    for round in 0..300 {
        let setup = combining(size(next(15)));
        let (mut whole, mut parts) = (lead_holds(0), lead_holds(0));
        for turn in 0..6 {
            let holds = net(&whole, &key("I1"));
            let is_exit = holds > 0 && next(2) == 0;
            let side = if is_exit { Side::Sell } else { Side::Buy };
            let sizes: Vec<i64> = (0..=next(3)).map(|_| (next(20) as i64 + 1) * LOT).collect();
            let total: i64 = sizes.iter().sum();
            let total = if is_exit { total.min(holds) } else { total };
            let one = piece(&format!("{turn}"), side, total);
            whole = all_of(&whole, &setup, &[one]).0;
            let mut left = total;
            let pieces = sizes.iter().enumerate().filter_map(|(at, units)| {
                let units = left.min(*units);
                left -= units;
                (units > 0).then(|| piece(&format!("{turn}-{at}"), side, units))
            });
            let pieces: Vec<LeadOrder> = pieces.collect();
            let (after, copies) = all_of(&parts, &setup, &pieces);
            parts = after;
            assert!(copies.len() <= 1, "round {round}: {copies:?}");
            assert_eq!(held_by_f(&parts), held_by_f(&whole), "round {round}");
            assert_eq!(net(&parts, &key("I1")), net(&whole, &key("I1")));
        }
    }
}
