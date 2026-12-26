//! What a test makes happen at the broker after an order was placed.

use tradinx_core::OrderState;

use crate::model::Settlement;
use crate::world::World;

impl World {
    /// The place in the book of the order with this tag. Panics when there is
    /// none, as the test is then wrong.
    pub fn tagged(&self, order_tag: &str) -> usize {
        self.orders
            .iter()
            .position(|o| o.order_tag == order_tag)
            .unwrap_or_else(|| panic!("no order with tag {order_tag}"))
    }

    pub fn settle(&mut self, order_tag: &str, settlement: Settlement) {
        let index = self.tagged(order_tag);
        let order = &self.orders[index];
        assert!(order.order_id.is_none(), "the order is already settled");
        if settlement == Settlement::NeverPlaced {
            self.orders.remove(index);
            return;
        }
        let units = order.quantity;
        self.alter(index, |order| {
            order.order_id = Some(broker_id(order_tag));
            order.state = OrderState::Open;
        });
        self.placed += 1;
        match settlement {
            Settlement::Filled => self.fill(index, units),
            Settlement::Rejected => self.alter(index, |order| order.state = OrderState::Rejected),
            Settlement::Resting | Settlement::NeverPlaced => {}
        }
    }

    pub fn reject(&mut self, order_tag: &str) {
        let index = self.tagged(order_tag);
        let state = self.orders[index].state;
        assert!(!state.is_final(), "the order is finished");
        self.alter(index, |order| order.state = OrderState::Rejected);
    }

    pub fn fill_later(&mut self, order_tag: &str, units: i64) {
        let index = self.tagged(order_tag);
        let order = &self.orders[index];
        assert!(
            order.order_id.is_some() && !order.state.is_final(),
            "the order is not working at the broker"
        );
        self.fill(index, units);
    }

    pub fn hide(&mut self, order_tag: &str, misses: u32) {
        self.tagged(order_tag);
        self.hidden.insert(order_tag.into(), misses);
    }

    /// True while a lookup still misses this order; each call is one lookup.
    pub fn is_missed(&mut self, index: usize) -> bool {
        match self.hidden.get_mut(&self.orders[index].order_tag) {
            Some(misses) if *misses > 0 => {
                *misses -= 1;
                true
            }
            _ => false,
        }
    }
}

/// The broker's ID of the order with this tag.
pub fn broker_id(order_tag: &str) -> String {
    format!("B{}", order_tag.trim_start_matches('0'))
}
