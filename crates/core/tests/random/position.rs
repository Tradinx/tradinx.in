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

/// What a follower has of one position.
#[derive(Default)]
pub struct Position {
    pub net: i64,
    /// By the order of the lead that they were copied from.
    filled: BTreeMap<String, i64>,
    /// How much of that the exits so far leave to the follower. Closes that it
    /// missed are still in it.
    asked: BTreeMap<String, Decimal>,
    due: Vec<Due>,
    pub exits: BTreeMap<String, Running>,
    /// The exits of which nobody knows what became.
    pub lost: Vec<Copy>,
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
            let filled = Decimal::from(*self.filled.get(&order.id)?);
            let to_come: i64 = self.to_come(order).iter().map(|(closed, _)| closed).sum();
            Some(filled * Decimal::from(order.left + to_come) / Decimal::from(order.units))
        });
        orders.sum()
    }

    /// Units that an order of `side` closes.
    pub fn against(&self, side: Side) -> i64 {
        (-self.net * side.sign()).max(0)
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

    /// The units of an exit. What it asks for is due from now on.
    pub fn work_out(&mut self, id: &str) -> i64 {
        let exit = self.exits.get_mut(id).unwrap();
        exit.units = Some(0);
        let (side, closes) = (exit.side, exit.closes.clone());
        let (is_of_an_order, is_flat) = (exit.is_of_an_order, exit.is_flat);
        let is_all = is_flat && self.net.signum() != side.sign();
        let has_closed =
            is_all && !self.asked.is_empty() || closes.keys().any(|id| self.asked.contains_key(id));
        self.take(&closes, is_all);
        let doubted: i64 = self.lost_against().iter().map(|(_, units)| *units).sum();
        let free = (self.against(side) - doubted).max(0);
        let is_free = |due: &&Due| due.by.is_none();
        let due: i64 = self.due.iter().filter(is_free).map(|due| due.units).sum();
        let (due, others) = (due.min(free), (free - due).max(0));
        let kept: Decimal = self.asked.values().sum();
        let owed = (Decimal::from(others) - kept).round_dp(DECIMALS);
        let own = match () {
            () if owed <= Decimal::ZERO => 0,
            () if kept.is_zero() => others,
            () if owed < Decimal::from(LOT) && is_of_an_order && has_closed => {
                self.one_lot_is_due(others.min(LOT))
            }
            () => lots_down(owed),
        };
        for due in self.due.iter_mut().filter(|due| due.by.is_none()) {
            due.by = Some(id.to_string());
        }
        self.exits.get_mut(id).unwrap().units = Some(due + own);
        due + own
    }

    /// The lost exits of the side that is held, and their units.
    fn lost_against(&self) -> Vec<(String, i64)> {
        let lost = self.lost.iter();
        let lost = lost.filter(|exit| self.against(exit.side) > 0);
        lost.map(|exit| (exit.id.clone(), exit.units)).collect()
    }

    /// The lost exits count as answered, so theirs are due too.
    fn one_lot_is_due(&mut self, units: i64) -> i64 {
        self.due.retain(|due| due.by.is_none());
        let lost = self.lost_against().into_iter();
        self.due.extend(lost.map(|(id, units)| Due {
            units,
            by: Some(id),
        }));
        self.due.push(Due { units, by: None });
        units
    }

    /// Nobody answers.
    pub fn lose(&mut self, exit: &Copy) {
        self.exits.remove(&exit.id);
        self.lost.push(exit.clone());
    }

    /// It is over, and what it has not sold is still due.
    pub fn end(&mut self, id: &str) {
        self.exits.remove(id);
        self.lost.retain(|lost| lost.id != id);
        for due in &mut self.due {
            due.by.take_if(|by| by == id);
        }
    }

    /// So many units of an exit fill. Never more than there are.
    pub fn close(&mut self, exit: &Copy, units: i64, lead: &Lead) {
        let closes = units.min(self.against(exit.side));
        self.take_due(&exit.id, closes, (closes - exit.units).max(0));
        self.net += exit.side.sign() * closes;
        if closes > 0 && self.net == 0 {
            // It is ahead of its share in those that the lead still holds.
            self.filled.retain(|id, _| lead.holds(id));
            self.asked.retain(|id, _| lead.holds(id));
        }
    }

    /// Of `units` the exit's own go first. `others` more were not planned: then
    /// those go first that no other exit has.
    fn take_due(&mut self, id: &str, units: i64, others: i64) {
        let is_own = |due: &Due| due.by.as_deref() == Some(id);
        let mut left = units - others;
        for due in self.due.iter_mut().filter(|due| is_own(due)) {
            left -= due.take(left);
        }
        let mut left = others;
        self.due.sort_by_key(|due| due.by.is_some());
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
        self.net += units;
        let opens = units.abs() - closes;
        let part = lead.map_or(Decimal::ONE, |lead| {
            let mut orders = lead.orders.iter();
            let order = orders.find(|order| order.id == order_id);
            order.map_or(Decimal::ZERO, |order| self.part(order))
        });
        let asked = Decimal::from(opens) * part;
        if opens > 0 {
            *self.filled.entry(order_id.to_string()).or_default() += opens;
        }
        if asked > Decimal::ZERO {
            *self.asked.entry(order_id.to_string()).or_default() += asked;
        }
    }

    /// The account turns out to hold nothing.
    pub fn is_gone(&mut self) {
        self.net = 0;
        self.filled.clear();
        self.asked.clear();
        self.due.clear();
        self.lost.clear();
    }
}
