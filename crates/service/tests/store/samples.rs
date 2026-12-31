//! Books, steps and copies for the tests.

use chrono::{DateTime, TimeDelta, Utc};
use rust_decimal_macros::dec;
use tradinx::store::{Lease, Saved, StoreError};
use tradinx_core::{
    AccountId, Book, Carried, Copy, CopyKind, CopyState, ExitTry, Exiting, Expiry, Fill, Follower,
    FollowerState, Held, InDoubt, InstrumentId, Layer, LeadProgress, MissedCover, Part, Planned,
    PositionKey, Product, Refused, SeenClose, Setup, SetupState, Share, Side, Size, SkipReason,
    Step, StillHeld, Waiting,
};

use crate::mongo::TestDb;

pub const USER: &str = "U1";
pub const ORDER: &str = "20270115-1";

pub fn now() -> DateTime<Utc> {
    "2027-01-15T05:00:00.123456789Z".parse().unwrap()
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

pub fn setup(id: &str, lead: &str, followers: &[&str]) -> Setup {
    let follower = |name: &&str| Follower {
        max_lots: Some(20),
        daily_loss: Some(dec!(10000)),
        max_delay_secs: Some(10),
        max_gap_pct: Some(dec!(1)),
        ..Follower::new(account(name), Size::Multiplier(dec!(1.50)))
    };
    Setup {
        id: id.to_string(),
        user: USER.to_string(),
        lead: account(lead),
        followers: followers.iter().map(follower).collect(),
        state: SetupState::Off,
        combine_ms: None,
    }
}

/// A setup where nothing is at its starting value.
pub fn full_setup() -> Setup {
    let first = setup("S1", "L", &["F", "G", "H"]);
    let mut followers = first.followers.clone();
    followers[0].state = FollowerState::Paused {
        until: Some(now().date_naive()),
    };
    followers[1].state = FollowerState::Stopped;
    followers[1].size = Size::FixedLots(3);
    followers[2].max_gap_pct = Some(dec!(0.123456789));
    Setup {
        state: SetupState::Paused,
        followers,
        ..first
    }
}

pub fn empty_book(setup_id: &str) -> Book {
    Book::begin(setup_id, &[], &[(key("I1"), 5)])
}

fn full_held() -> Held {
    Held {
        account: account("F"),
        key: key("I1"),
        units: -75,
        lot_size: 25,
        average_price: dec!(123.4567890123456789),
        multiplier: dec!(0.01),
        day_base_price: dec!(120.10),
        realised_today: dec!(-0.05),
        day: now().date_naive(),
        carried: Some(Carried {
            units: dec!(-100),
            left: dec!(33.333333333333333333333333333),
            base: dec!(119.95),
            is_close: true,
            is_unknown: false,
        }),
        shares: vec![
            (
                "20270115-1".to_string(),
                dec!(0.3333333333333333333333333333),
            ),
            ("20270115-2".to_string(), dec!(12.50)),
        ],
        missed: vec![("20270115-3".to_string(), dec!(12.50))],
        lot_due: 25,
        fills: 7,
    }
}

fn full_exiting() -> Exiting {
    Exiting {
        copy_id: "C2".to_string(),
        account: account("F"),
        key: key("I1"),
        side: Side::Sell,
        is_flat: true,
        to_take: Some(Share {
            parts: Vec::new(),
            is_flat: true,
        }),
        units: 25,
        lot: 25,
        is_by_hand: true,
    }
}

fn full_still_held() -> StillHeld {
    StillHeld {
        copy_id: "C1".to_string(),
        account: account("G"),
        lead_order_id: "20270115-1".to_string(),
        key: key("I1"),
        part: dec!(0.6666666666666666666666666667),
        to_come: vec![(
            "C2".to_string(),
            Part {
                order_id: "20270115-1".to_string(),
                closes: 25,
                units_before: 75,
            },
        )],
    }
}

/// A book that uses every field.
pub fn full_book(setup_id: &str) -> Book {
    let progress = LeadProgress {
        filled_units: 75,
        value: dec!(9259.259175925925),
        priced_units: 50,
        net_at_start: -3,
        opened_units: 72,
        closed_units: 3,
        is_done: true,
        counts_as: Some("20270115-1-all".to_string()),
    };
    let layer = |order_id: &str, units| Layer {
        key: key("I1"),
        order_id: order_id.to_string(),
        units,
    };
    Book {
        setup_id: setup_id.to_string(),
        version: 0,
        lead_net: vec![(key("I1"), -75), (key("I2"), i64::MAX)],
        lead_layers: vec![layer("", 3), layer("20270115-1", 72)],
        lead_orders: vec![("20270115-1".to_string(), progress)],
        held: vec![full_held()],
        by_hand: vec![Held {
            units: -50,
            ..full_held()
        }],
        planned: vec![Planned {
            account: account("F"),
            order_id: "20270115-1".to_string(),
            entry_lots: u32::MAX,
            exit_units: 25,
            has_closed: true,
        }],
        waiting: vec![Waiting {
            copy_id: "C1".to_string(),
            lead_order_id: "20270115-1".to_string(),
            account: account("G"),
            key: key("I1"),
            side: Side::Buy,
            units: 50,
            lot_size: 25,
            cover_day: Some(now().date_naive()),
        }],
        exiting: vec![full_exiting()],
        in_doubt: vec![InDoubt {
            copy_id: "C3".to_string(),
            account: account("F"),
            key: key("I1"),
            side: Side::Buy,
            units: 25,
            not_due: 0,
            lot: 25,
            is_by_hand: true,
        }],
        still_held: vec![full_still_held()],
        expiries: vec![Expiry {
            instrument: InstrumentId("I1".to_string()),
            last_day: now().date_naive(),
            is_over: true,
        }],
        closes: vec![SeenClose {
            instrument: InstrumentId("I1".to_string()),
            day: now().date_naive(),
            close: dec!(101.05),
            before: Some(dec!(99.95)),
        }],
        traded: vec![(InstrumentId("I1".to_string()), now().date_naive())],
        missed_cover: vec![MissedCover {
            account: account("G"),
            instrument: InstrumentId("I1".to_string()),
            day: now().date_naive(),
        }],
    }
}

pub fn copy(id: &str) -> Copy {
    Copy {
        id: id.to_string(),
        setup_id: "S1".to_string(),
        fill_id: "L:20270115-1:10".to_string(),
        lead_order_id: "20270115-1".to_string(),
        follower: account("F"),
        key: key("I1"),
        kind: CopyKind::Entry {
            limit: Some(dec!(100.05)),
        },
        side: Side::Buy,
        units: 10,
        lot_size: 1,
        state: CopyState::Pending,
        reason: None,
        message: None,
        client_tag: None,
        order_ids: Vec::new(),
        refused: Vec::new(),
        tries: Vec::new(),
        is_written_off: false,
        still_open: Vec::new(),
        found_gone: 0,
        closed_late: 0,
        never_placed: 0,
        closed_too_many: 0,
        maybe_too_many: 0,
        known_too_many: 0,
        is_left_behind: false,
        asked_while: None,
        filled_units: 0,
        average_price: None,
        attempt: 0,
        created_at: now(),
        sent_at: None,
    }
}

/// An exit that uses every field.
pub fn full_copy(id: &str) -> Copy {
    let part = Part {
        order_id: "20270115-1".to_string(),
        closes: 5,
        units_before: 12,
    };
    Copy {
        kind: CopyKind::Exit {
            share: Share {
                parts: vec![part],
                is_flat: true,
            },
        },
        side: Side::Sell,
        state: CopyState::PartlyCopied,
        reason: Some(SkipReason::PriceMoved),
        message: Some("refused: $5 \u{20b9} \"margin\"".to_string()),
        client_tag: Some("tag-1".to_string()),
        order_ids: vec!["O1".to_string(), "O2".to_string()],
        tries: vec![ExitTry {
            units: 7,
            placed_units: 7,
            sent_at: now(),
            is_answered: true,
            order_tags: vec!["T2".to_string()],
            order_ids: vec!["O3".to_string()],
            refusal: Some("rate_limited".to_string()),
            fills: 3,
            has_protection_left: true,
        }],
        is_written_off: true,
        refused: vec![Refused {
            order_tag: Some("T1".to_string()),
            units: 7,
        }],
        filled_units: 3,
        average_price: Some(dec!(99.95000)),
        attempt: 2,
        sent_at: Some(now() + TimeDelta::nanoseconds(1)),
        ..copy(id)
    }
}

pub fn fill(id: &str) -> Fill {
    Fill {
        id: id.to_string(),
        order_id: "20270115-1".to_string(),
        key: key("I1"),
        side: Side::Buy,
        units: 10,
        price: Some(dec!(100.00)),
        at: Some(now()),
        closes: 0,
        opens: 10,
        parts: Vec::new(),
        net_before: 5,
        net_after: 15,
    }
}

/// The same book, but `ORDER` has filled this much.
pub fn with_order(book: &Book, filled_units: i64) -> Book {
    let progress = LeadProgress {
        filled_units,
        value: dec!(1000),
        priced_units: filled_units,
        net_at_start: 5,
        opened_units: filled_units,
        closed_units: 0,
        is_done: false,
        counts_as: Some("20270115-1-all".to_string()),
    };
    Book {
        lead_orders: vec![(ORDER.to_string(), progress)],
        ..book.clone()
    }
}

/// A step on `book` with one fill and two copies. The lead's net becomes `net`.
pub fn step(book: &Book, fill_id: &str, net: i64) -> Step {
    Step {
        book: Book {
            lead_net: vec![(key("I1"), net)],
            ..with_order(book, 10)
        },
        fill: Some(fill(fill_id)),
        copies: vec![
            copy(&format!("{fill_id}:F:exit")),
            copy(&format!("{fill_id}:F:entry")),
        ],
        late_price: None,
    }
}

/// The setup of `turned_on`.
pub fn running() -> Setup {
    Setup {
        state: SetupState::On,
        ..setup("S1", "L", &["F"])
    }
}

/// A database where setup S1 of U1 was turned on.
pub async fn turned_on(name: &str) -> (TestDb, Lease, Book) {
    let db = TestDb::new(name).await;
    let lease = db.lease().await;
    let first = empty_book("S1");
    db.add_setup(&running()).await;
    let book = begin_again(&db, &lease, None, &first).await.unwrap();
    (db, lease, book)
}

/// Turns S1 of U1 on, in place of the book with `old_version`.
pub async fn begin_again(
    db: &TestDb,
    lease: &Lease,
    old_version: Option<u64>,
    book: &Book,
) -> Result<Book, StoreError> {
    let setup = running();
    let store = &db.store;
    let begun = store.create_book(lease, USER, &setup, old_version, book);
    begun.await.map(|begun| begun.book)
}

pub async fn saved_book(db: &TestDb) -> Book {
    db.store.book(USER, "S1").await.unwrap().unwrap()
}

/// True when only the book from `turned_on` is there.
pub async fn is_untouched(db: &TestDb, book: &Book) -> bool {
    let saved = db.store.book(USER, "S1").await.unwrap();
    saved.as_ref() == Some(book) && db.count("fills").await + db.count("copies").await == 0
}

/// True when the book, the fill and both copies of `step` are there once.
pub async fn is_saved_once(db: &TestDb, before: &Book, step: &Step) -> bool {
    let saved = db.store.book(USER, "S1").await.unwrap().unwrap();
    let wanted = Book {
        version: before.version + 1,
        ..step.book.clone()
    };
    saved == wanted && db.count("fills").await == 1 && db.count("copies").await == 2
}

pub async fn save(db: &TestDb, lease: &Lease, step: &Step) -> Saved {
    let version = step.book.version;
    let saved = db
        .store
        .save_step(lease, USER, &running(), version, step)
        .await;
    saved.unwrap()
}
