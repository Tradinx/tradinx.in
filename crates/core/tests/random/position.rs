//! A simple model of what the lead and a follower have of one position. It knows
//! nothing of the book and never calls the rules that it checks.

use std::collections::BTreeMap;

use rust_decimal::prelude::ToPrimitive;
use rust_decimal::Decimal;
use tradinx_core::{Copy, Side};

pub const LOT: i64 = 75;

/// Decimals that count when owed units are turned into lots.
const DECIMALS: u32 = 9;

/// One order of the lead.
struct Opened {
    id: String,
    units: i64,
    left: i64,
    /// The units of each close, and how many there were before it.
    closes: Vec<(i64, i64)>,
}

/// The lead's position in one instrument, the oldest order first.
#[derive(Default)]
pub struct Lead {
    pub net: i64,
    orders: Vec<Opened>,
}

/// What an order closed of each order before it: the units, and how many there
/// were.
pub type Closes = BTreeMap<String, (i64, i64)>;

impl Lead {
    /// Closes the newest units first, and gives what it closed.
    pub fn trade(&mut self, id: &str, units: i64) -> Closes {
        let against = (self.net * units < 0).then_some(self.net.abs());
        let mut to_close = units.abs().min(against.unwrap_or(0));
        let opens = units.abs() - to_close;
        let mut closed = BTreeMap::new();
        for order in self.orders.iter_mut().rev() {
            let closes = to_close.min(order.left);
            if closes > 0 {
                closed.insert(order.id.clone(), (closes, order.left));
                order.closes.push((closes, order.left));
            }
            order.left -= closes;
            to_close -= closes;
        }
        if opens > 0 {
            self.orders.push(Opened {
                id: id.to_string(),
                units: opens,
                left: opens,
                closes: Vec::new(),
            });
        }
        self.net += units;
        closed
    }

    /// It holds so many units, whatever its orders say. What it lost is closed
    /// like by an order, and what it has in addition is closed last.
    pub fn turns_out(&mut self, net: i64) -> Closes {
        let is_same_side = self.net.signum() == net.signum();
        let left = match is_same_side {
            true => self.net.abs().min(net.abs()),
            false => 0,
        };
        let closes = self.trade("", self.net.signum() * (left - self.net.abs()));
        let own = Opened {
            id: String::new(),
            units: net.abs() - left,
            left: net.abs() - left,
            closes: Vec::new(),
        };
        self.orders.insert(0, own);
        self.net = net;
        closes
    }

    fn holds(&self, id: &str) -> bool {
        let mut orders = self.orders.iter();
        orders.any(|order| order.left > 0 && order.id == id)
    }
}

/// An exit that is not over.
pub struct Running {
    pub side: Side,
    /// None until it is worked out.
    pub units: Option<i64>,
    pub closes: Closes,
    /// The lead had left the side when it was given, or just before.
    pub is_flat: bool,
    /// It is for an order of the lead. All of them have ended.
    pub is_of_an_order: bool,
}

/// Units that go in any case, whatever the lead holds.
struct Due {
    units: i64,
    /// The exit that sells them, or may have sold them.
    by: Option<String>,
}

impl Due {
    fn take(&mut self, most: i64) -> i64 {
        let taken = self.units.min(most);
        self.units -= taken;
        taken
    }
}

/// An exit of which nobody knows what became.
pub struct Lost {
    pub id: String,
    pub side: Side,
    pub units: i64,
    /// Those that no other order has closed instead of it.
    pub due: i64,
}

/// What a follower has of one position.
#[derive(Default)]
pub struct Position {
    pub net: i64,
    /// By the order of the lead that they were copied from.
    filled: BTreeMap<String, Decimal>,
    /// How much of that the exits so far leave to the follower. Closes that it
    /// missed are still in it.
    asked: BTreeMap<String, Decimal>,
    due: Vec<Due>,
    pub exits: BTreeMap<String, Running>,
    /// The oldest first.
    pub lost: Vec<Lost>,
    /// True once the lead has closed something while the follower had stopped.
    pub has_missed: bool,
    /// True when a close gave no exit while an earlier one was not worked out.
    /// Until it is, the order in which the two count is open, and with it who
    /// has which units.
    pub is_between: bool,
}

fn lots_down(units: Decimal) -> i64 {
    let lots = (units.round_dp(DECIMALS) / Decimal::from(LOT)).floor();
    lots.to_i64().unwrap() * LOT
}

fn lots_up(units: Decimal) -> i64 {
    -lots_down(-units)
}

impl Position {
    /// True while an exit is not worked out.
    pub fn is_waiting(&self) -> bool {
        self.exits.values().any(|exit| exit.units.is_none())
    }

    /// True while the order of two closes is open, see `is_between`.
    pub fn is_open_to_doubt(&self) -> bool {
        self.is_between && self.is_waiting()
    }

    /// The closes of an order for exits that are not worked out.
    fn to_come(&self, order: &Opened) -> Vec<(i64, i64)> {
        let waiting = self.exits.values().filter(|exit| exit.units.is_none());
        let to_come = waiting.filter_map(|exit| exit.closes.get(&order.id));
        to_come.copied().collect()
    }

    /// What is left of one unit of an order after all closes but those to come.
    fn part(&self, order: &Opened) -> Decimal {
        let to_come = self.to_come(order);
        let closes = order.closes.iter().filter(|close| !to_come.contains(close));
        closes.fold(Decimal::ONE, |part, (closed, before)| {
            part * Decimal::from(before - closed) / Decimal::from(*before)
        })
    }

    /// What the lead still holds its part of. Closes to come do not count yet.
    fn kept(&self, lead: &Lead) -> Decimal {
        let orders = lead.orders.iter().filter_map(|order| {
            let filled = *self.filled.get(&order.id)?;
            let to_come: i64 = self.to_come(order).iter().map(|(closed, _)| closed).sum();
            Some(filled * Decimal::from(order.left + to_come) / Decimal::from(order.units))
        });
        orders.sum()
    }

    /// Units that an order of `side` closes.
    pub fn against(&self, side: Side) -> i64 {
        (-self.net * side.sign()).max(0)
    }

    /// Units of lost exits of `side`, without those that are held. The oldest ones
    /// have sold those.
    pub fn doubt_beyond(&self, side: Side) -> Vec<(String, i64)> {
        let mut held = self.against(side);
        let mut beyond = Vec::new();
        for lost in self.lost.iter().filter(|lost| lost.side == side) {
            let units = (lost.units - held).max(0);
            held = (held - lost.units).max(0);
            if units > 0 {
                beyond.push((lost.id.clone(), units));
            }
        }
        beyond
    }

    fn due(&self) -> i64 {
        self.due.iter().map(|due| due.units).sum()
    }

    /// All units that the lead does not hold.
    pub fn not_of_the_lead(&self, lead: &Lead) -> i64 {
        let held = self.net.abs();
        if self.net * lead.net <= 0 {
            return held;
        }
        let others = held - self.due();
        self.due() + (others - lots_up(self.kept(lead))).max(0)
    }

    /// What exits take or will take in the end.
    fn owed_in_the_end(&self, has_left: bool) -> i64 {
        let held = self.net.abs();
        let own = self.exits.values();
        let waiting: Vec<&Running> = own
            .filter(|exit| exit.units.is_none() && self.against(exit.side) > 0)
            .collect();
        if has_left || waiting.iter().any(|exit| exit.is_flat) {
            return held;
        }
        let kept = self.asked.iter().map(|(id, units)| {
            let closes = waiting.iter().filter_map(|exit| exit.closes.get(id));
            closes.fold(*units, |units, (closed, before)| {
                units * Decimal::from(before - closed) / Decimal::from(*before)
            })
        });
        let kept = lots_up(kept.sum());
        let due = self.due().min(held);
        due + (held - due - kept).max(0)
    }

    /// The lead turned out to hold `now` instead of `before`, and `closes` is
    /// what it lost. Gives the units that go only by hand, with their sign.
    pub fn put_aside(&mut self, closes: &Closes, before: i64, now: i64) -> i64 {
        if self.net == 0 {
            self.take(closes, false);
            return 0;
        }
        let has_left = |net: i64| self.net * net <= 0;
        let (had_left, has_left) = (has_left(before), has_left(now));
        if had_left {
            if !has_left {
                self.asked.clear();
                self.filled.clear();
            }
            return 0;
        }
        let owed = self.owed_in_the_end(false);
        self.take(closes, has_left);
        let units = self.owed_in_the_end(has_left) - owed;
        let units = self.net.signum() * units;
        self.net -= units;
        units
    }

    /// The user takes the units that the lead does not hold, or all. Those that may be
    /// sold stay. Gives them with their sign. Nothing is on its way.
    ///
    /// `least` is None for all. `by_hand` may be sold by lost exits of the user.
    pub fn gives(&mut self, lead: &Lead, least: Option<i64>, by_hand: i64) -> i64 {
        if self.net == 0 {
            return 0;
        }
        let is_all = least.is_none();
        let side = if self.net > 0 { Side::Sell } else { Side::Buy };
        let sum = |units: fn(&Lost) -> i64| self.lost_of(side).map(units).sum::<i64>();
        let (all, doubted) = match is_all {
            true => (self.net.abs(), sum(|lost| lost.units)),
            false => (self.not_of_the_lead(lead), sum(|lost| lost.due) + by_hand),
        };
        let own = (all - doubted).max(0);
        let free = self.net.abs() - sum(|lost| lost.units);
        let more = (least.map_or(0, |least| least.min(free)) - own).max(0);
        if is_all || self.net * lead.net <= 0 {
            self.asked.clear();
            self.filled.clear();
        }
        let of_the_lead = |id: &String| {
            let mut orders = lead.orders.iter();
            let order = orders.find(|order| order.id == *id && order.left > 0)?;
            let filled = *self.filled.get(id)?;
            Some(filled * Decimal::from(order.left) / Decimal::from(order.units))
        };
        let asked = self.asked.keys();
        let asked = asked.filter_map(|id| Some((id.clone(), of_the_lead(id)?)));
        self.asked = asked.collect();
        for lost in self
            .lost
            .iter_mut()
            .filter(|lost| is_all && lost.side == side)
        {
            lost.due = lost.units;
        }
        self.due.retain(|due| due.by.is_some());
        if more > 0 {
            self.keeps_at_most(self.net.abs() - own - more);
        }
        let units = self.net.signum() * (own + more);
        self.net -= units;
        self.less_is_due(more, side, lead);
        units
    }

    /// Of the lead's orders together, each made smaller by the same part.
    pub fn keeps_at_most(&mut self, most: i64) {
        let (most, sum) = (Decimal::from(most), self.asked.values().sum::<Decimal>());
        if most.is_zero() {
            self.asked.clear();
            self.filled.clear();
        } else if sum > most {
            for units in self.asked.values_mut() {
                *units = *units * most / sum;
            }
            for units in self.filled.values_mut() {
                *units = *units * most / sum;
            }
        }
    }

    /// An exit on its way is for more than is due.
    pub fn sells_too_much(&self, lead: &Lead) -> bool {
        let mut exits = self.exits.iter();
        exits.any(|(id, exit)| {
            exit.units
                .is_some_and(|units| self.due_of(id, lead) < units)
        })
    }

    pub fn has_lost_too_much(&self) -> bool {
        self.lost.iter().any(|lost| lost.due < lost.units)
    }

    /// The lead closed something, and there is an exit for it, or nothing to
    /// exit. When it has left the side with that, nothing is asked for any more.
    /// That goes for the other side too, which was sold before the lead did.
    pub fn take(&mut self, closes: &Closes, has_left: bool) {
        if has_left {
            self.asked.clear();
            self.filled.clear();
            return;
        }
        for (id, (closed, before)) in closes {
            if let Some(units) = self.asked.get_mut(id) {
                *units = *units * Decimal::from(before - closed) / Decimal::from(*before);
            }
        }
        self.asked.retain(|_, units| !units.is_zero());
    }

    /// The units of an exit. What it asks for is due from now on. `by_hand` may be sold
    /// by lost exits of the user.
    pub fn work_out(&mut self, id: &str, by_hand: i64) -> i64 {
        let exit = self.exits.get_mut(id).unwrap();
        exit.units = Some(0);
        let (side, closes) = (exit.side, exit.closes.clone());
        let (is_of_an_order, is_flat) = (exit.is_of_an_order, exit.is_flat);
        let is_all = is_flat && self.net.signum() != side.sign();
        let has_closed =
            is_all && !self.asked.is_empty() || closes.keys().any(|id| self.asked.contains_key(id));
        self.take(&closes, is_all);
        let held = self.against(side);
        if held == 0 {
            // What is due is for the other side.
            return 0;
        }
        let sum = |units: fn(&Lost) -> i64| self.lost_of(side).map(units).sum::<i64>();
        let (doubted, counted) = (sum(|lost| lost.units), sum(|lost| lost.due));
        let is_free = |due: &&Due| due.by.is_none();
        let due: i64 = self.due.iter().filter(is_free).map(|due| due.units).sum();
        // More can be in doubt than is held, when the user has taken the others.
        let rest = (held - counted).max(0);
        let due = due.min(rest);
        let others = rest - due;
        let kept: Decimal = self.asked.values().sum();
        let owed = (Decimal::from(others) - kept).round_dp(DECIMALS);
        let is_one_lot = owed < Decimal::from(LOT) && is_of_an_order && has_closed;
        let (own, is_one_lot) = match () {
            () if owed <= Decimal::ZERO => (0, false),
            () if kept.is_zero() => (others, false),
            () if is_one_lot => (others.min(LOT), true),
            () => (lots_down(owed), false),
        };
        // What is in doubt cannot be sent.
        let units = (due + own).min((held - doubted - by_hand).max(0));
        let of_the_lot = due + if is_one_lot { own } else { 0 };
        self.due.retain(|due| due.by.is_some());
        self.due.push(Due {
            units: of_the_lot.min(units),
            by: Some(id.to_string()),
        });
        self.is_due_later(due + own - units, (of_the_lot - units).max(0));
        if is_one_lot {
            self.all_lost_are_due(id, side);
        }
        self.due.retain(|due| due.units > 0);
        self.exits.get_mut(id).unwrap().units = Some(units);
        units
    }

    /// So many units more of the lost exits are due, and of those so many go in
    /// any case.
    fn is_due_later(&mut self, units: i64, of_the_lot: i64) {
        let (mut units, mut of_the_lot, net) = (units, of_the_lot, self.net);
        for lost in self.lost.iter_mut() {
            if net * lost.side.sign() < 0 {
                let more = units.min(lost.units - lost.due);
                lost.due += more;
                units -= more;
                let lot = of_the_lot.min(more);
                of_the_lot -= lot;
                let by = Some(lost.id.clone());
                self.due.push(Due { units: lot, by });
            }
        }
    }

    /// The lost exits that close units of this position with orders of `side`.
    fn lost_of(&self, side: Side) -> impl Iterator<Item = &Lost> {
        let lost = self.lost.iter().filter(move |lost| lost.side == side);
        lost.filter(|lost| self.against(lost.side) > 0)
    }

    /// One lot is due for this exit. The lost ones count as answered, so theirs
    /// are due too.
    fn all_lost_are_due(&mut self, id: &str, side: Side) {
        self.due.retain(|due| due.by.as_deref() == Some(id));
        let lost = self.lost_of(side).map(|lost| Due {
            units: lost.due,
            by: Some(lost.id.clone()),
        });
        let lost: Vec<Due> = lost.collect();
        self.due.extend(lost);
    }

    /// All units that no exit so far has left to the follower.
    fn owed(&self, lead: &Lead) -> i64 {
        let held = self.net.abs();
        if self.net * lead.net <= 0 {
            return held;
        }
        let due = self.due().min(held);
        due + (held - due - lots_up(self.asked.values().sum())).max(0)
    }

    /// An order of `side` has closed units, and so many of them were not due from
    /// it. Of what is left to sell, the lost exits may have sold theirs, and
    /// nothing else has. So they only lose what is more than all that is owed, and
    /// first the one that was lost last.
    fn less_is_due(&mut self, unplanned: i64, side: Side, lead: &Lead) {
        let own = self.lost.iter().filter(|lost| lost.side == side);
        let due: i64 = own.map(|lost| lost.due).sum();
        let mut less = (due - self.owed(lead)).min(unplanned).max(0);
        let own = self.lost.iter_mut().rev();
        for lost in own.filter(|lost| lost.side == side) {
            let taken = less.min(lost.due);
            lost.due -= taken;
            less -= taken;
            let mut dues = self.due.iter_mut();
            if let Some(due) = dues.find(|due| due.by.as_ref() == Some(&lost.id)) {
                due.units = due.units.min(lost.due);
            }
        }
        self.due.retain(|due| due.units > 0);
    }

    /// What is still due of an exit on its way. An order that has filled since it
    /// was worked out can have closed its units.
    fn due_of(&self, id: &str, lead: &Lead) -> i64 {
        let running = self.exits.get(id);
        let Some((side, units)) = running.and_then(|exit| Some((exit.side, exit.units?))) else {
            return 0;
        };
        let held = self.against(side);
        let counted: i64 = self.lost_of(side).map(|lost| lost.due).sum();
        let is_lost = |due: &&Due| {
            self.lost
                .iter()
                .any(|lost| due.by.as_ref() == Some(&lost.id))
        };
        let of_lost: i64 = self.due.iter().filter(is_lost).map(|due| due.units).sum();
        let lot = (self.due() - of_lost).min(held - counted);
        let open = self.not_of_the_lead(lead).max(self.owed(lead)).min(held);
        (open - counted).max(lot).clamp(0, held).min(units)
    }

    /// Nobody answers.
    pub fn lose(&mut self, exit: &Copy, lead: &Lead, by_hand: i64) {
        let due = self.due_of(&exit.id, lead);
        self.exits.remove(&exit.id);
        let doubted: i64 = self.lost_of(exit.side).map(|lost| lost.units).sum();
        // It may have sold these. Only what is in doubt already is not from it.
        let free = (self.against(exit.side) - doubted - by_hand).max(0);
        self.pass_on(&exit.id, exit.side, (due - free).max(0));
        let due = due.min(free);
        for own in self
            .due
            .iter_mut()
            .filter(|own| own.by.as_ref() == Some(&exit.id))
        {
            own.units = own.units.min(due);
        }
        self.due.retain(|due| due.units > 0);
        self.lost.push(Lost {
            id: exit.id.clone(),
            side: exit.side,
            units: exit.units,
            due,
        });
    }

    /// It is over, and what it has not sold is still due.
    pub fn end(&mut self, id: &str, lead: &Lead) {
        let due = self.due_of(id, lead);
        let running = self.exits.remove(id).map(|exit| (exit.side, due));
        let lost = self.lost.iter().position(|lost| lost.id == id);
        let lost = lost.map(|place| self.lost.remove(place));
        if let Some((side, due)) = running.or(lost.map(|lost| (lost.side, lost.due))) {
            self.pass_on(id, side, due);
        }
        for due in &mut self.due {
            due.by.take_if(|by| by == id);
        }
    }

    /// The exit does not sell these units. The lost ones may have sold them, as
    /// far as they were for more than is due from them.
    fn pass_on(&mut self, id: &str, side: Side, units: i64) {
        let room: i64 = self.lost_of(side).map(|lost| lost.units - lost.due).sum();
        let units = units.min(room);
        let mut own = self.due.iter_mut();
        let own = own.find(|due| due.by.as_deref() == Some(id));
        let of_the_lot = own.map_or(0, |own| own.take(units));
        self.is_due_later(units, of_the_lot);
        self.due.retain(|due| due.units > 0);
    }

    /// So many units of an exit fill. Never more than there are.
    pub fn close(&mut self, exit: &Copy, units: i64, lead: &Lead) {
        let closes = units.min(self.against(exit.side));
        // Another order can have closed its units meanwhile.
        let still_due = self.due_of(&exit.id, lead);
        let mut lost = self.lost.iter_mut();
        let lost = lost.find(|lost| lost.id == exit.id);
        let planned = lost.as_ref().map_or(still_due, |lost| lost.due);
        if let Some(lost) = lost {
            lost.units -= closes;
            lost.due -= closes.min(planned);
        }
        let others = (closes - planned).max(0);
        if let Some(running) = self.exits.get_mut(&exit.id) {
            running.units = running.units.map(|units| (units - closes).max(0));
        }
        self.take_due(&exit.id, closes, others);
        self.net += exit.side.sign() * closes;
        self.less_is_due(others, exit.side, lead);
        if closes > 0 && self.net == 0 {
            // It is ahead of its share in those that the lead still holds.
            self.filled.retain(|id, _| lead.holds(id));
            self.asked.retain(|id, _| lead.holds(id));
        }
    }

    /// Of `units` the exit's own go first. `others` more were not planned: then
    /// those go first that no other exit has, and then
    /// those of the exit that was lost last.
    fn take_due(&mut self, id: &str, units: i64, others: i64) {
        let is_own = |due: &Due| due.by.as_deref() == Some(id);
        let mut left = units - others;
        for due in self.due.iter_mut().filter(|due| is_own(due)) {
            left -= due.take(left);
        }
        let mut left = others;
        let lost: Vec<&str> = self.lost.iter().map(|lost| lost.id.as_str()).collect();
        self.due.sort_by_key(|due| {
            let by = due.by.as_deref()?;
            let place = lost.iter().rev().position(|lost| *lost == by);
            Some(place.unwrap_or(lost.len()))
        });
        for due in &mut self.due {
            left -= due.take(left);
        }
        self.due.retain(|due| due.units > 0);
    }

    /// An entry fills. `lead` is there when it comes after it was given up: then
    /// the follower keeps only what the lead still holds of it.
    pub fn fill(&mut self, order_id: &str, units: i64, lead: Option<&Lead>) {
        let is_against = self.net * units < 0;
        let closes = match is_against {
            true => units.abs().min(self.net.abs()),
            false => 0,
        };
        self.take_due("", closes, closes);
        if is_against && closes == self.net.abs() {
            self.filled.clear();
            self.asked.clear();
        }
        if let Some(lead) = lead.filter(|_| closes > 0) {
            self.net += units.signum() * closes;
            let side = if units > 0 { Side::Buy } else { Side::Sell };
            self.less_is_due(closes, side, lead);
            self.net -= units.signum() * closes;
        }
        self.net += units;
        let opens = units.abs() - closes;
        let part = lead.map_or(Decimal::ONE, |lead| {
            let mut orders = lead.orders.iter();
            let order = orders.find(|order| order.id == order_id);
            order.map_or(Decimal::ZERO, |order| self.part(order))
        });
        let asked = Decimal::from(opens) * part;
        if opens > 0 {
            *self.filled.entry(order_id.to_string()).or_default() += Decimal::from(opens);
        }
        if asked > Decimal::ZERO {
            *self.asked.entry(order_id.to_string()).or_default() += asked;
        }
    }

    /// The account turns out to hold nothing.
    pub fn is_gone(&mut self) {
        self.lost.clear();
        if self.net == 0 {
            // It is ahead of its share, and that stays.
            return;
        }
        self.net = 0;
        self.filled.clear();
        self.asked.clear();
        self.due.clear();
    }
}
