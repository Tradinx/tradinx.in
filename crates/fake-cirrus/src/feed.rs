//! What a test does with the live stream, and with orders at the broker that
//! only the stream shows.

use std::time::Instant;

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use tradinx_core::{OrderState, Product};

use crate::stream::{Out, Sent};
use crate::{BrokerClock, FakeCirrus, FakeInstrument};

impl FakeCirrus {
    /// The time of day for orders. Without it, it is the time of this computer.
    pub fn use_clock(&self, clock: impl Fn() -> DateTime<Utc> + Send + 'static) {
        self.world().clock = Some(Box::new(clock));
    }

    /// Every text that clients sent on a stream, with the login first.
    pub fn stream_messages(&self) -> Vec<Sent> {
        self.world().streams.sent.clone()
    }

    /// When each stream was opened, also those that were closed at once.
    pub fn streams_opened_at(&self) -> Vec<Instant> {
        self.world().streams.opened_at.clone()
    }

    /// How many sets of snapshots were given out. A stream that got one is told
    /// everything that comes after it.
    pub fn snapshot_sets(&self) -> usize {
        self.world().streams.sets
    }

    /// Changes are not told while this is true. What is new by then is told
    /// after it.
    pub fn hold_updates(&self, is_held: bool) {
        self.change(|world| world.streams.is_held = is_held);
    }

    pub fn ping_streams(&self) {
        self.world().streams.ping_all();
    }

    /// How many pings were answered.
    pub fn pongs(&self) -> usize {
        self.world().streams.pongs
    }

    pub fn close_streams(&self, code: u16) {
        self.world().streams.close_all(code);
    }

    /// A message with a number, from a JSON object with its `type`.
    pub fn send_message(&self, user: &str, text: &str) {
        let mut world = self.world();
        world.streams.tell(user, || Out::Message(text.into()));
    }

    /// A frame that is sent as it is.
    pub fn send_raw(&self, user: &str, text: &str) {
        self.world().streams.tell(user, || Out::Raw(text.into()));
    }

    /// Cirrus reads the positions of this account only once more each time that
    /// it is asked to. Until then it tells the ones of now.
    pub fn lag_positions(&self, account: &str) {
        self.world().lag_positions(account);
    }

    /// From now on every order has its times from this clock.
    pub fn set_broker_clock(&self, clock: BrokerClock) {
        self.world().broker_clock = clock;
    }

    /// A read of the positions of a lagging account ended at this time, and had
    /// begun before the last changes.
    pub fn stamp_positions(&self, account: &str, at: DateTime<Utc>) {
        self.world().stamp_positions(account, at);
    }

    /// While this is true, Cirrus does not read the order book of this account
    /// from the broker, also when it is asked to.
    pub fn stop_order_reads(&self, account: &str, is_stopped: bool) {
        let mut world = self.world();
        match is_stopped {
            true => world.unread_books.insert(account.into()),
            false => world.unread_books.remove(account),
        };
    }

    /// The order book of the broker leaves out the orders of `PlaceUnseen` and
    /// `RestUnseen` as well, so reading it anew does not bring them.
    pub fn leave_out_orders(&self) {
        self.world().is_book_short = true;
    }

    /// The same for one that was listed until now.
    pub fn leave_out_order(&self, order_tag: &str) {
        self.leave_out_orders();
        self.change(|world| {
            let index = world.tagged(order_tag);
            world.orders[index].is_unseen = true;
        });
    }

    /// From now on Cirrus lists this order without the app that placed it.
    pub fn forget_app(&self, order_tag: &str) {
        self.change(|world| {
            let index = world.tagged(order_tag);
            world.orders[index].app = None;
        });
    }

    /// Another app has placed all orders without an app.
    pub fn name_other_app(&self, app: &str) {
        self.change(|world| {
            let unnamed = world.orders.iter_mut().filter(|row| row.app.is_none());
            unnamed.for_each(|row| row.app = Some(app.to_string()));
        });
    }

    /// Cirrus lists the orders that were left out.
    pub fn show_orders(&self) {
        self.show_some(usize::MAX);
    }

    /// The same for the oldest of them.
    pub fn show_one_order(&self) {
        self.show_some(1);
    }

    fn show_some(&self, most: usize) {
        self.change(|world| {
            let unseen = world.orders.iter_mut().filter(|order| order.is_unseen);
            unseen.take(most).for_each(|order| order.is_unseen = false);
        });
    }

    /// The account owns so many shares since before today.
    pub fn set_holding(&self, account: &str, instrument: &str, units: i64) {
        self.change(|world| world.set_holding(account, instrument, units));
    }

    /// The next day: the shares that were bought are holdings now.
    pub fn deliver(&self) {
        self.change(|world| world.deliver());
    }

    /// The shares of an account that are holdings.
    pub fn holding(&self, account: &str, instrument: &str) -> i64 {
        self.world().holding(account, instrument)
    }

    /// The positions of an account as Cirrus tells them now.
    pub fn position_rows(&self, account: &str) -> String {
        serde_json::to_string(&self.world().position_rows(account)).expect("JSON")
    }

    /// The order book of an account as Cirrus tells it now.
    pub fn order_rows(&self, account: &str) -> String {
        serde_json::to_string(&self.world().order_rows(account)).expect("JSON")
    }

    /// The order as the API writes it now, to push it again later.
    pub fn order_row(&self, order_tag: &str) -> String {
        let world = self.world();
        let row = world.order_row(&world.orders[world.tagged(order_tag)]);
        serde_json::to_string(&row).expect("JSON")
    }

    /// Tells this state of an order, even if it is an old one.
    pub fn push_order(&self, account: &str, row: &str) {
        self.world().tell_order(account, row);
    }

    /// Tells the whole order book of an account as it is now.
    pub fn push_book(&self, account: &str) {
        self.world().tell_book(account);
    }

    /// The broker makes two orders out of an open one. Returns the tag of the
    /// second.
    pub fn split(&self, order_tag: &str, first_units: i64) -> String {
        self.change(|world| {
            let index = world.tagged(order_tag);
            world.split(index, first_units)
        })
    }

    /// All of a cancelled order had filled before the cancel, and the broker
    /// says so late.
    pub fn fill_after_cancel(&self, order_tag: &str) {
        self.change(|world| {
            let index = world.tagged(order_tag);
            assert_eq!(world.orders[index].state, OrderState::Cancelled);
            world.alter(index, |order| order.state = OrderState::Open);
            let units = world.orders[index].open_units();
            world.fill(index, units);
        });
    }

    /// The last price moves. Only streams that asked for `live_pnl` are told. The
    /// time stays away when the feed has never said it.
    pub fn move_price(&self, instrument: &str, price: Decimal) {
        self.change(|world| world.price_now(instrument).last_price = price);
    }

    /// The first price of a day brings the close of the day before with it. Until
    /// then the rows have the ones of the last price before. No row has only one of both.
    pub fn first_price(&self, instrument: &str, price: Decimal, prev_close: Decimal) {
        self.change(|world| {
            let found = world.price_now(instrument);
            found.last_price = price;
            found.prev_close = prev_close;
            found.check();
        });
    }

    /// The same for anything else that is known of an instrument.
    pub fn change_instrument(&self, instrument: &str, change: impl FnOnce(&mut FakeInstrument)) {
        self.change(|world| {
            let found = world.instruments.get_mut(instrument);
            let found = found.expect("a known instrument");
            change(found);
            found.check();
        });
    }

    /// Units come or go without an order, as after a transfer.
    pub fn change_position(&self, account: &str, instrument: &str, product: Product, units: i64) {
        self.change(|world| world.change_position(account, instrument, product, units));
    }

    /// The broker does not say at what price this order fills.
    pub fn hide_price(&self, order_tag: &str) {
        self.change(|world| {
            let index = world.tagged(order_tag);
            world.alter(index, |order| order.hides_price = true);
        });
    }
}
