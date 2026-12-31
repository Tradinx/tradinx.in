//! Helpers shared by the tests of the copy step.
#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, NaiveDate, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    holds_other_side, on_copy_ended, on_copy_filled, on_lead_order, plan_exit, AccountId, Book,
    Conditions, Copy, CopyKind, CopyState, Follower, Held, InstrumentId, LeadOrder, OrderState,
    PositionKey, Product, Seen, Segment, Setup, SetupState, Side, Size, Step,
};

pub mod hand;

pub const OWN_APP: &str = "app-1";

pub fn now() -> DateTime<Utc> {
    "2027-01-15T05:00:00Z".parse().unwrap()
}

pub fn today() -> NaiveDate {
    now().date_naive()
}

pub fn account(name: &str) -> AccountId {
    AccountId(name.to_string())
}

pub fn key(instrument: &str) -> PositionKey {
    PositionKey {
        instrument: InstrumentId(instrument.to_string()),
        product: Product::Mis,
    }
}

/// An order on I1 with lots of 1 unit and an average of 100.
pub fn order(id: &str, side: Side, filled: i64) -> LeadOrder {
    LeadOrder {
        order_id: Some(id.to_string()),
        key: key("I1"),
        side,
        state: OrderState::PartiallyFilled,
        filled_units: filled,
        average_price: Some(dec!(100)),
        broker_updated_at: None,
        lot_size: 1,
        segment: Some(Segment::Futures),
        client_tag: None,
        partner_client_id: None,
    }
}

pub fn ended(order: LeadOrder) -> LeadOrder {
    LeadOrder {
        state: OrderState::Cancelled,
        ..order
    }
}

pub fn times(multiplier: Decimal) -> Size {
    Size::Multiplier(multiplier)
}

pub fn follower(name: &str, size: Size) -> Follower {
    Follower {
        max_lots: Some(1_000),
        daily_loss: Some(dec!(10000)),
        max_delay_secs: Some(10),
        max_gap_pct: Some(dec!(1)),
        ..Follower::new(account(name), size)
    }
}

pub fn setup(followers: &[Follower]) -> Setup {
    Setup {
        id: "S1".to_string(),
        user: "U1".to_string(),
        lead: account("L"),
        followers: followers.to_vec(),
        state: SetupState::On,
        combine_ms: None,
    }
}

/// One follower F that copies the lead one to one.
pub fn one_to_one() -> Setup {
    setup(&[follower("F", times(dec!(1)))])
}

pub fn conditions(setup: &Setup) -> Conditions {
    Conditions {
        now: now(),
        logged_in: setup.followers.iter().map(|f| f.account.clone()).collect(),
        day_pnl: BTreeMap::new(),
        day_unreadable: BTreeSet::new(),
        unclear: BTreeSet::new(),
    }
}

/// A book where the lead held `net` units of I1 before the start.
pub fn lead_holds(net: i64) -> Book {
    Book::begin("S1", &[], &[(key("I1"), net)])
}

/// A book with only these rows.
pub fn holding_rows(rows: &[Held]) -> Book {
    Book {
        held: rows.to_vec(),
        ..lead_holds(0)
    }
}

pub fn step(book: &Book, setup: &Setup, order: &LeadOrder) -> Step {
    let conditions = conditions(setup);
    on_lead_order(
        book,
        setup,
        order,
        dec!(0.05),
        OWN_APP,
        Seen::Live,
        &conditions,
    )
}

pub fn fill(book: &Book, copy: &Copy, units: i64) -> Book {
    on_copy_filled(book, copy, units, dec!(100), dec!(1), today())
}

/// Does what the service does with one copy, and fills it completely.
pub fn settle(book: &Book, copy: &Copy) -> Book {
    settle_part(book, copy, 10).0
}

/// Like `settle`, but only this many tenths fill, in whole lots. Returns the
/// units that were sent and the units that filled too.
pub fn settle_part(book: &Book, copy: &Copy, tenths: i64) -> (Book, i64, i64) {
    let (planned, sent) = match copy.kind {
        _ if copy.state != CopyState::Pending => return (book.clone(), 0, 0),
        CopyKind::Exit { .. } => plan_exit(book, copy),
        CopyKind::Entry { .. } if holds_other_side(book, &copy.follower, &copy.key, copy.side) => {
            (book.clone(), 0)
        }
        CopyKind::Entry { .. } => (book.clone(), copy.units),
    };
    let filled = sent / copy.lot_size * tenths / 10 * copy.lot_size;
    let book = on_copy_ended(&fill(&planned, copy, filled), &copy.id);
    (book, sent, filled)
}

pub fn settle_all(step: &Step) -> Book {
    let settled = |book: Book, copy: &Copy| settle(&book, copy);
    step.copies.iter().fold(step.book.clone(), settled)
}

/// Takes the updates one by one. All copies fill before the next update.
pub fn run(book: &Book, setup: &Setup, orders: &[LeadOrder]) -> Book {
    let next = |book: Book, order: &LeadOrder| settle_all(&step(&book, setup, order));
    orders.iter().fold(book.clone(), next)
}

pub fn held(book: &Book, name: &str, key: &PositionKey) -> i64 {
    let mut rows = book.held.iter();
    rows.find(|row| row.account.0 == name && row.key == *key)
        .map_or(0, |row| row.units)
}

/// What follower F holds of I1.
pub fn held_by_f(book: &Book) -> i64 {
    held(book, "F", &key("I1"))
}

pub fn net(book: &Book, key: &PositionKey) -> i64 {
    let mut rows = book.lead_net.iter();
    rows.find(|(saved, _)| saved == key).map_or(0, |row| row.1)
}
