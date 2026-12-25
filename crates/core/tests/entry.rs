use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{
    check_entry, day_pnl, entry_lots, limit_price, AccountId, Conditions, Fill, Follower,
    FollowerState, Held, InstrumentId, PositionKey, Product, Segment, Setup, SetupState, Side,
    Size, SkipReason,
};
use Side::{Buy, Sell};

fn at(time: &str) -> DateTime<Utc> {
    time.parse().unwrap()
}

fn now() -> DateTime<Utc> {
    at("2027-01-15T05:00:00Z")
}

fn date(month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(2027, month, day).unwrap()
}

fn account() -> AccountId {
    AccountId("F".to_string())
}

fn instrument(id: &str) -> InstrumentId {
    InstrumentId(id.to_string())
}

fn key(product: Product) -> PositionKey {
    PositionKey {
        instrument: instrument("I1"),
        product,
    }
}

/// A follower, its setup and a fill that pass every check.
#[derive(Clone)]
struct Case {
    setup: Setup,
    follower: Follower,
    fill: Fill,
    segment: Option<Segment>,
    lots: u32,
    open_lots: u32,
    conditions: Conditions,
}

impl Case {
    fn passing() -> Case {
        let follower = Follower::with_starting_limits(account(), Size::FixedLots(1));
        Case {
            setup: Setup {
                id: "S1".to_string(),
                user: "U1".to_string(),
                lead: AccountId("L".to_string()),
                followers: vec![follower.clone()],
                state: SetupState::On,
            },
            follower,
            fill: Fill {
                id: "L:A1:75".to_string(),
                order_id: "A1".to_string(),
                key: key(Product::Mis),
                side: Buy,
                units: 75,
                price: Some(dec!(100)),
                at: Some(now()),
                closes: 0,
                opens: 75,
                net_before: 0,
                net_after: 75,
            },
            segment: Some(Segment::Options),
            lots: 1,
            open_lots: 0,
            conditions: Conditions {
                now: now(),
                logged_in: BTreeSet::from([account()]),
                day_pnl: BTreeMap::new(),
            },
        }
    }

    fn check(&self) -> Result<(), SkipReason> {
        check_entry(
            &self.setup,
            &self.follower,
            &self.fill,
            self.segment,
            self.lots,
            self.open_lots,
            &self.conditions,
        )
    }

    fn with_pnl(mut self, pnl: Decimal) -> Case {
        self.conditions.day_pnl = BTreeMap::from([(account(), pnl)]);
        self
    }

    fn filled_at(mut self, time: Option<DateTime<Utc>>) -> Case {
        self.fill.at = time;
        self
    }

    fn seconds_old(self, millis: i64) -> Case {
        self.filled_at(Some(now() - TimeDelta::milliseconds(millis)))
    }
}

#[test]
fn multiplier_adds_up_partial_fills() {
    // 0.5x, lead fills 1 lot three times
    let m = Size::Multiplier(dec!(0.5));
    assert_eq!(
        [
            entry_lots(&m, dec!(1), 0),
            entry_lots(&m, dec!(2), 0),
            entry_lots(&m, dec!(3), 1)
        ],
        [0, 1, 0]
    );
}

#[test]
fn multiplier_never_goes_below_zero() {
    let m = Size::Multiplier(dec!(2));
    assert_eq!(entry_lots(&m, dec!(1), 5), 0);
    assert_eq!(entry_lots(&m, dec!(0), 0), 0);
    assert_eq!(entry_lots(&m, dec!(-3), 0), 0);
}

#[test]
fn huge_sizes_are_capped() {
    let m = Size::Multiplier(dec!(1000000));
    assert_eq!(entry_lots(&m, dec!(1000000), 0), u32::MAX);
    assert_eq!(entry_lots(&m, Decimal::MAX, 0), u32::MAX);
    assert_eq!(entry_lots(&m, Decimal::MAX, u32::MAX), 0);
    assert_eq!(entry_lots(&m, Decimal::MIN, 0), 0);
}

#[test]
fn fixed_lots_go_once_per_lead_order() {
    let f = Size::FixedLots(2);
    assert_eq!(
        [entry_lots(&f, dec!(1), 0), entry_lots(&f, dec!(2), 2)],
        [2, 0]
    );
    assert_eq!(entry_lots(&f, dec!(0), 0), 0);
}

#[test]
fn limit_never_passes_the_gap() {
    assert_eq!(
        limit_price(Buy, dec!(102.33), dec!(1), dec!(0.05)),
        dec!(103.35)
    );
    assert_eq!(
        limit_price(Sell, dec!(102.33), dec!(1), dec!(0.05)),
        dec!(101.35)
    );
}

#[test]
fn a_limit_already_on_a_tick_stays() {
    assert_eq!(limit_price(Buy, dec!(100), dec!(1), dec!(0.05)), dec!(101));
    assert_eq!(limit_price(Sell, dec!(100), dec!(1), dec!(0.05)), dec!(99));
}

#[test]
fn without_a_tick_the_limit_is_not_rounded() {
    for tick in [dec!(0), dec!(-0.05)] {
        assert_eq!(
            limit_price(Buy, dec!(102.33), dec!(1), tick),
            dec!(103.3533)
        );
        assert_eq!(
            limit_price(Sell, dec!(102.33), dec!(1), tick),
            dec!(101.3067)
        );
    }
}

#[test]
fn a_sell_limit_is_at_least_one_tick() {
    assert_eq!(limit_price(Sell, dec!(0), dec!(1), dec!(0.05)), dec!(0.05));
    assert_eq!(
        limit_price(Sell, dec!(1), dec!(200), dec!(0.05)),
        dec!(0.05)
    );
}

#[test]
fn a_follower_that_passes_every_check_may_enter() {
    assert_eq!(Case::passing().check(), Ok(()));
}

/// A reason and the change that removes it.
type Fix = (SkipReason, fn(&mut Case));

#[test]
fn checks_run_in_the_design_order() {
    let mut case = Case::passing().seconds_old(60_000).with_pnl(dec!(-20000));
    case.setup.state = SetupState::Paused;
    case.follower.state = FollowerState::Paused { until: None };
    case.conditions.logged_in.clear();
    case.segment = None;
    case.follower.products.clear();
    case.lots = 100;

    let fixes: [Fix; 8] = [
        (SkipReason::SetupPaused, |c| c.setup.state = SetupState::On),
        (SkipReason::FollowerPaused, |c| {
            c.follower.state = FollowerState::On
        }),
        (SkipReason::LoginNeeded, |c| {
            c.conditions.logged_in.insert(account());
        }),
        (SkipReason::SegmentOff, |c| {
            c.segment = Some(Segment::Futures)
        }),
        (SkipReason::ProductOff, |c| {
            c.follower.products.insert(Product::Mis);
        }),
        (SkipReason::TooLate, |c| c.fill.at = Some(now())),
        (SkipReason::MaxLots, |c| c.lots = 1),
        (SkipReason::DailyLoss, |c| c.conditions.day_pnl.clear()),
    ];
    for (reason, fix) in fixes {
        assert_eq!(case.check(), Err(reason));
        fix(&mut case);
    }
    assert_eq!(case.check(), Ok(()));
}

#[test]
fn a_setup_that_is_off_copies_nothing() {
    let mut case = Case::passing();
    case.setup.state = SetupState::Off;
    assert_eq!(case.check(), Err(SkipReason::SetupPaused));
}

#[test]
fn a_stopped_follower_is_skipped() {
    let mut case = Case::passing();
    case.follower.state = FollowerState::Stopped;
    assert_eq!(case.check(), Err(SkipReason::FollowerStopped));
}

#[test]
fn a_pause_ends_at_midnight_in_india() {
    let mut case = Case::passing();
    case.follower.state = FollowerState::Paused {
        until: Some(date(1, 16)),
    };
    for (time, expected) in [
        ("2027-01-15T18:29:59Z", Err(SkipReason::FollowerPaused)),
        ("2027-01-15T18:30:00Z", Ok(())),
        ("2027-01-20T05:00:00Z", Ok(())),
    ] {
        case.conditions.now = at(time);
        case.fill.at = Some(at(time));
        assert_eq!(case.check(), expected, "{time}");
    }
}

#[test]
fn a_segment_that_is_not_allowed_is_off() {
    let mut case = Case::passing();
    case.follower.segments.remove(&Segment::Options);
    assert_eq!(case.check(), Err(SkipReason::SegmentOff));
}

#[test]
fn delivery_is_not_supported() {
    for product in [Product::Delivery, Product::Mtf] {
        let mut case = Case::passing();
        case.follower.products.insert(product);
        case.fill.key = key(product);
        assert_eq!(case.check(), Err(SkipReason::ProductNotSupported));
    }
}

#[test]
fn unknown_fill_time_is_too_late() {
    let case = Case::passing().filled_at(None);
    assert_eq!(case.check(), Err(SkipReason::TooLate));
}

#[test]
fn exactly_10_seconds_is_allowed() {
    assert_eq!(Case::passing().seconds_old(10_000).check(), Ok(()));
    assert_eq!(
        Case::passing().seconds_old(10_001).check(),
        Err(SkipReason::TooLate)
    );
}

#[test]
fn a_fill_time_after_now_is_not_late() {
    assert_eq!(Case::passing().seconds_old(-60_000).check(), Ok(()));
}

#[test]
fn max_lots_counts_open_and_new() {
    let mut case = Case::passing();
    case.open_lots = 19;
    assert_eq!(case.check(), Ok(()));
    case.lots = 2;
    assert_eq!(case.check(), Err(SkipReason::MaxLots));
    case.follower.max_lots = u32::MAX;
    case.open_lots = u32::MAX;
    assert_eq!(case.check(), Err(SkipReason::MaxLots));
}

#[test]
fn loss_equal_to_the_stop_counts_as_hit() {
    let hit = Case::passing().with_pnl(dec!(-10000));
    assert_eq!(hit.check(), Err(SkipReason::DailyLoss));
    let under = Case::passing().with_pnl(dec!(-9999.99));
    assert_eq!(under.check(), Ok(()));
}

#[test]
fn a_missing_price_is_not_a_reason_to_refuse() {
    let mut case = Case::passing();
    case.fill.price = None;
    case.lots = 0;
    assert_eq!(case.check(), Ok(()));
}

fn held(instrument_id: &str, units: i64, average: Decimal, booked: Decimal) -> Held {
    Held {
        account: account(),
        key: PositionKey {
            instrument: instrument(instrument_id),
            product: Product::Mis,
        },
        units,
        lot_size: 75,
        average_price: average,
        realised_today: booked,
        day: date(1, 15),
    }
}

fn prices(rows: &[(&str, Decimal, Decimal)]) -> BTreeMap<InstrumentId, (Decimal, Decimal)> {
    rows.iter()
        .map(|(id, last, multiplier)| (instrument(id), (*last, *multiplier)))
        .collect()
}

#[test]
fn day_pnl_adds_booked_and_open() {
    let rows = [held("I1", 75, dec!(100), dec!(-50))];
    let last = prices(&[("I1", dec!(98), dec!(1))]);
    assert_eq!(day_pnl(&rows, &last, date(1, 15)), dec!(-200));
    // Booked money from an earlier day no longer counts.
    assert_eq!(day_pnl(&rows, &last, date(1, 16)), dec!(-150));
}

#[test]
fn day_pnl_adds_up_rows_with_shorts_and_multipliers() {
    let rows = [
        held("I1", -75, dec!(100), dec!(20)),
        held("I2", 2, dec!(50), dec!(0)),
    ];
    let last = prices(&[("I1", dec!(98), dec!(1)), ("I2", dec!(49), dec!(10))]);
    assert_eq!(day_pnl(&rows, &last, date(1, 15)), dec!(150));
}

#[test]
fn a_row_without_a_price_adds_only_what_is_booked() {
    let rows = [held("I9", 75, dec!(100), dec!(-50))];
    assert_eq!(day_pnl(&rows, &prices(&[]), date(1, 15)), dec!(-50));
}
