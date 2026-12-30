//! Sold options after bought ones that were missed, with a second version of the
//! rule. It knows what each follower was given and what filled, and never looks
//! into the book. And after each step, what is sold without cover.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, TimeDelta, Utc};
use proptest::prelude::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    cover_of, on_lead_order, prune, uncovered, AccountId, Book, Conditions, Contracts, Copy,
    CopyKind, CopyState, Cover, FollowerState, InstrumentId, LeadOrder, OptionContract, OrderState,
    Seen, Segment, Setup, Side, Size, Step, WhyBare,
};
use Side::{Buy, Sell};

use crate::common::*;
use crate::world::Checked;

/// Name, underlying and call or put. The first three are one series.
const OPTIONS: [(&str, &str, bool); 4] = [
    ("C1", "X", true),
    ("C2", "X", true),
    ("P1", "X", false),
    ("Y1", "Y", true),
];
const MOST_EVENTS: usize = 25;

#[derive(Clone, Debug)]
struct Event {
    option: usize,
    /// Below 0 it sells.
    lots: i64,
    /// How many of the copies that wait are settled then, and how many tenths of
    /// each fill.
    settles: Vec<i64>,
    /// F gets this state before it.
    turn: Option<FollowerState>,
    is_next_day: bool,
    /// Nobody knows this contract when it is looked at.
    hidden: Option<usize>,
}

fn events() -> impl Strategy<Value = Vec<Event>> {
    let lots = prop_oneof![1..5i64, -4..0i64];
    let tenths = prop_oneof![3 => Just(10i64), 2 => Just(0i64), 1 => 1..10i64];
    let state = prop_oneof![
        3 => Just(FollowerState::On),
        1 => Just(FollowerState::Stopped),
        1 => Just(FollowerState::Paused { until: None }),
    ];
    let parts = (
        0..OPTIONS.len(),
        lots,
        prop::collection::vec(tenths, 0..5),
        prop::option::weighted(0.2, state),
        prop::bool::weighted(0.05),
        prop::option::weighted(0.3, 0..OPTIONS.len()),
    );
    let event = parts.prop_map(|(option, lots, settles, turn, is_next_day, hidden)| Event {
        option,
        lots,
        settles,
        turn,
        is_next_day,
        hidden,
    });
    prop::collection::vec(event, 1..MOST_EVENTS)
}

fn series(instrument: &str) -> (&'static str, bool) {
    let mut options = OPTIONS.iter();
    let found = options.find(|(name, ..)| *name == instrument);
    found.map(|(_, on, is_call)| (*on, *is_call)).unwrap()
}

fn known(hidden: Option<usize>) -> Contracts {
    let options = OPTIONS.iter().enumerate();
    let options = options.filter(|(place, _)| Some(*place) != hidden);
    let rows = options.map(|(_, (name, underlying, is_call))| {
        let contract = OptionContract {
            underlying: (*underlying).into(),
            expiry: "2027-01-28".parse().unwrap(),
            is_call: *is_call,
        };
        (InstrumentId((*name).into()), Some(contract))
    });
    rows.collect()
}

struct World {
    setup: Setup,
    book: Book,
    now: DateTime<Utc>,
    queue: Vec<Copy>,
    /// The IDs of all entries, in the order in which they were given.
    given: Vec<String>,
    lead: BTreeMap<&'static str, i64>,
    /// Of each option that the lead holds bought, what each order has opened and what is
    /// left of that. The last one is closed first.
    opened: BTreeMap<&'static str, Vec<(i64, i64)>>,
    /// What has filled, with its sign.
    held: BTreeMap<(AccountId, String), i64>,
    missed: BTreeSet<(AccountId, &'static str)>,
    orders: usize,
}

impl World {
    fn new() -> World {
        let followers = [
            follower("F", times(dec!(1))),
            follower("G", times(dec!(0.5))),
        ];
        World {
            setup: setup(&followers),
            book: lead_holds(0),
            now: now(),
            queue: Vec::new(),
            given: Vec::new(),
            lead: BTreeMap::new(),
            opened: BTreeMap::new(),
            held: BTreeMap::new(),
            missed: BTreeSet::new(),
            orders: 0,
        }
    }

    fn event(&mut self, event: &Event) -> Checked {
        if event.is_next_day {
            self.now += TimeDelta::days(1);
            self.missed.clear();
            // The day counts also in a book that was not cleaned up.
            if event.lots > 0 {
                self.book = prune(&self.book, self.now.date_naive());
            }
        }
        if let Some(state) = &event.turn {
            self.setup.followers[0].state = state.clone();
        }
        self.lead(event);
        for tenths in &event.settles {
            if !self.queue.is_empty() {
                self.settle(*tenths, event.hidden)?;
            }
        }
        self.check_uncovered()
    }

    /// Of the lead's order that brings its net from `before` to `after`.
    fn count_opened(&mut self, name: &'static str, before: i64, after: i64) {
        let orders = self.opened.entry(name).or_default();
        let mut closes = before.max(0) - after.max(0);
        while closes > 0 {
            let (opened, left) = orders.pop().unwrap();
            if left > closes {
                orders.push((opened, left - closes));
            }
            closes -= left.min(closes);
        }
        if closes < 0 {
            orders.push((-closes, -closes));
        }
    }

    /// Whether this follower has less of an option of this underlying than its own size
    /// gives, with all that still comes.
    fn is_lacking(&self, account: &AccountId, on: &str) -> bool {
        let mut followers = self.setup.followers.iter();
        let follower = followers.find(|row| row.account == *account).unwrap();
        let Size::Multiplier(size) = follower.size else {
            unreachable!("both have a multiplier");
        };
        let mut options = self.opened.iter().filter(|(name, _)| series(name).0 == on);
        options.any(|(name, orders)| {
            let part = orders.iter().map(|(opened, left)| {
                let all = (size * Decimal::from(*opened)).floor();
                (all * Decimal::from(*left) / Decimal::from(*opened)).floor()
            });
            let held = self.held.get(&(account.clone(), name.to_string()));
            let queue = self.queue.iter().filter(|row| is_entry(row));
            let coming = queue.filter(|row| {
                row.follower == *account && row.key.instrument.0 == *name && row.side == Buy
            });
            let coming: i64 = coming.map(|row| row.units).sum();
            Decimal::from(held.map_or(0, |held| *held.max(&0)) + coming) < part.sum()
        })
    }

    /// The sold units that nothing covers, by follower and underlying.
    fn check_uncovered(&self) -> Checked {
        let (contracts, today) = (known(None), self.now.date_naive());
        for follower in &self.setup.followers {
            let account = &follower.account;
            let of = (account, Some(&follower.size));
            let found = uncovered(&self.book, of, &contracts, &BTreeMap::new(), today);
            for on in ["X", "Y"] {
                let expected: i64 = [true, false]
                    .map(|is_call| -self.free_units(account, (on, is_call), &self.queue).min(0))
                    .iter()
                    .sum();
                let of_series = found
                    .iter()
                    .find(|row| series(&row.sold[0].0.instrument.0).0 == on);
                let units =
                    of_series.map_or(0, |row| row.sold.iter().map(|(_, units)| units).sum());
                prop_assert_eq!(units, expected, "{} {}", account.0, on);
                let is_missed =
                    self.missed.contains(&(account.clone(), on)) || self.is_lacking(account, on);
                let expected = match is_missed {
                    true => WhyBare::Missed,
                    false if self.is_by_size(account, on) => WhyBare::Size,
                    false => WhyBare::AsTheLead,
                };
                prop_assert!(of_series.is_none_or(|row| row.why == expected));
            }
        }
        Ok(())
    }

    /// Whether the lead has covered all that it has sold of a kind, and this follower is
    /// short of cover for its own also when all that it waits for has filled.
    fn is_by_size(&self, account: &AccountId, on: &str) -> bool {
        [true, false].into_iter().any(|is_call| {
            let is_like = |name: &str| series(name) == (on, is_call);
            let of_lead = self.lead.iter().filter(|(name, _)| is_like(name));
            let of_lead: Vec<i64> = of_lead.map(|(_, net)| *net).collect();
            let has_sold = of_lead.iter().any(|net| *net < 0);
            let own = self.queue.iter().filter(|copy| copy.follower == *account);
            let own: Vec<&Copy> = own.filter(|copy| is_like(&copy.key.instrument.0)).collect();
            let leaves = |name: &str| {
                let mut exits = own.iter().filter(|copy| !is_entry(copy));
                exits.any(|copy| copy.key.instrument.0 == name)
            };
            let held = self.held.iter();
            let held = held.filter(|((of, name), _)| of == account && is_like(name));
            let stays = held.filter(|((_, name), _)| !leaves(name));
            // Sold ones are looked at once the exit that ends them is over.
            let comes = own.iter().filter(|copy| {
                is_entry(copy) && (copy.side == Buy || !leaves(&copy.key.instrument.0))
            });
            let comes = comes.map(|copy| copy.side.sign() * copy.units);
            let all: i64 = stays.map(|(_, units)| units).sum::<i64>() + comes.sum::<i64>();
            has_sold && of_lead.iter().sum::<i64>() >= 0 && all < 0
        })
    }

    fn lead(&mut self, event: &Event) {
        let (name, ..) = OPTIONS[event.option];
        let side = if event.lots > 0 { Buy } else { Sell };
        self.orders += 1;
        let order = LeadOrder {
            key: key(name),
            state: OrderState::Filled,
            segment: Some(Segment::Options),
            ..order(&format!("O{}", self.orders), side, event.lots.abs())
        };
        let step = self.step(&order);
        let before = self.lead.entry(name).or_default();
        let after = *before + event.lots;
        let is_opening = after * event.lots > 0;
        let had = std::mem::replace(before, after);
        self.count_opened(name, had, after);
        if is_opening && side == Buy {
            for follower in &self.setup.followers {
                let account = &follower.account;
                let mut copies = step.copies.iter();
                let is_sent = |copy: &Copy| {
                    copy.follower == *account && is_entry(copy) && copy.state == CopyState::Pending
                };
                if !copies.any(is_sent) {
                    self.missed.insert((account.clone(), series(name).0));
                }
            }
        }
        self.book = step.book;
        let pending = |copy: &Copy| copy.state == CopyState::Pending;
        let ids = step.copies.iter().map(|copy| copy.id.clone());
        self.given.extend(ids);
        self.queue.extend(step.copies.into_iter().filter(pending));
    }

    fn step(&self, order: &LeadOrder) -> Step {
        let conditions = Conditions {
            now: self.now,
            ..conditions(&self.setup)
        };
        let (book, setup) = (&self.book, &self.setup);
        let (tick, seen) = (dec!(0.05), Seen::Live);
        on_lead_order(book, setup, order, tick, OWN_APP, seen, &conditions)
    }

    /// Whether the lead has bought an option of this series today that this follower
    /// neither has nor has missed yet.
    fn is_one_coming(&self, copy: &Copy) -> bool {
        let is_it = |row: &&Copy| {
            is_entry(row)
                && row.side == Buy
                && row.follower == copy.follower
                && row.created_at.date_naive() == self.now.date_naive()
                && series(&row.key.instrument.0).0 == series(&copy.key.instrument.0).0
        };
        self.queue.iter().find(is_it).is_some()
    }

    fn place(&self, copy: &Copy) -> usize {
        self.given.iter().position(|id| *id == copy.id).unwrap()
    }

    /// Whether the units of this copy would be without cover beside those of these
    /// other copies.
    fn is_uncovered(&self, copy: &Copy, others: &[Copy]) -> bool {
        let (on, is_call) = series(&copy.key.instrument.0);
        let account = &copy.follower;
        let is_missed =
            self.missed.contains(&(account.clone(), on)) || self.is_lacking(account, on);
        if !is_missed && !self.is_one_coming(copy) {
            return false;
        }
        self.free_units(account, (on, is_call), others) < copy.units
    }

    /// Bought units that cover nothing yet, or below 0 the sold ones without cover.
    fn free_units(&self, account: &AccountId, kind: (&str, bool), others: &[Copy]) -> i64 {
        let is_like = |name: &str| series(name) == kind;
        let own = |row: &&Copy| row.follower == *account && is_like(&row.key.instrument.0);
        let others: Vec<&Copy> = others.iter().filter(own).collect();
        let leaves = |name: &str| {
            let mut exits = others.iter().filter(|row| !is_entry(row));
            exits.any(|row| row.key.instrument.0 == name)
        };
        let held = self.held.iter();
        let held = held.filter(|((of, name), _)| of == account && is_like(name));
        let units: i64 = held
            .map(|((_, name), units)| match *units > 0 && leaves(name) {
                true => 0,
                false => *units,
            })
            .sum();
        let sells = others
            .iter()
            .filter(|row| is_entry(row) && row.side == Sell);
        units - sells.map(|row| row.units).sum::<i64>()
    }

    /// Before an exit runs, the entries of its position are ended.
    fn end_entries_before(&mut self, exit: &Copy) {
        let is_its = |row: &Copy| {
            is_entry(row)
                && row.follower == exit.follower
                && row.key == exit.key
                && self.place(row) < self.place(exit)
        };
        let (ended, left): (Vec<Copy>, Vec<Copy>) = self.queue.iter().cloned().partition(is_its);
        self.queue = left;
        for copy in ended {
            self.book = settle_part(&self.book, &copy, 0).0;
        }
    }

    fn size(&self, copy: &Copy) -> &Size {
        let mut followers = self.setup.followers.iter();
        let follower = followers.find(|row| row.account == copy.follower);
        &follower.unwrap().size
    }

    /// Settles the oldest copy that waits.
    fn settle(&mut self, tenths: i64, hidden: Option<usize>) -> Checked {
        let copy = self.queue.remove(0);
        if !is_entry(&copy) {
            self.end_entries_before(&copy);
        }
        // What the lead closed since then takes its cover away all the same.
        // Sold ones that were given before it and still wait need theirs first.
        let is_before = |row: &Copy| self.place(row) < self.place(&copy);
        let others = self.queue.iter();
        let others = others.filter(|row| !is_entry(row) || is_before(row));
        let others: Vec<Copy> = others.cloned().collect();
        let today = self.now.date_naive();
        let is_uncovered =
            copy.side == Sell && is_entry(&copy) && self.is_uncovered(&copy, &others);
        let found = match is_entry(&copy) {
            true => cover_of(&self.book, &copy, self.size(&copy), &known(None), today),
            false => Cover::Enough,
        };
        if is_uncovered && self.is_one_coming(&copy) {
            prop_assert_eq!(found, Cover::OnItsWay, "{}", copy.id);
            self.queue.push(copy);
            return Ok(());
        }
        prop_assert_eq!(found == Cover::Missing, is_uncovered, "{}", copy.id);
        prop_assert!(found != Cover::OnItsWay);
        prop_assert!(found != Cover::Unknown);
        if is_entry(&copy) {
            let half_known = cover_of(&self.book, &copy, self.size(&copy), &known(hidden), today);
            prop_assert!(!is_uncovered || half_known != Cover::Enough, "{}", copy.id);
        }
        let tenths = if is_uncovered { 0 } else { tenths };
        let (book, sent, filled) = settle_part(&self.book, &copy, tenths);
        self.book = book;
        let id = (copy.follower.clone(), copy.key.instrument.0.clone());
        *self.held.entry(id).or_default() += copy.side.sign() * filled;
        let is_of_today = copy.created_at.date_naive() == today;
        if is_of_today && is_entry(&copy) && copy.side == Buy && filled < copy.units.max(sent) {
            let on = series(&copy.key.instrument.0).0;
            self.missed.insert((copy.follower, on));
        }
        Ok(())
    }
}

fn is_entry(copy: &Copy) -> bool {
    matches!(copy.kind, CopyKind::Entry { .. })
}

proptest! {
    #![proptest_config(crate::config())]

    #[test]
    fn sold_options_are_copied_only_with_their_cover(events in events()) {
        let mut world = World::new();
        for event in &events {
            world.event(event)?;
        }
    }
}
