//! The lead once more, written another way: a stack of what its orders opened.
//! It never calls the rules that it checks.

use std::collections::{BTreeMap, BTreeSet};

use tradinx_core::{LeadOrder, PositionKey};

use crate::history::History;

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
}

/// Above 0 for long units, below 0 for short ones. The last one is on top.
type Stack = Vec<(String, i64)>;

#[derive(Default)]
pub struct Lead {
    /// The most units that were ever reported for an order. A broker can take
    /// a fill back, but nobody can take back the copies of it.
    filled: BTreeMap<String, i64>,
    opened: BTreeMap<String, i64>,
    over: BTreeSet<String>,
    stacks: BTreeMap<PositionKey, Stack>,
}

impl Lead {
    pub fn new(history: &History) -> Lead {
        let mut lead = Lead::default();
        for order in &history.earlier {
            if let Some(id) = &order.order_id {
                lead.filled.insert(id.clone(), order.filled_units);
                if order.state.is_final() {
                    lead.over.insert(id.clone());
                }
            }
        }
        for (key, units) in history.positions() {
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

    pub fn hear(&mut self, order: &LeadOrder) -> Heard {
        let Some(id) = &order.order_id else {
            return Heard::default();
        };
        let known = self.filled.entry(id.clone()).or_default();
        let units = (order.filled_units - *known).max(0);
        *known += units;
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
        }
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
