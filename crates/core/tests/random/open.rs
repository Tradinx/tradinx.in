//! What is open of copied units that the lead does not hold, against a simple
//! model that knows nothing of the book: how much of each order the lead still
//! has, and what the broker filled for the followers.
//!
//! Two followers and two positions, so nothing is counted for the wrong one.

use std::collections::BTreeMap;

use proptest::prelude::*;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    catch_up, exit_units, holds_other_side, on_copy_ended, on_exit_dropped, on_exit_failed,
    on_exit_unknown, on_late_fill, on_units_gone, open_units, plan_exit, units_too_many, Book,
    CatchUp, Copy, CopyKind, CopyState, FollowerState, LeadOrder, OpenUnits, Setup, Side,
};

use crate::common::*;
use crate::world::Checked;

const FOLLOWERS: [&str; 2] = ["F", "G"];
const KEYS: [&str; 2] = ["I1", "I2"];
const LOT: i64 = 75;

type Place = (&'static str, &'static str);

#[derive(Clone, Copy, Debug)]
enum Fate {
    Fills,
    Fails,
    /// Nobody answers. This many of ten lots have filled.
    Lost(i64),
    /// The account turns out to hold nothing.
    Gone,
}

#[derive(Clone, Copy, Debug)]
enum Event {
    Lead {
        key: usize,
        is_buy: bool,
        lots: i64,
    },
    /// The follower stops, or goes on.
    Switch(usize),
    /// Does the next thing of the exit or entry that is first in line.
    Work {
        fate: Fate,
        is_late: bool,
    },
    /// It becomes known what the oldest lost exit has filled.
    Settle,
    /// The oldest entry that was given up fills after all.
    LateFill,
}

fn events() -> impl Strategy<Value = Vec<Event>> {
    let lead = (0..2usize, any::<bool>(), 1..5i64);
    let lead = lead.prop_map(|(key, is_buy, lots)| Event::Lead { key, is_buy, lots });
    let fate = prop_oneof![
        5 => Just(Fate::Fills),
        2 => Just(Fate::Fails),
        3 => (0..=10i64).prop_map(Fate::Lost),
        1 => Just(Fate::Gone),
    ];
    let work = (fate, prop::bool::weighted(0.2));
    let work = work.prop_map(|(fate, is_late)| Event::Work { fate, is_late });
    let event = prop_oneof![
        5 => lead,
        1 => (0..2usize).prop_map(Event::Switch),
        12 => work,
        2 => Just(Event::Settle),
        2 => Just(Event::LateFill),
    ];
    prop::collection::vec(event, 1..60)
}

/// One order of the lead.
struct Opened {
    id: String,
    units: i64,
    left: i64,
}

/// The lead's position in one instrument, the oldest order first.
#[derive(Default)]
struct Lead {
    net: i64,
    orders: Vec<Opened>,
}

impl Lead {
    /// Closes the newest units first, and gives what it closed of each order.
    fn trade(&mut self, id: &str, units: i64) -> BTreeMap<String, i64> {
        let against = (self.net * units < 0).then_some(self.net.abs());
        let mut to_close = units.abs().min(against.unwrap_or(0));
        let opens = units.abs() - to_close;
        let mut closed = BTreeMap::new();
        for order in self.orders.iter_mut().rev() {
            let closes = to_close.min(order.left);
            order.left -= closes;
            to_close -= closes;
            if closes > 0 {
                closed.insert(order.id.clone(), closes);
            }
        }
        if opens > 0 {
            self.orders.push(Opened {
                id: id.to_string(),
                units: opens,
                left: opens,
            });
        }
        self.net += units;
        closed
    }

    /// The orders that it still holds units of.
    fn with_units(&self) -> impl Iterator<Item = &str> {
        let orders = self.orders.iter().filter(|order| order.left > 0);
        orders.map(|order| order.id.as_str())
    }
}

/// An exit that is not over.
struct Running {
    side: Side,
    /// None until it is worked out.
    units: Option<i64>,
    closes: BTreeMap<String, i64>,
}

/// What a follower has of one position.
#[derive(Default)]
struct Position {
    net: i64,
    /// By the order of the lead that they were copied from.
    filled: BTreeMap<String, i64>,
    exits: BTreeMap<String, Running>,
    /// The exits of which nobody knows what became.
    lost: Vec<Copy>,
    /// True once the lead has closed something while the follower had stopped.
    has_missed: bool,
    /// True when a close gave no exit while an earlier one was not worked out.
    /// Until it is, the order in which the two count is open, and with it who
    /// has which units.
    is_between: bool,
}

impl Position {
    /// True while an exit is not worked out.
    fn is_waiting(&self) -> bool {
        self.exits.values().any(|exit| exit.units.is_none())
    }

    /// True while the order of two closes is open, see `is_between`.
    fn is_open_to_doubt(&self) -> bool {
        self.is_between && self.is_waiting()
    }

    /// What the follower should still have, when the lead's closes of exits that
    /// are not worked out do not count yet.
    fn kept(&self, lead: &Lead) -> Decimal {
        let orders = lead.orders.iter().filter_map(|order| {
            let filled = Decimal::from(*self.filled.get(&order.id)?);
            let waiting = self.exits.values().filter(|exit| exit.units.is_none());
            let to_come: i64 = waiting.filter_map(|exit| exit.closes.get(&order.id)).sum();
            Some(filled * Decimal::from(order.left + to_come) / Decimal::from(order.units))
        });
        orders.sum()
    }

    /// All units that the lead does not hold.
    fn not_of_the_lead(&self, lead: &Lead) -> i64 {
        let held = self.net.abs();
        match self.net * lead.net > 0 {
            true => exit_units(held, self.kept(lead), LOT, false),
            false => held,
        }
    }

    fn fill(&mut self, order_id: &str, units: i64) {
        let is_against = self.net * units < 0;
        let closes = if is_against {
            units.abs().min(self.net.abs())
        } else {
            0
        };
        if is_against && closes == self.net.abs() {
            self.filled.clear();
        }
        self.net += units;
        let opens = units.abs() - closes;
        if opens > 0 {
            *self.filled.entry(order_id.to_string()).or_default() += opens;
        }
    }
}

struct World {
    setup: Setup,
    book: Book,
    leads: BTreeMap<&'static str, Lead>,
    positions: BTreeMap<Place, Position>,
    line: Vec<Copy>,
    lost: Vec<(Copy, i64)>,
    late: Vec<Copy>,
    names: usize,
    /// See `is_beyond_the_model`.
    had_one_lot: bool,
}

fn place(copy: &Copy) -> Place {
    let follower = FOLLOWERS.into_iter().find(|name| copy.follower.0 == *name);
    let key = KEYS.into_iter().find(|id| copy.key.instrument.0 == *id);
    (follower.unwrap(), key.unwrap())
}

impl World {
    fn new() -> World {
        let sizes = [dec!(1), dec!(3)];
        let followers = FOLLOWERS.iter().zip(sizes);
        let followers: Vec<_> = followers
            .map(|(name, size)| follower(name, times(size)))
            .collect();
        let places = FOLLOWERS
            .into_iter()
            .flat_map(|name| KEYS.map(|id| (name, id)));
        World {
            setup: setup(&followers),
            book: lead_holds(0),
            leads: KEYS.map(|id| (id, Lead::default())).into(),
            positions: places.map(|at| (at, Position::default())).collect(),
            line: Vec::new(),
            lost: Vec::new(),
            late: Vec::new(),
            names: 0,
            had_one_lot: false,
        }
    }

    fn position(&mut self, copy: &Copy) -> &mut Position {
        self.positions.get_mut(&place(copy)).unwrap()
    }

    fn event(&mut self, at: usize, event: Event) -> Checked {
        match event {
            Event::Lead { key, is_buy, lots } => {
                let side = if is_buy { Side::Buy } else { Side::Sell };
                self.lead(&format!("O{at}"), KEYS[key], side, lots * LOT);
            }
            Event::Switch(which) => {
                let mut setup = self.setup.clone();
                let state = &mut setup.followers[which].state;
                *state = match state {
                    FollowerState::Stopped => FollowerState::On,
                    _ => FollowerState::Stopped,
                };
                self.setup = setup;
            }
            Event::Work { fate, is_late } if !self.line.is_empty() => {
                let copy = self.line.remove(0);
                match copy.kind {
                    CopyKind::Entry { .. } => self.enter(copy, is_late),
                    CopyKind::Exit { .. } if copy.units == 0 => self.work_out(copy)?,
                    CopyKind::Exit { .. } => self.send(copy, fate),
                }
            }
            Event::Settle if !self.lost.is_empty() => self.settle(),
            Event::LateFill if !self.late.is_empty() => self.fill_late(),
            Event::Work { .. } | Event::Settle | Event::LateFill => {}
        }
        Ok(())
    }

    fn lead(&mut self, id: &str, key_id: &'static str, side: Side, units: i64) {
        let order = LeadOrder {
            key: key(key_id),
            lot_size: LOT,
            ..ended(order(id, side, units))
        };
        let step = step(&self.book, &self.setup, &order);
        self.book = step.book;
        let lead = self.leads.get_mut(key_id).unwrap();
        let closed = lead.trade(id, side.sign() * units);
        for ((follower, _), position) in self.positions.iter_mut().filter(|(at, _)| at.1 == key_id)
        {
            let exits = step
                .copies
                .iter()
                .filter(|copy| matches!(copy.kind, CopyKind::Exit { .. }));
            let has_exit = exits.clone().any(|exit| exit.follower.0 == *follower);
            let is_alone = !closed.is_empty() && !has_exit;
            position.has_missed |= is_alone && !self.setup.is_copying(&account(follower));
            position.is_between = position.is_waiting() && (position.is_between || is_alone);
        }
        for copy in step.copies {
            if copy.state != CopyState::Pending {
                continue;
            }
            if matches!(copy.kind, CopyKind::Exit { .. }) {
                self.begin(&copy, closed.clone());
            }
            self.line.push(copy);
        }
    }

    fn begin(&mut self, exit: &Copy, closes: BTreeMap<String, i64>) {
        let running = Running {
            side: exit.side,
            units: None,
            closes,
        };
        self.position(exit).exits.insert(exit.id.clone(), running);
    }

    fn enter(&mut self, entry: Copy, is_late: bool) {
        let (account, key) = (&entry.follower, &entry.key);
        let is_wanted = self.setup.is_copying(account)
            && !holds_other_side(&self.book, account, key, entry.side);
        if is_wanted && !is_late {
            self.book = fill(&self.book, &entry, entry.units);
            let units = entry.side.sign() * entry.units;
            self.position(&entry).fill(&entry.lead_order_id, units);
        }
        self.book = on_copy_ended(&self.book, &entry.id);
        if is_wanted && is_late {
            self.late.push(entry);
        }
    }

    /// An exit stays first in line until it is over.
    fn work_out(&mut self, exit: Copy) -> Checked {
        let (planned, _) = plan_exit(&self.book, &exit);
        // Also of one that is dropped: its lot was due all the same.
        self.had_one_lot |= planned.exiting.iter().any(|exit| exit.is_one_lot);
        if !self.setup.is_copying(&exit.follower) {
            self.book = on_exit_dropped(&self.book, &exit);
            self.position(&exit).exits.remove(&exit.id);
            return Ok(());
        }
        let (book, units) = plan_exit(&self.book, &exit);
        self.book = book;
        if units == 0 {
            self.end(&exit);
            return Ok(());
        }
        let running = self.position(&exit).exits.get_mut(&exit.id);
        running.unwrap().units = Some(units);
        self.line.insert(0, Copy { units, ..exit });
        Ok(())
    }

    fn send(&mut self, exit: Copy, fate: Fate) {
        match fate {
            Fate::Fills => {
                self.close(&exit, exit.units);
                self.end(&exit);
            }
            Fate::Fails => {
                self.book = on_exit_failed(&self.book, &exit);
                self.position(&exit).exits.remove(&exit.id);
            }
            Fate::Lost(tenths) => {
                self.book = on_exit_unknown(&self.book, &exit);
                let position = self.position(&exit);
                position.exits.remove(&exit.id);
                position.lost.push(exit.clone());
                let filled = exit.units / LOT * tenths / 10 * LOT;
                self.lost.push((exit, filled));
            }
            Fate::Gone => {
                self.book = on_units_gone(&self.book, &exit.follower, &exit.key, 0);
                let position = self.position(&exit);
                position.net = 0;
                position.filled.clear();
                position.lost.clear();
                self.end(&exit);
            }
        }
    }

    /// So many units of the exit fill. Never more than there are.
    fn close(&mut self, exit: &Copy, units: i64) {
        let id = place(exit);
        let owed = self.positions[&id].not_of_the_lead(&self.leads[id.1]);
        if !self.positions[&id].is_open_to_doubt() {
            let is_against = self.positions[&id].net * exit.side.sign() < 0;
            let owed = if is_against { owed } else { 0 };
            assert_eq!(
                units_too_many(&self.book, exit, units),
                (units - owed).max(0)
            );
        }
        self.book = fill(&self.book, exit, units);
        let lead = &self.leads[id.1];
        let left: Vec<&str> = lead.with_units().collect();
        let position = self.positions.get_mut(&id).unwrap();
        let held = (-position.net * exit.side.sign()).max(0);
        position.net += exit.side.sign() * units.min(held);
        if position.net == 0 {
            // It is ahead of its share in those that the lead still holds.
            position.filled.retain(|id, _| left.contains(&id.as_str()));
        }
    }

    /// It is over, and the next one is given when something is owed.
    fn end(&mut self, exit: &Copy) {
        self.book = on_copy_ended(&self.book, &exit.id);
        self.position(exit).exits.remove(&exit.id);
        self.next(exit);
    }

    fn next(&mut self, copy: &Copy) {
        self.names += 1;
        let (id, now) = (format!("next:{}", self.names), now());
        let due = catch_up(&self.book, &self.setup, &copy.follower, &copy.key, &id, now);
        if let CatchUp::Exit(due) = due {
            if plan_exit(&due.0, &due.1).1 > 0 {
                self.book = due.0;
                self.begin(&due.1, BTreeMap::new());
                self.line.push(due.1);
            }
        }
    }

    fn settle(&mut self) {
        let (exit, filled) = self.lost.remove(0);
        let position = self.position(&exit);
        let Some(at) = position.lost.iter().position(|lost| lost.id == exit.id) else {
            // Its units are written off.
            return;
        };
        position.lost.remove(at);
        self.close(&exit, filled);
        self.end(&exit);
    }

    fn fill_late(&mut self) {
        let entry = self.late.remove(0);
        let (price, one, day) = (dec!(100), dec!(1), today());
        self.book = on_late_fill(&self.book, &entry, entry.units, price, one, day).book;
        let units = entry.side.sign() * entry.units;
        self.position(&entry).fill(&entry.lead_order_id, units);
        self.next(&entry);
    }

    /// A single lot that was due makes the shares smaller, which the model does
    /// not know. It takes closes that were missed for that to come up here.
    fn is_beyond_the_model(&self) -> bool {
        self.had_one_lot
    }

    fn check(&self) -> Checked {
        for (at, position) in &self.positions {
            let (follower, id) = *at;
            let account = account(follower);
            let open = open_units(&self.book, Some(&self.setup), &account, &key(id));
            let all = position.not_of_the_lead(&self.leads[id]);
            let doubt = in_doubt(position, all);
            let doubted: i64 = doubt.iter().map(|(_, units)| *units).sum();
            let rest = all - doubted;
            if position.is_open_to_doubt() {
                continue;
            }
            prop_assert_eq!(&open.in_doubt, &doubt, "in doubt at {:?}", at);
            prop_assert_eq!(open.exiting + open.left, rest, "open at {:?}", at);
            self.check_exiting(*at, position, &open)?;
        }
        Ok(())
    }

    /// Only an exit that is there takes care of anything, and never of more than
    /// its own units when no other follows it.
    fn check_exiting(&self, at: Place, position: &Position, open: &OpenUnits) -> Checked {
        let is_copying = self.setup.is_copying(&account(at.0));
        let units: Vec<_> = position.exits.values().map(|exit| exit.units).collect();
        let most = match units.iter().copied().sum::<Option<i64>>() {
            Some(sum) if !is_copying || units.is_empty() => sum,
            _ => i64::MAX,
        };
        prop_assert!(open.exiting <= most, "{} of {most} at {at:?}", open.exiting);
        // One for the other side closes nothing of this.
        let closing = position.exits.values();
        let closing = closing.filter(|exit| exit.side.sign() * position.net < 0);
        let own = closing.filter_map(|exit| exit.units);
        let own = own.sum::<i64>().min(open.exiting + open.left);
        prop_assert!(open.exiting >= own, "{} of {own} at {at:?}", open.exiting);
        // The next exit takes what this one does not.
        let is_all = is_copying && !units.is_empty() && !position.has_missed;
        prop_assert!(!is_all || open.left == 0, "{} at {at:?}", open.left);
        Ok(())
    }
}

/// What may be sold already, and never more than is open.
fn in_doubt(position: &Position, all: i64) -> Vec<(String, i64)> {
    let mut left = all;
    let mut doubt = Vec::new();
    let closing = position.lost.iter();
    for exit in closing.filter(|exit| exit.side.sign() * position.net < 0) {
        let open = left.min(exit.units);
        left -= open;
        if open > 0 {
            doubt.push((exit.id.clone(), open));
        }
    }
    doubt
}

proptest! {
    #![proptest_config(crate::config())]

    #[test]
    fn every_unit_that_the_lead_does_not_hold_is_taken_care_of_or_left(events in events()) {
        let mut world = World::new();
        for (at, event) in events.into_iter().enumerate() {
            world.event(at, event)?;
            if world.is_beyond_the_model() {
                return Ok(());
            }
            world.check()?;
        }
    }
}
