//! Random lead orders, with updates that repeat or come out of order.
//! PROPTEST_CASES changes the number of cases.

mod account;
mod answered;
mod by_hand;
mod by_hand_money;
#[path = "../common/mod.rs"]
mod common;
mod cover;
mod doubt;
mod events;
mod factor;
mod last_days;
mod late;
mod late_close;
mod model;
mod night;
mod open;
mod position;
mod prune;
mod world;

use std::collections::BTreeMap;

use common::*;
use events::*;
use proptest::prelude::*;
use rust_decimal::Decimal;
use tradinx_core::{AccountId, Book, Held, LeadOrder, Side, Size};
use world::*;
use Side::{Buy, Sell};

const CASES: u32 = 2_000;

fn config() -> ProptestConfig {
    let is_set = std::env::var_os("PROPTEST_CASES").is_some();
    let default = ProptestConfig::default();
    ProptestConfig {
        cases: if is_set { default.cases } else { CASES },
        failure_persistence: None,
        ..default
    }
}

/// The lead opens `lots` more with one finished order and closes them with the
/// next. Everything the followers send for it fills.
fn round_trip(world: &mut World, trip: usize, lots: i64, lot: i64) -> Checked {
    let is_short = net(&world.book, &key("I1")) < 0;
    let sides = if is_short { [Sell, Buy] } else { [Buy, Sell] };
    for (name, side) in ["in", "out"].into_iter().zip(sides) {
        let order = LeadOrder {
            lot_size: lot,
            ..ended(order(&format!("{name}{trip}"), side, lots * lot))
        };
        world.take(&order)?;
        while !world.queue.is_empty() {
            world.settle(0, FULL)?;
        }
    }
    Ok(())
}

/// The same but for the last digits of an average. Rounding both first is not
/// enough: a difference of the 28th digit can round a half up or down.
fn is_about(one: Decimal, other: Decimal) -> bool {
    (one - other).abs() < Decimal::new(1, 9)
}

/// Held units minus the shares: below 0 when the follower is ahead.
fn owed(row: &Held) -> Decimal {
    let shares: Decimal = row.shares.iter().map(|(_, units)| *units).sum();
    Decimal::from(row.units.abs()) - shares
}

/// Each row's account, units without their sign, and whether it is ahead.
fn sizes(book: &Book) -> Vec<(AccountId, i64, bool)> {
    let rows = book.held.iter().filter(|row| row.key == key("I1"));
    rows.map(|row| {
        let is_ahead = owed(row).round_dp(9) < Decimal::ZERO;
        (row.account.clone(), row.units.abs(), is_ahead)
    })
    .collect()
}

proptest! {
    #![proptest_config(config())]

    // `take` fails on a copy ID that was there before.
    #[test]
    fn no_double_copy(events in rough_events(12), setup in any_setup(), nets in nets()) {
        let updates = updates(&events, 2, 1);
        play(&mut World::new(setup, nets, 1), &updates, |_| Ok(()))?;
    }

    // `settle` checks every exit against what was held before it.
    #[test]
    fn never_exits_more_than_copied(
        events in rough_events(12), setup in any_setup(), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 2, lot);
        play(&mut World::new(setup, nets, lot), &updates, |_| Ok(()))?;
    }

    #[test]
    fn flat_when_lead_is_flat(
        events in rough_events(12), setup in any_setup(), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 2, lot);
        play(&mut World::new(setup, nets, lot), &updates, World::check_flat)?;
    }

    #[test]
    fn never_more_than_the_maximum(
        events in rough_events(12), setup in any_setup(), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 2, lot);
        play(&mut World::new(setup, nets, lot), &updates, World::check_maximum)?;
    }

    // `World` compares every update and every settled copy with a second model.
    // All orders are on one instrument here, for deeper stacks.
    #[test]
    fn stack_shares_and_exits_match_a_second_model(
        events in rough_events(12), setup in any_setup(), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 1, lot);
        play(&mut World::new(setup, nets, lot), &updates, |_| Ok(()))?;
    }

    #[test]
    fn a_one_to_one_follower_has_the_lead_units_since_the_start(
        events in events(12), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 1, lot);
        play(&mut World::new(copier(), nets, lot), &updates, |world| {
            for (account, key) in world.settled() {
                let layers = world.book.lead_layers.iter();
                let layers = layers.filter(|layer| layer.key == key && !layer.order_id.is_empty());
                let opened: BTreeMap<_, _> = layers
                    .map(|layer| (layer.order_id.clone(), Decimal::from(layer.units)))
                    .collect();
                let units = held(&world.book, &account.0, &key);
                let mut rows = world.book.held.iter();
                let row = rows.find(|row| row.account == account && row.key == key);
                let shares: BTreeMap<_, _> = row
                    .map_or(vec![], |row| row.shares.clone())
                    .into_iter()
                    .collect();
                prop_assert_eq!(Decimal::from(units.abs()), opened.values().sum::<Decimal>());
                prop_assert_eq!(shares, opened);
                prop_assert!(units * net(&world.book, &key) >= 0);
            }
            Ok(())
        })?;
    }

    // Round trips start from any settled state. One that the lead opens and
    // closes again leaves nothing behind.
    #[test]
    fn round_trips_do_not_grow_a_follower(
        events in rough_events(12), setup in any_setup(), nets in nets(), lot in lot_size(),
        trips in prop::collection::vec(1..6i64, 1..6),
    ) {
        let updates = updates(&events, 2, lot);
        let mut world = World::new(setup, nets, lot);
        play(&mut world, &updates, |_| Ok(()))?;
        let start = sizes(&world.book);
        for (i, lots) in trips.into_iter().enumerate() {
            round_trip(&mut world, i, lots, lot)?;
            for (account, units, _) in sizes(&world.book) {
                let before = start.iter().find(|row| row.0 == account);
                let (most, is_ahead) = before.map_or((0, false), |row| (row.1, row.2));
                let most = most + if is_ahead { lot } else { 0 };
                prop_assert!(units <= most, "holds {units}, at most {most}");
            }
        }
    }

    #[test]
    fn the_same_updates_twice_change_nothing(
        events in rough_events(12), setup in any_setup(), nets in nets(),
    ) {
        let updates = updates(&events, 2, 1);
        let mut world = World::new(setup, nets, 1);
        for (update, event) in &updates {
            world.turn(event)?;
            world.take(update)?;
            let again = step(&world.book, &world.setup, update);
            prop_assert_eq!(&again.book, &world.book);
            prop_assert_eq!(again.copies, vec![]);
            world.settle_after(event)?;
        }
        for (update, _) in &updates {
            let again = step(&world.book, &world.setup, update);
            prop_assert_eq!(&again.book.held, &world.book.held);
            prop_assert_eq!(&again.book.planned, &world.book.planned);
            prop_assert_eq!(&again.book.lead_net, &world.book.lead_net);
            prop_assert_eq!(&again.book.lead_layers, &world.book.lead_layers);
            prop_assert_eq!(again.copies, vec![]);
        }
    }

    // One lead order in any parts gives the same total as in one part.
    #[test]
    fn one_order_in_parts_exits_the_exact_share(
        held_lots in 1..500u32, lead_lots in 1..500i64,
        parts in prop::collection::vec(1..60i64, 1..20), lot in lot_size(),
    ) {
        let (start, lead) = (i64::from(held_lots) * lot, lead_lots * lot);
        let mut setup = copier();
        setup.followers[0].size = Size::FixedLots(held_lots);
        let bought = LeadOrder { lot_size: lot, ..order("Z", Buy, lead) };
        let mut book = run(&lead_holds(0), &setup, &[bought]);
        let mut closed = 0;
        for part in parts {
            closed = (closed + part * lot).min(lead);
            let sold = LeadOrder { lot_size: lot, ..order("A", Sell, closed) };
            book = run(&book, &setup, &[sold]);
            let exact = start * closed / lead / lot * lot;
            prop_assert_eq!(held_by_f(&book), start - exact);
        }
    }
}
