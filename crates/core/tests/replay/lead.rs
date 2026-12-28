//! The lead once more, written another way: a stack of what its orders opened.
//! It never calls the rules that it checks.

use std::collections::{BTreeMap, BTreeSet};

use rust_decimal::Decimal;
use tradinx_core::{LeadOrder, PositionKey};

use crate::history::positions;

/// What one update means.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Heard {
    pub units: i64,
    /// Units of `units` that add to a position.
    pub opens: i64,
    /// All that the order has opened, with this update.
    pub opened: i64,
    /// Units closed and units before that, per order that had opened them.
    pub closed: Vec<(String, i64, i64)>,
    /// True for the first update that says that the order is over.
    pub is_ending: bool,
    /// True from then on.
    pub is_over: bool,
    /// What the lead paid for `units`. None when the broker does not say it.
    pub price: Option<Decimal>,
}

/// Above 0 for long units, below 0 for short ones. The last one is on top.
type Stack = Vec<(String, i64)>;

#[derive(Default)]
pub struct Lead {
    /// The most units that were ever reported for an order. A broker can take
    /// a fill back, but nobody can take back the copies of it.
    filled: BTreeMap<String, i64>,
    opened: BTreeMap<String, i64>,
    /// Units of an order with a known price, and their value.
    paid: BTreeMap<String, (i64, Decimal)>,
    over: BTreeSet<String>,
    stacks: BTreeMap<PositionKey, Stack>,
}

impl Lead {
    pub fn new(earlier: &[LeadOrder]) -> Lead {
        let mut lead = Lead::default();
        for order in earlier {
            if let Some(id) = &order.order_id {
                lead.filled.insert(id.clone(), order.filled_units);
                if order.state.is_final() {
                    lead.over.insert(id.clone());
                }
            }
        }
        for (key, units) in positions(earlier) {
            let earlier = lead.net(&key);
            let stack = vec![(String::new(), earlier + units)];
            lead.stacks.insert(key, stack);
        }
        lead.stacks.retain(|_, stack| stack[0].1 != 0);
        lead
    }

    pub fn net(&self, key: &PositionKey) -> i64 {
        let stack = self.stacks.get(key).into_iter().flatten();
        stack.map(|(_, units)| units).sum()
    }

    /// Only orders of the copier have a tag or an app in these histories.
    pub fn hear(&mut self, order: &LeadOrder) -> Heard {
        let is_own = order.client_tag.is_some() || order.partner_client_id.is_some();
        let Some(id) = order.order_id.as_ref().filter(|_| !is_own) else {
            return Heard::default();
        };
        let known = self.filled.entry(id.clone()).or_default();
        let units = (order.filled_units - *known).max(0);
        *known += units;
        let price = (units > 0).then(|| self.pay(id, order)).flatten();
        let is_ending = order.state.is_final() && self.over.insert(id.clone());
        let stack = self.stacks.entry(order.key.clone()).or_default();
        let (closed, opens) = trade(stack, id, order.side.sign() * units);
        let opened = self.opened.entry(id.clone()).or_default();
        *opened += opens;
        Heard {
            units,
            opens,
            opened: *opened,
            closed,
            is_ending,
            is_over: self.over.contains(id),
            price,
        }
    }

    /// The broker gives the average of all units. So the new ones cost what the
    /// value has grown by.
    fn pay(&mut self, id: &str, order: &LeadOrder) -> Option<Decimal> {
        let average = order.average_price.filter(|price| *price > Decimal::ZERO)?;
        let value = average * Decimal::from(order.filled_units);
        let (units, paid) = self.paid.get(id).copied().unwrap_or_default();
        let price = (value - paid) / Decimal::from(order.filled_units - units);
        if price <= Decimal::ZERO {
            return None;
        }
        self.paid
            .insert(id.to_string(), (order.filled_units, value));
        Some(price)
    }
}

/// Closes from the top, and puts the rest on the units of the same order.
fn trade(stack: &mut Stack, id: &str, units: i64) -> (Vec<(String, i64, i64)>, i64) {
    let (mut left, mut closed) = (units, Vec::new());
    while let Some((order, top)) = stack.last_mut() {
        if left == 0 || top.signum() == left.signum() {
            break;
        }
        let closes = left.abs().min(top.abs());
        closed.push((order.clone(), closes, top.abs()));
        *top += left.signum() * closes;
        left -= left.signum() * closes;
        if *top == 0 {
            stack.pop();
        }
    }
    if left != 0 {
        match stack.iter_mut().find(|(order, _)| order == id) {
            Some((_, own)) => *own += left,
            None => stack.push((id.to_string(), left)),
        }
    }
    (closed, left.abs())
}
