//! Random lead orders, with updates that repeat or come out of order.
//! PROPTEST_CASES changes the number of cases.

mod common;

use std::collections::BTreeSet;

use common::*;
use proptest::prelude::*;
use rust_decimal::Decimal;
use tradinx_core::{
    Book, Copy, CopyKind, CopyState, Follower, FollowerState, LeadOrder, PositionKey, Setup, Side,
    Size,
};
use Side::{Buy, Sell};

const CASES: u32 = 2_000;
const INSTRUMENTS: [&str; 2] = ["I1", "I2"];
const NAMES: [&str; 3] = ["F", "G", "H"];

fn config() -> ProptestConfig {
    let is_set = std::env::var_os("PROPTEST_CASES").is_some();
    let default = ProptestConfig::default();
    ProptestConfig {
        cases: if is_set { default.cases } else { CASES },
        failure_persistence: None,
        ..default
    }
}

/// One update of a lead order, and what happens around it.
#[derive(Clone, Debug)]
struct Event {
    order: usize,
    more_lots: i64,
    is_end: bool,
    has_price: bool,
    /// Swapped with the update after it.
    is_late: bool,
    is_repeated: bool,
    /// Which waiting copies are settled after it.
    settles: Vec<usize>,
    settles_all: bool,
}

fn events(orders: usize) -> impl Strategy<Value = Vec<Event>> {
    let event = (
        (0..orders, 0..5i64, prop::bool::weighted(0.15)),
        (prop::bool::weighted(0.9), prop::bool::weighted(0.1)),
        (any::<bool>(), prop::collection::vec(0..10usize, 0..4)),
        any::<bool>(),
    );
    let event = event.prop_map(|(update, about, rest, settles_all)| Event {
        order: update.0,
        more_lots: update.1,
        is_end: update.2,
        has_price: about.0,
        is_late: about.1,
        is_repeated: rest.0,
        settles: rest.1,
        settles_all,
    });
    prop::collection::vec(event, 1..25)
}

/// Even orders buy and odd ones sell. Every second pair is on the next instrument.
fn update(event: &Event, instruments: usize, filled: i64, is_done: bool, lot: i64) -> LeadOrder {
    let side = [Buy, Sell][event.order % 2];
    let open = LeadOrder {
        key: key(INSTRUMENTS[event.order / 2 % instruments]),
        lot_size: lot,
        average_price: event.has_price.then_some(Decimal::ONE_HUNDRED),
        ..order(&format!("O{}", event.order), side, filled * lot)
    };
    if is_done {
        ended(open)
    } else {
        open
    }
}

/// The updates in the order they arrive.
fn updates(events: &[Event], instruments: usize, lot: i64) -> Vec<(LeadOrder, Event)> {
    let mut filled = [0; 8];
    let mut is_done = [false; 8];
    let mut list = Vec::new();
    for event in events.iter() {
        if is_done[event.order] {
            continue;
        }
        filled[event.order] += event.more_lots;
        is_done[event.order] = event.is_end;
        let update = update(event, instruments, filled[event.order], event.is_end, lot);
        list.push((update, event.clone()));
    }
    for i in 1..list.len() {
        if list[i - 1].1.is_late {
            list.swap(i - 1, i);
        }
    }
    list
}

/// The book and the copies that are not finished, like in the service.
struct World {
    setup: Setup,
    book: Book,
    queue: Vec<Copy>,
    ids: BTreeSet<String>,
}

type Checked = Result<(), TestCaseError>;

impl World {
    fn new(setup: Setup, nets: &[i64]) -> World {
        let positions: Vec<_> = INSTRUMENTS
            .map(key)
            .into_iter()
            .zip(nets.to_vec())
            .collect();
        World {
            setup,
            book: Book::begin("S1", &[], &positions),
            queue: Vec::new(),
            ids: BTreeSet::new(),
        }
    }

    fn take(&mut self, update: &LeadOrder) -> Checked {
        let step = step(&self.book, &self.setup, update);
        for copy in &step.copies {
            prop_assert!(self.ids.insert(copy.id.clone()), "twice: {}", copy.id);
        }
        self.book = step.book;
        let pending = |copy: &Copy| copy.state == CopyState::Pending;
        self.queue.extend(step.copies.into_iter().filter(pending));
        Ok(())
    }

    /// Settles the oldest copy of the same follower and key as copy `pick`.
    fn settle(&mut self, pick: usize) -> Checked {
        if self.queue.is_empty() {
            return Ok(());
        }
        let picked = &self.queue[pick % self.queue.len()];
        let is_same = |copy: &Copy| copy.follower == picked.follower && copy.key == picked.key;
        let first = self.queue.iter().position(is_same).unwrap();
        let copy = self.queue.remove(first);
        let before = held(&self.book, &copy.follower.0, &copy.key);
        let (book, units) = settle(&self.book, &copy);
        self.book = book;
        if matches!(copy.kind, CopyKind::Exit { .. }) {
            let after = held(&self.book, &copy.follower.0, &copy.key);
            prop_assert!(units >= 0 && units <= before.abs());
            prop_assert_eq!(after, before - before.signum() * units);
        }
        Ok(())
    }

    fn settle_after(&mut self, event: &Event) -> Checked {
        for pick in &event.settles {
            self.settle(*pick)?;
        }
        while event.settles_all && !self.queue.is_empty() {
            self.settle(0)?;
        }
        Ok(())
    }

    fn is_settled(&self, follower: &Follower, key: &PositionKey) -> bool {
        let is_open = |copy: &Copy| copy.follower == follower.account && copy.key == *key;
        !self.queue.iter().any(is_open)
    }

    /// Follower and lead units for each follower and key without open copies.
    fn settled(&self) -> Vec<(i64, i64)> {
        let mut pairs = Vec::new();
        for follower in &self.setup.followers {
            for key in INSTRUMENTS.map(key) {
                if self.is_settled(follower, &key) {
                    let units = held(&self.book, &follower.account.0, &key);
                    pairs.push((units, net(&self.book, &key)));
                }
            }
        }
        pairs
    }

    fn check_flat(&self) -> Checked {
        for (units, net) in self.settled() {
            prop_assert!(net != 0 || units == 0, "holds {units}, lead is flat");
        }
        Ok(())
    }

    fn check_maximum(&self) -> Checked {
        for follower in &self.setup.followers {
            let rows = self.book.held.iter();
            let lots: i64 = rows
                .filter(|row| row.account == follower.account)
                .map(|row| row.units.abs() / row.lot_size)
                .sum();
            prop_assert!(lots <= i64::from(follower.max_lots), "{lots} lots");
        }
        Ok(())
    }
}

/// Plays all updates and calls `check` after each one.
fn play(
    world: &mut World,
    updates: &[(LeadOrder, Event)],
    check: fn(&World) -> Checked,
) -> Checked {
    for (update, event) in updates {
        world.take(update)?;
        if event.is_repeated {
            world.take(update)?;
        }
        check(world)?;
        world.settle_after(event)?;
        check(world)?;
    }
    while !world.queue.is_empty() {
        world.settle(0)?;
        check(world)?;
    }
    Ok(())
}

fn any_setup() -> impl Strategy<Value = Setup> {
    let size = prop_oneof![
        3 => (1..30i64).prop_map(|tenths| Size::Multiplier(Decimal::new(tenths, 1))),
        1 => (1..4u32).prop_map(Size::FixedLots),
    ];
    let one = (size, 1..40u32, prop::bool::weighted(0.1));
    prop::collection::vec(one, 1..4).prop_map(|list| {
        let named = list.into_iter().zip(NAMES);
        let followers: Vec<_> = named
            .map(|((size, max_lots, is_paused), name)| Follower {
                max_lots,
                state: if is_paused {
                    FollowerState::Paused { until: None }
                } else {
                    FollowerState::On
                },
                ..follower(name, size)
            })
            .collect();
        setup(&followers)
    })
}

fn lot_size() -> impl Strategy<Value = i64> {
    prop_oneof![Just(1i64), Just(75)]
}

fn nets() -> impl Strategy<Value = [i64; 2]> {
    prop::array::uniform2(-8..9i64)
}

/// A 1x follower with lots of room.
fn copier() -> Setup {
    let follower = Follower {
        max_lots: u32::MAX,
        ..follower("F", Size::Multiplier(Decimal::ONE))
    };
    setup(&[follower])
}

proptest! {
    #![proptest_config(config())]

    // `take` fails on a copy ID that was there before.
    #[test]
    fn no_double_copy(events in events(8), setup in any_setup(), nets in nets()) {
        let updates = updates(&events, 2, 1);
        play(&mut World::new(setup, &nets), &updates, |_| Ok(()))?;
    }

    // `settle` checks every exit against what was held before it.
    #[test]
    fn never_exits_more_than_copied(
        events in events(8), setup in any_setup(), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 2, lot);
        let nets = nets.map(|net| net * lot);
        play(&mut World::new(setup, &nets), &updates, |_| Ok(()))?;
    }

    #[test]
    fn flat_when_lead_is_flat(
        events in events(8), setup in any_setup(), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 2, lot);
        let nets = nets.map(|net| net * lot);
        play(&mut World::new(setup, &nets), &updates, World::check_flat)?;
    }

    #[test]
    fn never_more_than_the_maximum(
        events in events(8), setup in any_setup(), nets in nets(), lot in lot_size(),
    ) {
        let updates = updates(&events, 2, lot);
        let nets = nets.map(|net| net * lot);
        play(&mut World::new(setup, &nets), &updates, World::check_maximum)?;
    }

    #[test]
    fn a_one_to_one_follower_holds_what_the_lead_holds(
        events in events(6), lot in lot_size(),
    ) {
        let updates = updates(&events, 1, lot);
        play(&mut World::new(copier(), &[0, 0]), &updates, |world| {
            for (units, net) in world.settled() {
                prop_assert_eq!(units, net);
            }
            Ok(())
        })?;
    }

    #[test]
    fn a_one_to_one_follower_never_passes_a_lead_that_held_before(
        events in events(6), net in -8..9i64, lot in lot_size(),
    ) {
        let updates = updates(&events, 1, lot);
        play(&mut World::new(copier(), &[net * lot, 0]), &updates, |world| {
            for (units, net) in world.settled() {
                let is_inside = units * net >= 0 && units.abs() <= net.abs();
                prop_assert!(is_inside, "holds {units}, lead {net}");
            }
            Ok(())
        })?;
    }

    #[test]
    fn the_same_updates_twice_change_nothing(
        events in events(8), setup in any_setup(), nets in nets(),
    ) {
        let updates = updates(&events, 2, 1);
        let mut world = World::new(setup, &nets);
        for (update, event) in &updates {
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
            prop_assert_eq!(again.copies, vec![]);
        }
    }

    // One lead order in any parts gives the same total as in one part.
    #[test]
    fn one_order_in_parts_exits_the_exact_share(
        held_lots in 1..500i64, extra in 0..500i64, parts in prop::collection::vec(1..60i64, 1..20),
        lot in lot_size(),
    ) {
        let (start, lead) = (held_lots * lot, (held_lots + extra) * lot);
        let bought = LeadOrder { lot_size: lot, ..order("Z", Buy, start) };
        let mut book = run(&lead_holds(lead - start), &copier(), &[bought]);
        let mut closed = 0;
        for part in parts {
            closed = (closed + part * lot).min(lead);
            let sold = LeadOrder { lot_size: lot, ..order("A", Sell, closed) };
            book = run(&book, &copier(), &[sold]);
            let exact = start * closed / lead / lot * lot;
            prop_assert_eq!(held_by_f(&book), start - exact);
        }
    }
}
