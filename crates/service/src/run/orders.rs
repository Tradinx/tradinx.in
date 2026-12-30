//! Turns an order of the lead's broker into the form that the rules use.

use std::fmt;

use chrono::NaiveDate;
use rust_decimal::Decimal;
use tradinx_cirrus::{OrderData, OrderSide, ProductCode};
use tradinx_core::{LeadOrder, PositionKey, Product, Segment, Side};

use crate::india::{day, day_prefix};

/// Why an order cannot be used. A lead's order must not be passed over in
/// silence, because then its position is not known any more.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OddOrder {
    Side,
    Product,
    /// A contract without its lot size.
    LotSize,
}

impl fmt::Display for OddOrder {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            OddOrder::Side => "side",
            OddOrder::Product => "product",
            OddOrder::LotSize => "lot size",
        };
        write!(f, "The {name} of this order is not known.")
    }
}

impl std::error::Error for OddOrder {}

/// The ID of an order for all time. Brokers use their numbers again on another
/// day.
pub fn lead_order_id(day: NaiveDate, number: &str) -> String {
    format!("{}{number}", day_prefix(day))
}

pub fn lead_order(order: &OrderData) -> Result<LeadOrder, OddOrder> {
    let number = order.order_id.as_deref().filter(|id| !id.is_empty());
    let segment = segment(order.instrument_type.as_deref());
    Ok(LeadOrder {
        order_id: number.map(|number| lead_order_id(day(order.created_at), number)),
        key: PositionKey {
            instrument: order.instrument_token.clone(),
            product: product_of(order)?,
        },
        side: side(order.side)?,
        state: order.state,
        filled_units: order.filled_qty,
        average_price: order.average_price.filter(|price| *price > Decimal::ZERO),
        broker_updated_at: order.broker_updated_at,
        lot_size: lot_size(order.lot_size, segment)?,
        segment,
        client_tag: order.client_tag.clone(),
        partner_client_id: order.partner_client_id.clone(),
    })
}

pub fn side(side: OrderSide) -> Result<Side, OddOrder> {
    match side {
        OrderSide::Buy => Ok(Side::Buy),
        OrderSide::Sell => Ok(Side::Sell),
        OrderSide::Other => Err(OddOrder::Side),
    }
}

pub(super) fn product(product: ProductCode) -> Result<Product, OddOrder> {
    match product {
        ProductCode::Mis => Ok(Product::Mis),
        ProductCode::Carryforward => Ok(Product::Carryforward),
        ProductCode::Delivery => Ok(Product::Delivery),
        ProductCode::Mtf => Ok(Product::Mtf),
        ProductCode::Other => Err(OddOrder::Product),
    }
}

/// For a stock, carrying it forward is a delivery, and that is how its position is
/// listed.
pub(super) fn product_of(order: &OrderData) -> Result<Product, OddOrder> {
    let is_stock = segment(order.instrument_type.as_deref()) == Some(Segment::IntradayStocks);
    match product(order.product)? {
        Product::Carryforward if is_stock => Ok(Product::Delivery),
        product => Ok(product),
    }
}

/// None for a type we do not know, which is then never entered.
fn segment(instrument_type: Option<&str>) -> Option<Segment> {
    match instrument_type? {
        "EQ" | "EQUITY" => Some(Segment::IntradayStocks),
        name if name.starts_with("FUT") => Some(Segment::Futures),
        name if name.starts_with("OPT") => Some(Segment::Options),
        _ => None,
    }
}

fn lot_size(lot_size: Option<i64>, segment: Option<Segment>) -> Result<i64, OddOrder> {
    match lot_size {
        Some(units) if units > 0 => Ok(units),
        // Stocks trade in single shares.
        _ if segment == Some(Segment::IntradayStocks) => Ok(1),
        _ => Err(OddOrder::LotSize),
    }
}

#[cfg(test)]
pub mod samples {
    use rust_decimal_macros::dec;
    use tradinx_core::{AccountId, InstrumentId, OrderState};

    use super::*;

    pub fn order() -> OrderData {
        OrderData {
            order_tag: "T1".into(),
            order_id: Some("7001".into()),
            client_tag: Some("mine".into()),
            partner_client_id: Some("app".into()),
            split_from: None,
            account: AccountId("L1".into()),
            instrument_token: InstrumentId("I1".into()),
            instrument_type: Some("OPTIDX".into()),
            lot_size: Some(75),
            side: OrderSide::Sell,
            product: ProductCode::Carryforward,
            quantity: 150,
            price: dec!(100),
            state: OrderState::PartiallyFilled,
            filled_qty: 75,
            average_price: Some(dec!(99.95)),
            status_message: None,
            broker_updated_at: "2027-01-15T18:20:01Z".parse().ok(),
            created_at: "2027-01-15T18:20:00Z".parse().unwrap(),
        }
    }
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;
    use tradinx_core::{InstrumentId, OrderState};

    use super::samples::order;
    use super::*;

    #[test]
    fn an_order_keeps_all_that_the_rules_need() {
        let order = order();
        let lead = lead_order(&order).unwrap();
        let wanted = LeadOrder {
            order_id: Some("20270115-7001".into()),
            key: PositionKey {
                instrument: InstrumentId("I1".into()),
                product: Product::Carryforward,
            },
            side: Side::Sell,
            state: OrderState::PartiallyFilled,
            filled_units: 75,
            average_price: Some(dec!(99.95)),
            broker_updated_at: order.broker_updated_at,
            lot_size: 75,
            segment: Some(Segment::Options),
            client_tag: Some("mine".into()),
            partner_client_id: Some("app".into()),
        };
        assert_eq!(lead, wanted);
    }

    #[test]
    fn the_day_in_an_id_is_the_day_in_india() {
        let after_midnight = OrderData {
            created_at: "2027-01-15T18:30:00Z".parse().unwrap(),
            ..order()
        };
        let lead = lead_order(&after_midnight).unwrap();
        assert_eq!(lead.order_id.as_deref(), Some("20270116-7001"));
    }

    #[test]
    fn an_order_without_an_id_stays_without_one() {
        for missing in [None, Some(String::new())] {
            let order = OrderData {
                order_id: missing,
                ..order()
            };
            assert_eq!(lead_order(&order).unwrap().order_id, None);
        }
    }

    #[test]
    fn an_average_of_0_is_not_known() {
        for average_price in [None, Some(dec!(0)), Some(dec!(-1))] {
            let order = OrderData {
                average_price,
                ..order()
            };
            assert_eq!(lead_order(&order).unwrap().average_price, None);
        }
    }

    #[test]
    fn every_product_and_state_is_taken_over() {
        for (code, product) in [
            (ProductCode::Mis, Product::Mis),
            (ProductCode::Delivery, Product::Delivery),
            (ProductCode::Mtf, Product::Mtf),
        ] {
            let order = OrderData {
                product: code,
                state: OrderState::Cancelled,
                ..order()
            };
            let lead = lead_order(&order).unwrap();
            assert_eq!(
                (lead.key.product, lead.state),
                (product, OrderState::Cancelled)
            );
        }
    }

    #[test]
    fn the_segment_comes_from_the_instrument_type() {
        for (name, wanted) in [
            (Some("EQ"), Some(Segment::IntradayStocks)),
            (Some("EQUITY"), Some(Segment::IntradayStocks)),
            (Some("FUTCOM"), Some(Segment::Futures)),
            (Some("OPTSTK"), Some(Segment::Options)),
            (Some("INDEX"), None),
            (None, None),
        ] {
            assert_eq!(segment(name), wanted, "{name:?}");
        }
    }

    #[test]
    fn what_cannot_be_used_is_an_error() {
        let side = OrderData {
            side: OrderSide::Other,
            ..order()
        };
        let product = OrderData {
            product: ProductCode::Other,
            ..order()
        };
        let no_lot = OrderData {
            lot_size: None,
            ..order()
        };
        assert_eq!(lead_order(&side), Err(OddOrder::Side));
        assert_eq!(lead_order(&product), Err(OddOrder::Product));
        assert_eq!(lead_order(&no_lot), Err(OddOrder::LotSize));
        let stock = OrderData {
            instrument_type: Some("EQ".into()),
            ..no_lot
        };
        assert_eq!(lead_order(&stock).unwrap().lot_size, 1);
    }
}
