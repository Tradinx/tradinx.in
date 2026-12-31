//! A book must fit in one document of the database, however long it is copied.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Days, NaiveDate, Utc};
use mongodb::bson::serialize_to_vec;
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    on_copy_ended, on_copy_filled, on_lead_order, plan_exit, prune, start_day, with_expired,
    with_expiry, AccountId, Book, Conditions, Copy, CopyKind, Follower, InstrumentId, LeadOrder,
    OrderState, PositionKey, Product, Seen, Segment, Setup, SetupState, Side, Size,
};

/// Far below the 15 MiB that the database layer takes.
const MOST_BYTES: usize = 4 * 1024 * 1024;
/// Finished orders are remembered for so many days.
const WEEK: usize = 7;
const ORDERS: usize = 100;

fn setup(followers: usize) -> Setup {
    let follower = |i| Follower {
        max_lots: Some(100_000),
        daily_loss: Some(dec!(10000)),
        max_delay_secs: Some(10),
        max_gap_pct: Some(dec!(1)),
        ..Follower::new(
            AccountId(format!("account-{i:020}")),
            Size::Multiplier(Decimal::ONE),
        )
    };
    Setup {
        id: "S1".into(),
        user: "U1".into(),
        lead: AccountId("L".into()),
        followers: (0..followers).map(follower).collect(),
        state: SetupState::On,
        combine_ms: None,
    }
}

fn settle(book: &Book, copy: &Copy, day: NaiveDate) -> Book {
    let (book, units) = match copy.kind {
        CopyKind::Exit { .. } => plan_exit(book, copy),
        CopyKind::Entry { .. } => (book.clone(), copy.units),
    };
    let (price, one) = (Decimal::ONE_HUNDRED, Decimal::ONE);
    let book = on_copy_filled(&book, copy, units, price, one, day);
    on_copy_ended(&book, &copy.id)
}

/// The lead buys and sells in turn, each pair in another contract. The last
/// order of a day buys what stays open for all the days to come.
fn order(day: NaiveDate, i: usize) -> LeadOrder {
    let is_last = i == ORDERS - 1;
    let contract = if is_last { 1_000 } else { i / 2 % 10 };
    let side = if is_last || i.is_multiple_of(2) {
        Side::Buy
    } else {
        Side::Sell
    };
    LeadOrder {
        order_id: Some(format!("{}-26011500{i:07}", day.format("%Y%m%d"))),
        key: PositionKey {
            instrument: InstrumentId(format!("NSE_FO_{contract:06}")),
            product: Product::Carryforward,
        },
        side,
        state: OrderState::Filled,
        filled_units: 75,
        average_price: Some(Decimal::ONE_HUNDRED),
        broker_updated_at: None,
        lot_size: 75,
        segment: Some(Segment::Futures),
        client_tag: None,
        partner_client_id: None,
    }
}

fn one_day(book: &Book, setup: &Setup, day: NaiveDate) -> Book {
    let now: DateTime<Utc> = day.and_hms_opt(5, 0, 0).unwrap().and_utc();
    let followers = setup.followers.iter();
    let conditions = Conditions {
        now,
        logged_in: followers.map(|follower| follower.account.clone()).collect(),
        day_pnl: BTreeMap::new(),
        day_unreadable: BTreeSet::new(),
        unclear: BTreeSet::new(),
    };
    let morning = start_day(book, &BTreeMap::new(), &Default::default(), day);
    (0..ORDERS).fold(prune(&morning, day), |book, i| {
        let order = order(day, i);
        let tick = Decimal::new(5, 2);
        let step = on_lead_order(&book, setup, &order, tick, "", Seen::Live, &conditions);
        let copies = step.copies.iter();
        copies.fold(step.book.clone(), |book, copy| settle(&book, copy, day))
    })
}

/// The bytes of the book at the end of each day.
fn sizes(days: u64, followers: usize) -> Vec<usize> {
    let (setup, start) = (
        setup(followers),
        NaiveDate::from_ymd_opt(2027, 1, 1).unwrap(),
    );
    let mut book = Book::begin("S1", &[], &[]);
    let days = (0..days).map(|day| {
        book = one_day(&book, &setup, start + Days::new(day));
        serialize_to_vec(&book).unwrap().len()
    });
    days.collect()
}

#[test]
fn after_a_week_a_book_grows_only_by_what_stays_open() {
    let sizes = sizes(12, 2);

    let growth: Vec<usize> = sizes.windows(2).map(|pair| pair[1] - pair[0]).collect();
    // One order, two shares and two plans, and never the other 99 orders.
    assert!(
        growth[WEEK..].iter().all(|bytes| *bytes < 1_500),
        "{growth:?}"
    );
    assert!(growth[0] > 10_000, "{growth:?}");
}

/// Those that are over stay for ever. 40 a week is a lead that trades options on
/// every day.
#[test]
fn a_year_of_weekly_contracts_adds_little() {
    let start = NaiveDate::from_ymd_opt(2027, 1, 1).unwrap();
    let mut book = Book::begin("S1", &[], &[]);
    let empty = serialize_to_vec(&book).unwrap().len();
    for contract in 0..52 * 40 {
        let last_day = start + Days::new(contract / 40 * 7);
        let instrument = InstrumentId(format!("NSE_FO_{contract:06}"));
        let known = with_expiry(&book, &instrument, last_day, last_day);
        let morning = last_day + Days::new(1);
        book = prune(&with_expired(&known, morning), morning);
    }
    let bytes = serialize_to_vec(&book).unwrap().len() - empty;
    println!("{} contracts take {bytes} bytes", book.expiries.len());
    assert_eq!(book.expiries.len(), 52 * 40);
    assert!(bytes < 250_000, "{bytes}");
}

#[test]
#[ignore = "takes a quarter of an hour, with --release"]
fn sixty_days_of_a_hundred_orders_stay_far_below_the_limit() {
    let sizes = sizes(60, 20);

    println!("bytes at the end of each day: {sizes:?}");
    assert!(sizes.iter().all(|bytes| *bytes < MOST_BYTES), "{sizes:?}");
}
