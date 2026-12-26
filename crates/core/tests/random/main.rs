//! Random lead orders, with updates that repeat or come out of order.
//! PROPTEST_CASES changes the number of cases.

#[path = "../common/mod.rs"]
mod common;
mod events;
mod world;

use std::collections::BTreeMap;

use common::*;
use events::*;
use proptest::prelude::*;
use rust_decimal::Decimal;
use tradinx_core::{AccountId, Book, LeadOrder, PositionKey, Side, Size};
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

/// Units of one lead order in the lead's position.
fn layer(book: &Book, order_id: &str) -> i64 {
    let mut layers = book.lead_layers.iter();
    let found = layers.find(|layer| layer.order_id == order_id);
    found.map_or(0, |layer| layer.units)
}

/// Exact units per follower and lead order.
type Shares = BTreeMap<(AccountId, String), Decimal>;

/// The shares after the lead went from one book to the next: each one shrinks
/// like the lead's layer of that order. A follower that is stopped, or whose
/// setup is off, keeps its shares while it holds units.
fn cut(shares: &Shares, world: &World, before: &Book, key: &PositionKey) -> Shares {
    let lead = net(before, key).signum();
    let is_flat = net(&world.book, key).signum() != lead;
    let left = shares.iter().map(|((account, order_id), share)| {
        let units = held(before, &account.0, key);
        let is_kept = units != 0 && (world.is_idle(account) || units.signum() != lead);
        let (now, then) = (layer(&world.book, order_id), layer(before, order_id));
        let share = match () {
            _ if is_kept => *share,
            _ if is_flat => Decimal::ZERO,
            _ if now < then => *share * Decimal::from(now) / Decimal::from(then),
            _ => *share,
        };
        ((account.clone(), order_id.clone()), share)
    });
    left.collect()
}

/// True when the follower left the side it held, and the lead holds nothing on
/// that side either. Its shares there are over. This happens late when the
/// lead left while copying was off, and one of its orders ends after that.
fn has_left_too(world: &World, before: &Book, account: &AccountId, key: &PositionKey) -> bool {
    let side = held(before, &account.0, key).signum();
    let now = held(&world.book, &account.0, key).signum();
    side != 0 && now != side && net(&world.book, key).signum() != side
}

/// Settles all copies after each update and follows the exact shares apart
/// from the book. What a follower holds is always less than one lot away from
/// them. After a refused exit it may hold more, but never less.
fn play_shares(world: &mut World, updates: &[(LeadOrder, Event)]) -> Checked {
    let mut shares = [Shares::new(), Shares::new()];
    for (update, event) in updates {
        world.turn(event);
        let before = world.book.clone();
        world.take(update)?;
        let place = INSTRUMENTS.iter().position(|name| key(name) == update.key);
        let shares = &mut shares[place.unwrap()];
        *shares = cut(shares, world, &before, &update.key);
        while !world.queue.is_empty() {
            world.settle(0, event.filled)?;
        }
        shares.retain(|(account, _), _| !has_left_too(world, &before, account, &update.key));
        for (account, order_id, units) in std::mem::take(&mut world.filled) {
            *shares.entry((account, order_id)).or_default() += Decimal::from(units);
        }
        for follower in &world.setup.followers {
            let id = (follower.account.clone(), update.key.clone());
            let own = shares.iter().filter(|((account, _), _)| *account == id.0);
            let share: Decimal = own.map(|(_, share)| *share).sum();
            let held = held(&world.book, &id.0 .0, &id.1).abs();
            let gap = (Decimal::from(held) - share).round_dp(9);
            let lot = Decimal::from(update.lot_size);
            let is_close = gap > -lot && (gap < lot || world.unfilled.contains(&id));
            prop_assert!(is_close, "holds {held}, share {share}");
        }
    }
    Ok(())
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
        play(&mut World::new(setup, &nets), &updates, |_| Ok(()))?;
    }

    // `settle` checks every exit against what was held before it.
    #[test]
    fn never_exits_more_than_copied(
        events in rough_events(12), setup in any_setup(), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 2, lot);
        let nets = nets.map(|net| net * lot);
        play(&mut World::new(setup, &nets), &updates, |_| Ok(()))?;
    }

    #[test]
    fn flat_when_lead_is_flat(
        events in rough_events(12), setup in any_setup(), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 2, lot);
        let nets = nets.map(|net| net * lot);
        play(&mut World::new(setup, &nets), &updates, World::check_flat)?;
    }

    #[test]
    fn never_more_than_the_maximum(
        events in rough_events(12), setup in any_setup(), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 2, lot);
        let nets = nets.map(|net| net * lot);
        play(&mut World::new(setup, &nets), &updates, World::check_maximum)?;
    }

    #[test]
    fn a_follower_stays_within_one_lot_of_its_share(
        events in rough_events(12), setup in any_setup(), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 2, lot);
        let nets = nets.map(|net| net * lot);
        play_shares(&mut World::new(setup, &nets), &updates)?;
    }

    #[test]
    fn a_one_to_one_follower_has_the_lead_units_since_the_start(
        events in events(12), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 1, lot);
        let nets = nets.map(|net| net * lot);
        play(&mut World::new(copier(), &nets), &updates, |world| {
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
        let nets = nets.map(|net| net * lot);
        let mut world = World::new(setup, &nets);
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
        let mut world = World::new(setup, &nets);
        for (update, event) in &updates {
            world.turn(event);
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
