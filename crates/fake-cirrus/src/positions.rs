//! Positions as the API writes them. It counts money in doubles, so what should
//! be 0 is often a tiny remainder, and so it is here.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::Serialize;
use tradinx_core::{Product, Side};

use crate::model::{FakeInstrument, FakeOrder};
use crate::rows::product_name;
use crate::world::{Positions, World};

/// What one account holds of an instrument.
#[derive(Clone, Debug, Default)]
pub struct Position {
    /// Positive long, negative short.
    pub net: i64,
    /// Units with the sign of their side, and the price of each fill.
    fills: Vec<(i64, f64)>,
}

#[derive(Serialize)]
pub struct PositionRow<'a> {
    account: &'a str,
    instrument_token: &'a str,
    tradingsymbol: &'a str,
    product: &'static str,
    net_qty: i64,
    buy_qty: i64,
    sell_qty: i64,
    buy_value: f64,
    sell_value: f64,
    average_price: f64,
    buy_average_price: f64,
    sell_average_price: f64,
    day_pnl: f64,
    ltp: f64,
    prev_close: f64,
    ltp_at: Option<DateTime<Utc>>,
    pnl_marked: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    multiplier: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    expiry: Option<&'a str>,
}

#[derive(Serialize)]
pub struct HoldingRow<'a> {
    account: &'a str,
    instrument_token: &'a str,
    tradingsymbol: &'a str,
    product: &'static str,
    quantity: i64,
    ltp: f64,
    prev_close: f64,
    ltp_at: Option<DateTime<Utc>>,
}

fn double(value: Decimal) -> f64 {
    value.to_string().parse().expect("a number")
}

/// A price that has passed through 32 bits on its way: 103.35 becomes
/// 103.3499984741211.
fn from_a_tick(price: Decimal) -> f64 {
    f64::from(double(price) as f32)
}

/// The units and the value of all fills of one side.
fn side(position: &Position, side: Side) -> (i64, f64) {
    let fills = position.fills.iter();
    let own = fills.filter(|(units, _)| units.signum() == side.sign());
    own.fold((0, 0.0), |(all, value), (units, price)| {
        (all + units.abs(), value + units.abs() as f64 * price)
    })
}

fn average((units, value): (i64, f64)) -> f64 {
    match units {
        0 => 0.0,
        units => value / units as f64,
    }
}

fn profit(position: &Position, instrument: &FakeInstrument) -> f64 {
    let (now, factor) = (
        double(instrument.last_price),
        instrument.multiplier.map_or(1.0, double),
    );
    let fills = position.fills.iter();
    fills
        .map(|(units, price)| *units as f64 * (now - price) * factor)
        .sum()
}

impl Position {
    /// `units` have a sign.
    fn with(&self, units: i64, price: Decimal) -> Position {
        let fill = (units, double(price));
        Position {
            net: self.net + units,
            fills: self.fills.iter().copied().chain([fill]).collect(),
        }
    }
}

impl World {
    pub fn position(&self, account: &str, instrument: &str, product: Product) -> i64 {
        let key = (account.to_string(), instrument.to_string(), product);
        self.positions.get(&key).map_or(0, |position| position.net)
    }

    /// Shares that an account owns since before today.
    pub fn holding(&self, account: &str, instrument: &str) -> i64 {
        let key = (account.to_string(), instrument.to_string());
        self.holdings.get(&key).copied().unwrap_or(0)
    }

    pub fn set_holding(&mut self, account: &str, instrument: &str, units: i64) {
        let key = (account.to_string(), instrument.to_string());
        self.holdings.insert(key, units);
    }

    /// All that the account can sell.
    pub fn owned_shares(&self, account: &str, instrument: &str) -> i64 {
        let bought = self.position(account, instrument, Product::Delivery);
        self.holding(account, instrument) + bought.max(0)
    }

    /// The next day: shares are holdings from now on, and no position is left of them.
    pub fn deliver(&mut self) {
        let is_shares = |product: Product| product == Product::Delivery;
        let all = std::mem::take(&mut self.positions).into_iter();
        let (shares, rest): (Vec<_>, Vec<_>) = all.partition(|(key, _)| is_shares(key.2));
        self.positions = rest.into_iter().collect();
        for ((account, instrument, _), position) in shares {
            let units = self.holding(&account, &instrument) + position.net.max(0);
            self.set_holding(&account, &instrument, units);
        }
    }

    pub fn holding_rows<'a>(&'a self, account: &str) -> Vec<HoldingRow<'a>> {
        let all = self.holdings.iter();
        let own = all.filter(|((owner, _), units)| owner == account && **units > 0);
        let rows = own.filter_map(|((account, id), units)| {
            let instrument = self.instruments.get(id)?;
            Some(HoldingRow {
                account,
                instrument_token: id,
                tradingsymbol: id,
                product: product_name(Product::Delivery),
                quantity: *units,
                ltp: from_a_tick(instrument.last_price),
                prev_close: from_a_tick(instrument.prev_close),
                ltp_at: instrument.ltp_at,
            })
        });
        rows.collect()
    }

    /// The position after `units` of this order have filled. What is sold of the
    /// holdings leaves them at once, and the position of the day is below 0.
    pub fn move_position(&mut self, order: &FakeOrder, units: i64) {
        if order.product == Product::Delivery && order.side == Side::Sell {
            let (account, id) = (&order.account, &order.instrument);
            let bought = self.position(account, id, Product::Delivery).max(0);
            let left = self.holding(account, id) - (units - bought).max(0);
            self.set_holding(&account.clone(), &id.clone(), left);
        }
        let key = (
            order.account.clone(),
            order.instrument.clone(),
            order.product,
        );
        self.add_units(key, order.side.sign() * units, order.price);
    }

    /// The same without an order, at the last price.
    pub fn change_position(
        &mut self,
        account: &str,
        instrument: &str,
        product: Product,
        units: i64,
    ) {
        let price = self.instruments[instrument].last_price;
        self.add_units((account.into(), instrument.into(), product), units, price);
    }

    fn add_units(&mut self, key: (String, String, Product), units: i64, price: Decimal) {
        let before = self.positions.remove(&key).unwrap_or_default();
        self.positions.insert(key, before.with(units, price));
    }

    /// The positions as Cirrus knows them, which can be older than the fills.
    fn known_positions(&self, account: &str) -> &Positions {
        let read = self.read_positions.get(account);
        read.map_or(&self.positions, |(_, positions)| positions)
    }

    /// When Cirrus last read them from the broker.
    pub fn positions_read_at(&self, account: &str) -> DateTime<Utc> {
        let read = self.read_positions.get(account);
        read.map_or_else(|| self.time_of_day(), |(at, _)| *at)
    }

    /// The positions stay as they were read, and say that it was at this time.
    /// Panics when the account does not lag.
    pub fn stamp_positions(&mut self, account: &str, at: DateTime<Utc>) {
        let read = self.read_positions.get_mut(account);
        read.expect("an account that lags").0 = at;
    }

    /// From now on Cirrus reads the positions of this account only when it is
    /// asked to.
    pub fn lag_positions(&mut self, account: &str) {
        let now = (self.time_of_day(), self.positions.clone());
        self.read_positions.insert(account.into(), now);
    }

    /// Reads an account from the broker, and tells the positions even when
    /// nothing has changed.
    pub fn read_again(&mut self, account: &str) {
        self.read_orders_again(account);
        if self.read_positions.contains_key(account) {
            self.lag_positions(account);
        }
        self.tell_positions(account);
    }

    pub fn position_rows<'a>(&'a self, account: &str) -> Vec<PositionRow<'a>> {
        let all = self.known_positions(account).iter();
        let own = all.filter(|((owner, ..), _)| owner == account);
        let rows = own.filter_map(|((account, id, product), position)| {
            let instrument = self.instruments.get(id)?;
            let (bought, sold) = (side(position, Side::Buy), side(position, Side::Sell));
            Some(PositionRow {
                account,
                instrument_token: id,
                tradingsymbol: id,
                product: product_name(*product),
                net_qty: position.net,
                buy_qty: bought.0,
                sell_qty: sold.0,
                buy_value: bought.1,
                sell_value: sold.1,
                average_price: match position.net {
                    0 => 0.0,
                    net if net > 0 => average(bought),
                    _ => average(sold),
                },
                buy_average_price: average(bought),
                sell_average_price: average(sold),
                day_pnl: profit(position, instrument),
                ltp: from_a_tick(instrument.last_price),
                prev_close: from_a_tick(instrument.prev_close),
                ltp_at: instrument.ltp_at,
                pnl_marked: true,
                multiplier: instrument.multiplier.map(double),
                expiry: instrument.expiry.as_deref(),
            })
        });
        rows.collect()
    }

    /// What an account holds, without what only moves with the price.
    pub fn holds(&self, account: &str) -> String {
        let all = self.known_positions(account).iter();
        let own = all.filter(|((owner, ..), _)| owner == account);
        format!("{:?}", own.collect::<Vec<_>>())
    }
}
