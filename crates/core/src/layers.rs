//! The lead's position as a stack: which lead order opened which units.

use serde::{Deserialize, Serialize};

use crate::types::PositionKey;

/// The order ID of the layer that holds the position from before the start.
/// Followers never have a share in it.
const BEFORE_START: &str = "";

/// Units of the lead's position that one of its orders opened.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layer {
    pub key: PositionKey,
    /// Empty for the position from before the start.
    pub order_id: String,
    /// Always above 0, for a short position too.
    pub units: i64,
}

/// What a close took from the layer of one lead order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Part {
    pub order_id: String,
    pub closes: i64,
    /// Units of the layer before the close.
    pub units_before: i64,
}

/// One bottom layer per position from before the start.
pub(crate) fn at_start(nets: &[(PositionKey, i64)]) -> Vec<Layer> {
    let open = nets.iter().filter(|(_, net)| *net != 0);
    open.map(|(key, net)| Layer {
        key: key.clone(),
        order_id: BEFORE_START.to_string(),
        units: net.abs(),
    })
    .collect()
}

/// Takes `units` of a key from the top down. The parts leave out the position
/// from before the start.
pub(crate) fn closed(layers: &[Layer], key: &PositionKey, units: i64) -> (Vec<Layer>, Vec<Part>) {
    let (mut left, mut kept, mut parts) = (units, Vec::new(), Vec::new());
    for layer in layers.iter().rev() {
        let closes = if layer.key == *key {
            left.min(layer.units)
        } else {
            0
        };
        left -= closes;
        if closes > 0 && layer.order_id != BEFORE_START {
            parts.push(Part {
                order_id: layer.order_id.clone(),
                closes,
                units_before: layer.units,
            });
        }
        if closes < layer.units {
            kept.push(Layer {
                units: layer.units - closes,
                ..layer.clone()
            });
        }
    }
    kept.reverse();
    (kept, parts)
}

/// Adds `units` of the lead that are not from an order to those from before the
/// start. They are the last that it closes.
pub(crate) fn with_own(layers: &[Layer], key: &PositionKey, units: i64) -> Vec<Layer> {
    if units == 0 {
        return layers.to_vec();
    }
    let is_own = |layer: &&Layer| layer.key == *key && layer.order_id == BEFORE_START;
    let earlier = layers.iter().find(is_own).map_or(0, |layer| layer.units);
    let own = Layer {
        key: key.clone(),
        order_id: BEFORE_START.to_string(),
        units: earlier + units,
    };
    let others = layers.iter().filter(|layer| !is_own(layer));
    [own].into_iter().chain(others.cloned()).collect()
}

/// Adds `units` to the layer of the order, or puts a new one on top.
pub(crate) fn opened(
    layers: &[Layer],
    key: &PositionKey,
    order_id: &str,
    units: i64,
) -> Vec<Layer> {
    if units == 0 {
        return layers.to_vec();
    }
    let is_own = |layer: &Layer| layer.key == *key && layer.order_id == order_id;
    if !layers.iter().any(is_own) {
        let top = Layer {
            key: key.clone(),
            order_id: order_id.to_string(),
            units,
        };
        return layers.iter().cloned().chain([top]).collect();
    }
    let grown = layers.iter().map(|layer| Layer {
        units: layer.units + if is_own(layer) { units } else { 0 },
        ..layer.clone()
    });
    grown.collect()
}
