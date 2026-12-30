//! Random updates of lead orders, and what happens around them.

use proptest::prelude::*;
use rust_decimal::Decimal;
use tradinx_core::{Follower, FollowerState, LeadOrder, Setup, SetupState, Side, Size};
use Side::{Buy, Sell};

use crate::common::*;

pub const INSTRUMENTS: [&str; 2] = ["I1", "I2"];
const NAMES: [&str; 3] = ["F", "G", "H"];
const MOST_EVENTS: usize = 30;
const MOST_ORDERS: usize = 12;

/// How much of what is sent fills, in tenths. 0 is a refused order.
#[derive(Clone, Copy, Debug)]
pub struct Tenths {
    pub entry: i64,
    pub exit: i64,
}

pub const FULL: Tenths = Tenths {
    entry: 10,
    exit: 10,
};

/// One update of a lead order, and what happens around it.
#[derive(Clone, Debug)]
pub struct Event {
    order: usize,
    more_lots: i64,
    is_end: bool,
    has_price: bool,
    /// How many places later than its turn the update arrives.
    delay: usize,
    pub is_repeated: bool,
    /// Which waiting copies are settled after it.
    pub settles: Vec<usize>,
    pub settles_all: bool,
    /// How much of each entry and each exit settled after it fills.
    pub filled: Tenths,
    /// A follower that gets another state before it.
    pub turn: Option<(usize, FollowerState)>,
    /// Another state for the whole setup before it.
    pub setup_turn: Option<SetupState>,
    /// Entries that are sent after it are given up. They fill as `filled` says,
    /// and the rest this many events later.
    pub late_by: Option<usize>,
}

/// An update that arrives on time and is settled at once.
fn plain(order: usize) -> Event {
    Event {
        order,
        more_lots: 0,
        is_end: false,
        has_price: true,
        delay: 0,
        is_repeated: false,
        settles: Vec::new(),
        settles_all: true,
        filled: FULL,
        turn: None,
        setup_turn: None,
        late_by: None,
    }
}

fn delay() -> impl Strategy<Value = usize> {
    prop_oneof![85 => Just(0usize), 10 => Just(1usize), 5 => 2..12usize]
}

/// Updates while the followers stay on and everything they send fills.
pub fn events(orders: usize) -> impl Strategy<Value = Vec<Event>> {
    let event = (
        (0..orders, 0..5i64, prop::bool::weighted(0.3)),
        (prop::bool::weighted(0.9), delay()),
        (any::<bool>(), prop::collection::vec(0..10usize, 0..4)),
        any::<bool>(),
    );
    let event = event.prop_map(|(update, about, rest, settles_all)| Event {
        more_lots: update.1,
        is_end: update.2,
        has_price: about.0,
        delay: about.1,
        is_repeated: rest.0,
        settles: rest.1,
        settles_all,
        ..plain(update.0)
    });
    prop::collection::vec(event, 1..=MOST_EVENTS)
}

/// Updates with entries and exits that are refused or fill in part, and
/// followers and setups that are paused, stopped and turned on in between.
pub fn rough_events(orders: usize) -> impl Strategy<Value = Vec<Event>> {
    let state = prop_oneof![
        2 => Just(FollowerState::On),
        1 => Just(FollowerState::Paused { until: None }),
        1 => Just(FollowerState::Stopped),
    ];
    let turn = prop::option::weighted(0.15, (0..NAMES.len(), state));
    let setup_state = prop_oneof![
        3 => Just(SetupState::On),
        1 => Just(SetupState::Paused),
        1 => Just(SetupState::Off),
    ];
    let setup_turn = prop::option::weighted(0.1, setup_state);
    let tenths = || prop_oneof![4 => Just(10i64), 1 => 0..10i64, 1 => Just(0i64)];
    let filled = (tenths(), tenths()).prop_map(|(entry, exit)| Tenths { entry, exit });
    let extra = prop::collection::vec((turn, setup_turn, filled), MOST_EVENTS);
    (events(orders), extra).prop_map(|(events, extra)| {
        let pairs = events.into_iter().zip(extra);
        pairs
            .map(|(event, (turn, setup_turn, filled))| Event {
                turn,
                setup_turn,
                filled,
                ..event
            })
            .collect()
    })
}

/// The same events with entries that are given up and fill later.
pub fn with_late_entries(
    events: impl Strategy<Value = Vec<Event>>,
) -> impl Strategy<Value = Vec<Event>> {
    let late = prop::option::weighted(
        0.4,
        (0..8usize, prop_oneof![2 => Just(0i64), 1 => 0..10i64]),
    );
    (events, prop::collection::vec(late, MOST_EVENTS)).prop_map(|(events, late)| {
        let pairs = events.into_iter().zip(late);
        let events = pairs.map(|(event, late)| match late {
            Some((by, entry)) => Event {
                late_by: Some(by),
                filled: Tenths {
                    entry,
                    ..event.filled
                },
                ..event
            },
            None => event,
        });
        events.collect()
    })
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
pub fn updates(events: &[Event], instruments: usize, lot: i64) -> Vec<(LeadOrder, Event)> {
    let mut filled = [0; MOST_ORDERS];
    let mut is_done = [false; MOST_ORDERS];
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
    let mut arriving: Vec<_> = list.into_iter().enumerate().collect();
    // A late update comes just after the one whose place it reaches.
    arriving.sort_by_key(|(i, (_, event))| (i + event.delay, event.delay > 0));
    arriving.into_iter().map(|(_, update)| update).collect()
}

pub fn any_setup() -> impl Strategy<Value = Setup> {
    let size = prop_oneof![
        3 => (2..=30i64).prop_map(|tenths| Size::Multiplier(Decimal::new(tenths, 1))),
        1 => (1..4u32).prop_map(Size::FixedLots),
    ];
    let one = (size, 1..40u32, prop::bool::weighted(0.1));
    prop::collection::vec(one, 1..4).prop_map(|list| {
        let named = list.into_iter().zip(NAMES);
        let followers: Vec<_> = named
            .map(|((size, max_lots, is_paused), name)| Follower {
                max_lots: Some(max_lots),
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

pub fn lot_size() -> impl Strategy<Value = i64> {
    prop_oneof![Just(1i64), Just(75)]
}

pub fn nets() -> impl Strategy<Value = [i64; 2]> {
    prop::array::uniform2(-8..9i64)
}

/// A 1x follower with lots of room.
pub fn copier() -> Setup {
    let follower = Follower {
        max_lots: Some(u32::MAX),
        ..follower("F", Size::Multiplier(Decimal::ONE))
    };
    setup(&[follower])
}
