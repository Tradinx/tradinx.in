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
    catch_up, holds_other_side, on_copy_ended, on_exit_dropped, on_exit_failed, on_exit_unknown,
    on_late_fill, on_units_gone, open_units, plan_exit, units_by_hand, units_too_many, Book,
    CatchUp, Copy, CopyKind, CopyState, FollowerState, LeadOrder, OpenUnits, Setup, Side,
};

use crate::by_hand::{hands, is_by_hand, without_hand, Aside, Hand};
use crate::common::*;
use crate::position::{Closes, Lead, Position, Running, LOT};
use crate::world::Checked;

pub const FOLLOWERS: [&str; 2] = ["F", "G"];
pub const KEYS: [&str; 2] = ["I1", "I2"];

pub type Place = (&'static str, &'static str);

#[derive(Clone, Copy, Debug)]
pub enum Fate {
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
    /// The same for the exit by hand that is first among them. So one can be
    /// worked out while another exit is on its way.
    WorkByHand(Fate),
    /// So many tenths of the first exit that is on its way fill, and it goes on.
    Part {
        is_by_hand: bool,
        tenths: i64,
    },
    /// The oldest exit by hand that had ended fills some more after all.
    FillEnded(i64),
    /// The oldest entry that was given up fills after all.
    LateFill,
    Hand(Hand),
}

fn size() -> impl Strategy<Value = Decimal> {
    prop_oneof![
        Just(dec!(1)),
        Just(dec!(3)),
        Just(dec!(0.34)),
        Just(dec!(0.5))
    ]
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
    let work_by_hand = fate.clone().prop_map(Event::WorkByHand);
    let part = (any::<bool>(), 0..10i64);
    let part = part.prop_map(|(is_by_hand, tenths)| Event::Part { is_by_hand, tenths });
    let work = (fate, prop::bool::weighted(0.2));
    let work = work.prop_map(|(fate, is_late)| Event::Work { fate, is_late });
    let event = prop_oneof![
        5 => lead,
        1 => (0..2usize).prop_map(Event::Switch),
        12 => work,
        2 => Just(Event::Settle),
        2 => work_by_hand,
        3 => part,
        1 => (1..=10i64).prop_map(Event::FillEnded),
        2 => Just(Event::LateFill),
        6 => hands().prop_map(Event::Hand),
    ];
    prop::collection::vec(event, 1..60)
}

pub struct World {
    pub setup: Setup,
    pub book: Book,
    pub leads: BTreeMap<&'static str, Lead>,
    pub positions: BTreeMap<Place, Position>,
    pub asides: BTreeMap<Place, Aside>,
    /// What was copied and has not gone, with its sign.
    pub copied: BTreeMap<Place, i64>,
    /// What is really there of it. A lost exit that has filled is missing here
    /// at once, and what the user sells too.
    pub accounts: BTreeMap<Place, i64>,
    pub line: Vec<Copy>,
    pub lost: Vec<(Copy, i64)>,
    late: Vec<Copy>,
    /// Exits by hand that have ended without all of their units.
    pub ended: Vec<Copy>,
    /// Orders of the lead that were heard only after "Done".
    pub seen: Vec<LeadOrder>,
    pub names: usize,
}

pub fn place(copy: &Copy) -> Place {
    let follower = FOLLOWERS.into_iter().find(|name| copy.follower.0 == *name);
    let key = KEYS.into_iter().find(|id| copy.key.instrument.0 == *id);
    (follower.unwrap(), key.unwrap())
}

impl World {
    fn new(sizes: [Decimal; 2]) -> World {
        let followers = FOLLOWERS.iter().zip(sizes);
        let followers: Vec<_> = followers
            .map(|(name, size)| follower(name, times(size)))
            .collect();
        let places = FOLLOWERS
            .into_iter()
            .flat_map(|name| KEYS.map(|id| (name, id)));
        let places: Vec<Place> = places.collect();
        World {
            setup: setup(&followers),
            book: lead_holds(0),
            leads: KEYS.map(|id| (id, Lead::default())).into(),
            positions: places.iter().map(|at| (*at, Position::default())).collect(),
            asides: places.iter().map(|at| (*at, Aside::default())).collect(),
            copied: places.iter().map(|at| (*at, 0)).collect(),
            accounts: places.iter().map(|at| (*at, 0)).collect(),
            line: Vec::new(),
            lost: Vec::new(),
            late: Vec::new(),
            ended: Vec::new(),
            seen: Vec::new(),
            names: 0,
        }
    }

    fn position(&mut self, copy: &Copy) -> &mut Position {
        self.positions.get_mut(&place(copy)).unwrap()
    }

    fn event(&mut self, at: usize, event: Event) -> Checked {
        match event {
            Event::Lead { key, is_buy, lots } => {
                let side = if is_buy { Side::Buy } else { Side::Sell };
                self.lead(&format!("O{at}"), KEYS[key], side, lots * LOT)?;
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
            Event::Work { fate, is_late } if !self.line.is_empty() => self.work(fate, is_late)?,
            Event::Settle if !self.lost.is_empty() => self.settle()?,
            Event::LateFill if !self.late.is_empty() => self.fill_late()?,
            Event::Hand(hand) => self.hand(hand)?,
            Event::WorkByHand(fate) => {
                if let Some(at) = self.line.iter().position(is_by_hand) {
                    let exit = self.line.remove(at);
                    self.work_one(exit, fate, false)?;
                }
            }
            Event::Part { is_by_hand, tenths } => self.fill_part(is_by_hand, tenths)?,
            Event::FillEnded(tenths) => self.fill_ended(tenths)?,
            Event::Work { .. } | Event::Settle | Event::LateFill => {}
        }
        Ok(())
    }

    pub fn work(&mut self, fate: Fate, is_late: bool) -> Checked {
        let copy = self.line.remove(0);
        self.work_one(copy, fate, is_late)
    }

    fn work_one(&mut self, copy: Copy, fate: Fate, is_late: bool) -> Checked {
        match copy.kind {
            CopyKind::Entry { .. } => {
                self.enter(copy, is_late);
                Ok(())
            }
            CopyKind::Exit { .. } if is_by_hand(&copy) => match copy.units {
                0 => self.work_out_by_hand(copy),
                _ => self.send_by_hand(copy, fate),
            },
            CopyKind::Exit { .. } if copy.units == 0 => self.work_out(copy),
            CopyKind::Exit { .. } => self.send(copy, fate),
        }
    }

    pub fn lead(&mut self, id: &str, key_id: &'static str, side: Side, units: i64) -> Checked {
        let order = LeadOrder {
            key: key(key_id),
            lot_size: LOT,
            ..ended(order(id, side, units))
        };
        let is_exit = |copy: &&Copy| matches!(copy.kind, CopyKind::Exit { .. });
        let without = step(&without_hand(&self.book), &self.setup, &order).copies;
        let step = step(&self.book, &self.setup, &order);
        let exits: Vec<_> = step.copies.iter().filter(is_exit).collect();
        prop_assert_eq!(exits, without.iter().filter(is_exit).collect::<Vec<_>>());
        self.book = step.book;
        let lead = self.leads.get_mut(key_id).unwrap();
        let before = lead.net;
        let closed = lead.trade(id, side.sign() * units);
        let is_flat = lead.net * side.sign() >= 0;
        for ((follower, _), position) in self.positions.iter_mut().filter(|(at, _)| at.1 == key_id)
        {
            let exits = step
                .copies
                .iter()
                .filter(|copy| matches!(copy.kind, CopyKind::Exit { .. }));
            let has_exit = exits.clone().any(|exit| exit.follower.0 == *follower);
            let is_alone = !closed.is_empty() && !has_exit;
            let is_copying = self.setup.is_copying(&account(follower));
            // Also when an entry for the closed units still waits.
            position.has_missed |= is_alone && !is_copying;
            position.is_between = position.is_waiting() && (position.is_between || is_alone);
            if is_alone && (is_copying || position.against(side) == 0) {
                position.take(&closed, is_flat && position.net == 0);
            }
        }
        for copy in step.copies {
            if copy.state != CopyState::Pending {
                continue;
            }
            if matches!(copy.kind, CopyKind::Exit { .. }) {
                self.begin(&copy, closed.clone(), before);
            }
            self.line.push(copy);
        }
        Ok(())
    }

    /// `before` is what the lead had before the order of the exit.
    fn begin(&mut self, exit: &Copy, closes: Closes, before: i64) {
        let nets = [before, self.leads[place(exit).1].net];
        let has_left = |net: i64| net * exit.side.sign() >= 0;
        let running = Running {
            side: exit.side,
            units: None,
            closes,
            is_flat: nets.into_iter().any(has_left),
            is_of_an_order: !exit.lead_order_id.is_empty(),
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
            let position = self.position(&entry);
            position.fill(&entry.lead_order_id, units, None);
            self.buys(place(&entry), units);
        }
        self.book = on_copy_ended(&self.book, &entry.id);
        if is_wanted && is_late {
            self.late.push(entry);
        }
    }

    /// Units that go to no exit of the rules, because lost exits by hand may have sold
    /// them.
    fn units_beyond(&self, exit: &Copy) -> i64 {
        let position = &self.positions[&place(exit)];
        match position.against(exit.side) {
            0 => 0,
            _ => self
                .hand_beyond(place(exit))
                .iter()
                .map(|(_, units)| units)
                .sum(),
        }
    }

    /// An exit stays first in line until it is over.
    fn work_out(&mut self, exit: Copy) -> Checked {
        let by_hand = self.units_beyond(&exit);
        let expected = self.position(&exit).work_out(&exit.id, by_hand);
        if !self.setup.is_copying(&exit.follower) {
            self.book = on_exit_dropped(&self.book, &exit);
            self.end_of(&exit);
            return Ok(());
        }
        let (book, units) = plan_exit(&self.book, &exit);
        prop_assert_eq!(units, expected, "units of {}", exit.id);
        if by_hand == 0 {
            prop_assert_eq!(units, plan_exit(&without_hand(&self.book), &exit).1);
        }
        self.book = book;
        if units == 0 {
            return self.end(&exit);
        }
        self.line.insert(0, Copy { units, ..exit });
        Ok(())
    }

    fn send(&mut self, exit: Copy, fate: Fate) -> Checked {
        let fate = if self.is_still_due(&exit) {
            fate
        } else {
            Fate::Fails
        };
        let (fate, filled) = self.really(&exit, fate)?;
        match fate {
            Fate::Fills => {
                self.close(&exit, filled);
                self.end(&exit)?;
            }
            Fate::Fails => {
                self.book = on_exit_failed(&self.book, &exit);
                self.end_of(&exit);
            }
            Fate::Lost(_) => {
                self.book = on_exit_unknown(&self.book, &exit);
                let id = place(&exit);
                let by_hand = self.units_beyond(&exit);
                let position = self.positions.get_mut(&id).unwrap();
                position.lose(&exit, &self.leads[id.1], by_hand);
                self.lost.push((exit, filled));
            }
            Fate::Gone => {
                self.book = on_units_gone(&self.book, &exit.follower, &exit.key, 0);
                self.all_gone(place(&exit));
                self.end(&exit)?;
            }
        }
        Ok(())
    }

    /// So many units of the exit fill.
    pub fn close(&mut self, exit: &Copy, units: i64) {
        let id = place(exit);
        let position = &self.positions[&id];
        let by_hand = self.asides[&id].against(exit.side);
        if !position.is_open_to_doubt() {
            let is_against = position.net * exit.side.sign() < 0;
            let owed = position.not_of_the_lead(&self.leads[id.1]);
            let owed = if is_against { owed } else { 0 };
            assert_eq!(
                units_too_many(&self.book, exit, units),
                (units - owed - by_hand).max(0)
            );
        }
        let too_many = units_too_many(&self.book, exit, units);
        let before = &self.book;
        let after = fill(before, exit, units);
        let of = |book: &Book| units_by_hand(book, &exit.follower, &exit.key).abs();
        // What it fills beyond what is due.
        let closed_by_hand = of(before) - of(&after);
        if !position.is_open_to_doubt() {
            let is_against = position.net * exit.side.sign() < 0;
            let owed = position.not_of_the_lead(&self.leads[id.1]);
            let owed = if is_against { owed } else { 0 };
            assert_eq!(closed_by_hand, (units - owed).clamp(0, by_hand));
        }
        self.book = after;
        self.asides.get_mut(&id).unwrap().close(closed_by_hand);
        let position = self.positions.get_mut(&id).unwrap();
        position.close(exit, units - closed_by_hand, &self.leads[id.1]);
        self.closes(exit, units, too_many);
    }

    fn end_of(&mut self, exit: &Copy) {
        let id = place(exit);
        let position = self.positions.get_mut(&id).unwrap();
        position.end(&exit.id, &self.leads[id.1]);
    }

    /// It is over, and the next one is given when something is owed.
    fn end(&mut self, exit: &Copy) -> Checked {
        self.book = on_copy_ended(&self.book, &exit.id);
        self.end_of(exit);
        self.next_of(place(exit))
    }

    pub fn next_of(&mut self, at: Place) -> Checked {
        self.names += 1;
        let id = format!("next:{}", self.names);
        let (follower, key) = (account(at.0), key(at.1));
        let ask = |book: &Book| match catch_up(book, &self.setup, &follower, &key, &id, now()) {
            CatchUp::Exit(due) => (Some(due.1.clone()), CatchUp::Exit(due)),
            other => (None, other),
        };
        let (copy, due) = ask(&self.book);
        if self.hand_beyond(at).is_empty() {
            prop_assert_eq!(copy, ask(&without_hand(&self.book)).0);
        }
        if let CatchUp::Exit(due) = due {
            if plan_exit(&due.0, &due.1).1 > 0 {
                self.book = due.0;
                let net = self.leads[place(&due.1).1].net;
                self.begin(&due.1, BTreeMap::new(), net);
                self.line.push(due.1);
            }
        }
        Ok(())
    }

    pub fn settle(&mut self) -> Checked {
        let (exit, filled) = self.lost.remove(0);
        if is_by_hand(&exit) {
            return self.settle_by_hand(&exit, filled);
        }
        if !self.is_in_doubt(&exit) {
            // Its units are written off.
            return Ok(());
        }
        self.close(&exit, filled);
        self.end(&exit)
    }

    fn fill_late(&mut self) -> Checked {
        let entry = self.late.remove(0);
        if self.is_short_of(place(&entry), entry.side) {
            return Ok(());
        }
        let (price, one, day) = (dec!(100), dec!(1), today());
        self.book = on_late_fill(&self.book, &entry, entry.units, price, one, day).book;
        let units = entry.side.sign() * entry.units;
        let id = place(&entry);
        self.buys(id, units);
        let aside = self.asides.get_mut(&id).unwrap();
        let by_hand = entry.units.min(aside.against(entry.side));
        aside.close(by_hand);
        let units = units - entry.side.sign() * by_hand;
        let position = self.positions.get_mut(&id).unwrap();
        position.fill(&entry.lead_order_id, units, Some(&self.leads[id.1]));
        self.next_of(id)
    }

    fn check(&self) -> Checked {
        self.check_seen()?;
        for row in &self.book.held {
            prop_assert!((0..=row.units.abs()).contains(&row.lot_due), "{row:?}");
        }
        for (id, lead) in &self.leads {
            let layers = self.book.lead_layers.iter();
            let own = layers.filter(|layer| layer.key == key(id));
            let units: i64 = own.map(|layer| layer.units).sum();
            prop_assert_eq!(units, lead.net.abs(), "layers of {}", id);
        }
        for (at, position) in &self.positions {
            let (follower, id) = *at;
            let account = account(follower);
            self.check_by_hand(*at)?;
            self.check_account(*at)?;
            let book = without_hand(&self.book);
            let open = open_units(&book, Some(&self.setup), &account, &key(id));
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
        // One for the other side closes nothing of this.
        let closing = position.exits.values();
        let closing = closing.filter(|exit| exit.side.sign() * position.net < 0);
        let units: Vec<_> = closing.map(|exit| exit.units).collect();
        let most = match units.iter().copied().sum::<Option<i64>>() {
            Some(sum) if !is_copying || position.exits.is_empty() => sum,
            _ => i64::MAX,
        };
        prop_assert!(open.exiting <= most, "{} of {most} at {at:?}", open.exiting);
        let own = units.iter().flatten().sum::<i64>();
        let own = own.min(open.exiting + open.left);
        prop_assert!(open.exiting >= own, "{} of {own} at {at:?}", open.exiting);
        // The next exit takes what this one does not.
        let is_all = is_copying && !position.exits.is_empty() && !position.has_missed;
        prop_assert!(!is_all || open.left == 0, "{} at {at:?}", open.left);
        Ok(())
    }
}

/// What may be sold already, and never more than is open.
pub fn in_doubt(position: &Position, all: i64) -> Vec<(String, i64)> {
    let mut left = all;
    let mut doubt = Vec::new();
    let closing = position.lost.iter();
    for exit in closing.filter(|exit| exit.side.sign() * position.net < 0) {
        let open = left.min(exit.due);
        left -= open;
        if open > 0 {
            doubt.push((exit.id.clone(), open));
        }
    }
    doubt
}

/// All of it in this order, with everything checked after each step.
fn run_all(events: Vec<Event>, sizes: [Decimal; 2]) -> Checked {
    let mut world = World::new(sizes);
    for (at, event) in events.into_iter().enumerate() {
        world.event(at, event)?;
        world.check()?;
    }
    world.check_the_end()
}

/// The random test has found this one. G holds two lots, the exit of one is lost, and the
/// user says that it is gone. The next exit takes the other one, which is still copied, and
/// never the one that is gone: the account has no more than that.
#[test]
fn after_done_the_next_exit_takes_only_what_is_still_copied() {
    let lead = |is_buy: bool, lots: i64| Event::Lead {
        key: 1,
        is_buy,
        lots,
    };
    let work = |fate: Fate| Event::Work {
        fate,
        is_late: false,
    };
    let before = [lead(false, 3), lead(false, 3), lead(true, 1)];
    let fills = std::iter::repeat_with(|| work(Fate::Fills)).take(5);
    let events = before
        .into_iter()
        .chain([work(Fate::Fills), Event::Switch(0)])
        .chain(fills)
        .chain([work(Fate::Lost(0)), Event::Hand(Hand::DoneInDoubt(3))])
        .chain([lead(false, 2), lead(true, 3)]);
    // The exit of the last order is worked out here.
    let events = events.chain((0..4).map(|_| work(Fate::Fills)));

    let result = run_all(events.collect(), [Decimal::ONE, Decimal::new(34, 2)]);

    result.unwrap();
}

/// The random test has found this one too. An exit of F is lost, and then an entry for the
/// other side fills after all. Nothing counts as copied, and the user sells some of the
/// units that nobody has named yet.
#[test]
fn units_too_many_can_go_before_they_are_named() {
    let lead = |key: usize, is_buy: bool| Event::Lead {
        key,
        is_buy,
        lots: 1,
    };
    let work = |fate: Fate, is_late: bool| Event::Work { fate, is_late };
    let fills = || work(Fate::Fills, false);
    let events = vec![
        lead(0, false),
        fills(),
        lead(1, false),
        fills(),
        work(Fate::Fills, true),
        fills(),
        Event::Hand(Hand::Take { key: 1, lots: 0 }),
        lead(1, true),
        fills(),
        lead(1, false),
        fills(),
        work(Fate::Lost(7), false),
        Event::LateFill,
        Event::Hand(Hand::Sells { at: 1, lots: 1 }),
    ];

    run_all(events, [dec!(3), dec!(1)]).unwrap();
}

proptest! {
    #![proptest_config(crate::config())]

    #[test]
    fn every_unit_that_the_lead_does_not_hold_is_taken_care_of_or_left(
        events in events(), sizes in [size(), size()],
    ) {
        run_all(events, sizes)?;
    }
}
