//! Plays the updates of a lead through the rules and does with each copy what
//! the service does. Every step is checked.
//!
//! The rules must hold for what was heard, in the order in which it was heard.
//! What that means for odd histories:
//! - An order counts by the most units that it was ever reported with, whatever
//!   comes after that: a smaller number, a refusal, or the same order in another
//!   row. A follower keeps what it bought for a fill that a broker takes back.
//!   Only a look at the lead's positions can tell that (`lead_differs`).
//! - More units than were ordered, or units after the end, count like others.
//! - A close that is heard before its open looks like a short position. It is
//!   copied like one, and the open closes it again.
//! - A fill that is too old, or with a time that is far ahead, gives no entry. It
//!   still counts for the lead's position, so its close asks for nothing.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use tradinx_core::{
    catch_up, check_delay, holds_other_side, is_within_maximum, on_copy_ended, on_copy_filled,
    on_exit_failed, on_exit_unknown, on_late_fill, on_lead_order, plan_exit, prune, start_day,
    AccountId, Book, CatchUp, Conditions, Copy, CopyKind, CopyState, LeadOrder, PositionKey, Seen,
    Setup, SkipReason, Step,
};

use crate::chance::Chance;
use crate::checks::{check, Checked, Failure};
use crate::common::{today, OWN_APP};
use crate::expected::TICK;
use crate::history::{is_of, positions, Told};
use crate::lead::Lead;
use crate::positions::Positions;
use rust_decimal::Decimal;

/// More rounds than this at the end mean that it goes on for ever.
const MOST_ROUNDS: usize = 1_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fills {
    /// Every copy fills completely before the next update.
    AtOnce,
    /// Copies wait, fill in parts, late or not at all, and some exits end without
    /// a known result.
    Rough(u64),
}

/// A copy that was given, in the order of the updates.
#[derive(Clone, Debug, PartialEq)]
pub struct Given {
    pub follower: AccountId,
    pub lead_order_id: String,
    pub id: String,
    pub is_entry: bool,
    pub units: i64,
    pub reason: Option<SkipReason>,
    pub limit: Option<Decimal>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Outcome {
    pub given: Vec<Given>,
    /// What filled, in this order. Below 0 for a sale.
    pub trades: Vec<(AccountId, PositionKey, i64)>,
    /// What the accounts hold at the end. Those that are flat are left out.
    pub held: BTreeMap<(AccountId, PositionKey), i64>,
    pub book: Book,
}

/// A copy that waits, and the time of the fill that it is for.
pub struct Job {
    pub copy: Copy,
    pub filled_at: Option<DateTime<Utc>>,
}

pub type Id = (AccountId, PositionKey);

pub struct Player<'a> {
    pub setup: &'a Setup,
    pub conditions: Conditions,
    pub fills: Fills,
    pub chance: Chance,
    pub lead: Lead,
    pub positions: Positions,
    pub book: Book,
    /// What the accounts hold, counted here and not by the rules.
    pub held: BTreeMap<Id, i64>,
    pub entered: BTreeMap<(AccountId, String), i64>,
    pub queue: Vec<Job>,
    pub given_up: Vec<Copy>,
    pub in_doubt: Vec<Copy>,
    /// Where an exit has failed and nobody has asked for what is owed since.
    pub failed: BTreeSet<Id>,
    pub ids: BTreeSet<String>,
    pub given: Vec<Given>,
    pub trades: Vec<(AccountId, PositionKey, i64)>,
}

pub fn play(told: &Told, setup: &Setup, fills: Fills) -> Result<Outcome, Failure> {
    let mut player = Player::new(&told.earlier, setup, fills);
    for arrival in &told.arrivals {
        player.conditions.now = arrival.now;
        for order in &arrival.orders {
            player.hear(order, arrival.seen)?;
        }
        if arrival.seen == Seen::AfterReconnect {
            player.ask_for_the_rest();
        }
    }
    player.end()?;
    let held = player.held.into_iter().filter(|(_, units)| *units != 0);
    Ok(Outcome {
        given: player.given,
        trades: player.trades,
        held: held.collect(),
        book: player.book,
    })
}

impl<'a> Player<'a> {
    fn new(earlier: &[LeadOrder], setup: &'a Setup, fills: Fills) -> Player<'a> {
        let seed = match fills {
            Fills::AtOnce => 0,
            Fills::Rough(seed) => seed,
        };
        let followers = setup.followers.iter();
        Player {
            setup,
            conditions: Conditions {
                now: DateTime::<Utc>::MIN_UTC,
                logged_in: followers.map(|row| row.account.clone()).collect(),
                day_pnl: BTreeMap::new(),
                day_unreadable: BTreeSet::new(),
                unclear: BTreeSet::new(),
            },
            fills,
            chance: Chance::new(seed),
            lead: Lead::new(earlier),
            positions: Positions::default(),
            book: Book::begin("S1", earlier, &positions(earlier)),
            held: BTreeMap::new(),
            entered: BTreeMap::new(),
            queue: Vec::new(),
            given_up: Vec::new(),
            in_doubt: Vec::new(),
            failed: BTreeSet::new(),
            ids: BTreeSet::new(),
            given: Vec::new(),
            trades: Vec::new(),
        }
    }

    fn hear(&mut self, order: &LeadOrder, seen: Seen) -> Checked {
        self.begin_day(order);
        let step = self.step(order, seen);
        let filled_at = step.fill.as_ref().and_then(|fill| fill.at);
        let heard = self.lead.hear(order);
        self.book = step.book;
        self.check_lead(order, &heard, step.fill.map_or(0, |fill| fill.units))?;
        self.check_ignored(order, seen, heard.units > 0)?;
        let net = self.lead.net(&order.key);
        self.positions.close(order, &heard, net);
        if heard.units > 0 {
            // This fill gives the exit for what an earlier one has left.
            self.failed.retain(|(_, key)| *key != order.key);
        }
        self.check_given(order, &heard, seen, &step.copies)?;
        for copy in step.copies {
            if copy.state == CopyState::Pending {
                self.queue.push(Job { copy, filled_at });
            }
        }
        match self.fills {
            Fills::AtOnce => {
                while !self.queue.is_empty() {
                    self.settle(0, true)?;
                }
                self.check_exact(order)
            }
            Fills::Rough(_) => self.go_on(false),
        }
    }

    /// The service does this before each order of today.
    fn begin_day(&mut self, order: &LeadOrder) {
        let id = order.order_id.as_ref();
        if id.is_none_or(|id| is_of(id, today())) {
            let started = start_day(&self.book, &BTreeMap::new(), &BTreeMap::new(), today());
            self.book = prune(&started, today());
        }
    }

    pub fn step(&self, order: &LeadOrder, seen: Seen) -> Step {
        on_lead_order(
            &self.book,
            self.setup,
            order,
            TICK,
            OWN_APP,
            seen,
            &self.conditions,
        )
    }

    /// Some of the copies come to an end, or with `is_last` all of them.
    fn go_on(&mut self, is_last: bool) -> Checked {
        let mut place = 0;
        while place < self.queue.len() {
            if self.is_behind(place) || !is_last && self.chance.one_in(3) {
                place += 1;
            } else {
                self.settle(place, is_last)?;
            }
        }
        self.fill_late(is_last);
        self.end_doubt(is_last);
        if is_last {
            self.ask_for_the_rest();
        }
        self.check_rough()
    }

    /// Copies of one follower and position are done one after the other.
    fn is_behind(&self, place: usize) -> bool {
        let copy = &self.queue[place].copy;
        let mut earlier = self.queue[..place].iter();
        earlier.any(|job| job.copy.follower == copy.follower && job.copy.key == copy.key)
    }

    fn settle(&mut self, place: usize, is_full: bool) -> Checked {
        let job = self.queue.remove(place);
        match job.copy.kind {
            CopyKind::Entry { .. } => {
                self.settle_entry(&job, is_full);
                Ok(())
            }
            CopyKind::Exit { .. } => self.settle_exit(&job.copy, is_full),
        }
    }

    fn settle_entry(&mut self, job: &Job, is_full: bool) {
        let copy = &job.copy;
        let mut followers = self.setup.followers.iter();
        let follower = followers.find(|row| row.account == copy.follower);
        let follower = follower.expect("a copy is for one of the followers");
        let is_sent = !holds_other_side(&self.book, &copy.follower, &copy.key, copy.side)
            && is_within_maximum(&self.book, copy, follower.max_lots)
            && check_delay(self.setup, follower, job.filled_at, self.conditions.now).is_ok();
        if !is_sent {
            self.book = on_copy_ended(&self.book, &copy.id);
            return;
        }
        let steps = match self.chance.below(6) {
            _ if is_full => vec![copy.units],
            0..=2 => vec![copy.units],
            3 => vec![self.part_of(copy), copy.units],
            4 => vec![self.part_of(copy)],
            _ => vec![0],
        };
        let copy = steps.into_iter().fold(copy.clone(), |copy, total| {
            self.book = on_copy_filled(&self.book, &copy, total, price(), one(), today());
            self.count(copy, total)
        });
        self.book = on_copy_ended(&self.book, &copy.id);
        if copy.filled_units < copy.units {
            self.given_up.push(copy);
        }
    }

    fn part_of(&mut self, copy: &Copy) -> i64 {
        let lots = (copy.units / copy.lot_size).unsigned_abs();
        self.chance.below(lots) as i64 * copy.lot_size
    }

    /// The account has these units now.
    fn count(&mut self, copy: Copy, total: i64) -> Copy {
        let units = copy.side.sign() * (total - copy.filled_units);
        let id = (copy.follower.clone(), copy.key.clone());
        self.positions.fill(&copy, total, self.held_by(&id));
        *self.held.entry(id.clone()).or_default() += units;
        if units != 0 {
            self.trades.push((id.0, id.1, units));
        }
        Copy {
            filled_units: total,
            average_price: (total > 0).then(price),
            ..copy
        }
    }

    fn settle_exit(&mut self, copy: &Copy, is_full: bool) -> Checked {
        let id = (copy.follower.clone(), copy.key.clone());
        let (book, units) = plan_exit(&self.book, copy);
        self.book = book;
        let against = -self.held_by(&id) * copy.side.sign();
        let doubted = self.in_doubt.iter();
        let doubted = doubted
            .filter(|exit| exit.follower == id.0 && exit.key == id.1 && exit.side == copy.side);
        let free = against - doubted.map(|exit| exit.units).sum::<i64>();
        check(
            units >= 0 && units <= free.max(0),
            "an exit is larger than what is held",
            || format!("{}: {units} of {free}", copy.id),
        )?;
        let copy = Copy {
            units,
            ..copy.clone()
        };
        let total = match self.chance.below(10) {
            _ if is_full || units == 0 => units,
            0..=6 => units,
            7 => self.part_of(&copy),
            8 => 0,
            _ => {
                self.book = on_exit_unknown(&self.book, &copy);
                self.in_doubt.push(copy);
                return Ok(());
            }
        };
        self.book = on_copy_filled(&self.book, &copy, total, price(), one(), today());
        let is_failed = total < units;
        self.book = match is_failed {
            true => on_exit_failed(&self.book, &copy),
            false => on_copy_ended(&self.book, &copy.id),
        };
        self.count(copy, total);
        // Another one at once would only fail again.
        match is_failed {
            true => drop(self.failed.insert(id)),
            false => self.catch_up(id),
        }
        Ok(())
    }

    /// Entries that were given up fill after all, or never.
    fn fill_late(&mut self, is_last: bool) {
        for copy in std::mem::take(&mut self.given_up) {
            if !is_last && !self.chance.one_in(4) {
                self.given_up.push(copy);
                continue;
            }
            if self.chance.one_in(2) {
                continue;
            }
            let total = copy.units;
            let late = on_late_fill(&self.book, &copy, total, price(), one(), today());
            self.book = late.book;
            let copy = self.count(copy, total);
            self.catch_up((copy.follower, copy.key));
        }
    }

    /// It becomes known if an exit has filled. When the units are gone by then,
    /// because an entry filled late, it is taken for one that has not.
    fn end_doubt(&mut self, is_last: bool) {
        for copy in std::mem::take(&mut self.in_doubt) {
            if !is_last && !self.chance.one_in(4) {
                self.in_doubt.push(copy);
                continue;
            }
            let id = (copy.follower.clone(), copy.key.clone());
            let is_there = -self.held_by(&id) * copy.side.sign() >= copy.units;
            let total = match is_there && self.chance.one_in(2) {
                true => copy.units,
                false => 0,
            };
            self.book = on_copy_filled(&self.book, &copy, total, price(), one(), today());
            self.book = on_copy_ended(&self.book, &copy.id);
            self.count(copy, total);
            self.catch_up(id);
        }
    }

    /// Looks for what is owed wherever nothing is on its way, like the service
    /// does after a reconnect and when a market opens.
    fn ask_for_the_rest(&mut self) {
        let ids: Vec<Id> = self.held.keys().cloned().collect();
        for id in ids {
            let mut jobs = self.queue.iter();
            if !jobs.any(|job| job.copy.follower == id.0 && job.copy.key == id.1) {
                self.catch_up(id);
            }
        }
    }

    /// Gives the exit for what is owed now.
    fn catch_up(&mut self, id: Id) {
        self.failed.remove(&id);
        let name = format!("owed:{}", self.ids.len());
        let now = self.conditions.now;
        let answer = catch_up(&self.book, self.setup, &id.0, &id.1, &name, now);
        let CatchUp::Exit(due) = answer else {
            return;
        };
        let (book, copy) = *due;
        // One without units would end at once and lead to the same again.
        if plan_exit(&book, &copy).1 > 0 {
            self.ids.insert(name);
            self.book = book;
            self.queue.push(Job {
                copy,
                filled_at: None,
            });
        }
    }

    /// Everything that is open comes to an end, and it is asked for the rest.
    fn end(&mut self) -> Checked {
        let mut rounds = 0;
        loop {
            self.go_on(true)?;
            if self.queue.is_empty() && self.given_up.is_empty() && self.in_doubt.is_empty() {
                break;
            }
            rounds += 1;
            check(rounds < MOST_ROUNDS, "it never ends", String::new)?;
        }
        for (id, held) in &self.held {
            self.check_side(id)?;
            check(
                !self.positions.is_too_much(id, *held),
                "a follower holds more than its share",
                || format!("{} holds {held}", id.0 .0),
            )?;
        }
        Ok(())
    }
}

fn price() -> Decimal {
    Decimal::ONE_HUNDRED
}

fn one() -> Decimal {
    Decimal::ONE
}
