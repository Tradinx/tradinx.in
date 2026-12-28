//! Made-up histories, one for each pattern that lead orders really have. Times,
//! prices and units are invented. All trade one contract, with lots of 1 unit
//! where nothing else is said.
//!
//! The trades of the followers are written out: above 0 bought, below 0 sold.

use chrono::{DateTime, TimeDelta, Utc};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx_core::{lead_differs, LeadOrder, OrderState, Side, SkipReason};

use crate::checks::OWN_TAG;
use crate::common::{key, net, now, order, today, OWN_APP};
use crate::history::{order_id, Feed, History, Update};
use crate::player::{play, Fills, Outcome};
use crate::ways::{followers, play_way, ways, MOST_FOLLOWERS};
use OrderState::*;
use Side::{Buy, Sell};

/// Each history is also played with breaks and bad fills, so many times.
const SEEDS: u64 = 50;
const HOUR: i64 = 3_600;
const LOT: i64 = 75;
const INDIA_AHEAD: i64 = 5 * HOUR + HOUR / 2;

fn second(at: i64) -> DateTime<Utc> {
    now() + TimeDelta::seconds(at)
}

/// An order of the lead. Each has its own row, and the broker's time of a change
/// is the second in which it is heard.
struct Row {
    tag: u32,
    id: String,
    side: Side,
    created: i64,
}

fn row(number: u32, side: Side) -> Row {
    Row {
        tag: number,
        id: order_id(today(), number),
        side,
        created: 0,
    }
}

impl Row {
    /// Another row for the order of this one.
    fn again(&self, tag: u32) -> Row {
        Row {
            tag,
            id: self.id.clone(),
            ..*self
        }
    }

    fn heard(&self, at: i64, state: OrderState, filled: i64) -> Update {
        self.late(at, 0, state, filled)
    }

    /// The broker's time is `age` seconds before it is heard.
    fn late(&self, at: i64, age: i64, state: OrderState, filled: i64) -> Update {
        Update {
            at: second(at),
            tag: self.tag,
            created: second(self.created),
            order: LeadOrder {
                state,
                broker_updated_at: Some(second(at - age)),
                ..order(&self.id, self.side, filled)
            },
        }
    }
}

/// The same in lots of `LOT` units.
fn in_lots(updates: impl IntoIterator<Item = Update>) -> impl Iterator<Item = Update> {
    let updates = updates.into_iter();
    updates.map(|update| Update {
        order: LeadOrder {
            lot_size: LOT,
            ..update.order
        },
        ..update
    })
}

fn at_average(update: Update, average: Decimal) -> Update {
    Update {
        order: LeadOrder {
            average_price: Some(average),
            ..update.order
        },
        ..update
    }
}

/// Plays it in every way, and gives the outcome of the plain one.
fn played(history: &History) -> Outcome {
    for seed in 0..SEEDS {
        for way in ways(seed) {
            let told = history.told(way.0);
            if let Err(failure) = play_way(&told, way) {
                panic!("{way:?}: {failure:?}\n{told}");
            }
        }
    }
    let setup = followers(MOST_FOLLOWERS);
    play(&history.told(Feed::Live), &setup, Fills::AtOnce).unwrap()
}

fn outcome(updates: impl IntoIterator<Item = Update>) -> Outcome {
    played(&History {
        earlier: Vec::new(),
        updates: updates.into_iter().collect(),
    })
}

fn trades(outcome: &Outcome, name: &str) -> Vec<i64> {
    let trades = outcome.trades.iter();
    let own = trades.filter(|(follower, _, _)| follower.0 == name);
    own.map(|(_, _, units)| *units).collect()
}

/// The trades of the half, the same, the double and the one with three lots.
fn all_trades(outcome: &Outcome) -> [Vec<i64>; 4] {
    ["half", "same", "double", "fixed"].map(|name| trades(outcome, name))
}

/// Why the one with the same size got no entries.
fn skipped(outcome: &Outcome) -> Vec<SkipReason> {
    let own = outcome.given.iter();
    let own = own.filter(|copy| copy.follower.0 == "same");
    own.filter_map(|copy| copy.reason).collect()
}

const NONE: Vec<i64> = Vec::new();

#[test]
fn an_order_is_sent_and_filled_then_closed() {
    let (a, b) = (row(1, Buy), row(2, Sell));
    let end = outcome([
        a.heard(0, Submitted, 0),
        a.heard(1, Filled, 2),
        b.heard(60, Submitted, 0),
        b.heard(61, Filled, 2),
    ]);
    let expected = [vec![1, -1], vec![2, -2], vec![4, -4], vec![3, -3]];
    assert_eq!(all_trades(&end), expected);
}

#[test]
fn a_position_grows_and_is_closed_in_steps() {
    let end = outcome([
        row(1, Buy).heard(0, Filled, 2),
        row(2, Buy).heard(10, Filled, 2),
        row(3, Sell).heard(20, Filled, 1),
        row(4, Sell).heard(30, Filled, 3),
    ]);
    // Half of one lot is owed at the end of the third order, so one lot goes.
    // Three of six lots are for the second order, and half of that is closed.
    let expected = [
        vec![1, 1, -1, -1],
        vec![2, 2, -1, -3],
        vec![4, 4, -2, -6],
        vec![3, 3, -1, -5],
    ];
    assert_eq!(all_trades(&end), expected);
}

#[test]
fn one_order_turns_a_long_position_into_a_short_one() {
    let end = outcome([
        row(1, Buy).heard(0, Filled, 2),
        row(2, Sell).heard(10, Filled, 6),
        row(3, Buy).heard(20, Filled, 4),
    ]);
    let expected = [
        vec![1, -1, -2, 2],
        vec![2, -2, -4, 4],
        vec![4, -4, -8, 8],
        vec![3, -3, -3, 3],
    ];
    assert_eq!(all_trades(&end), expected);
}

#[test]
fn the_same_contract_is_opened_again_and_again() {
    let sides = [Buy, Sell, Sell, Buy, Buy, Sell];
    let orders = (1..).zip(sides);
    let end = outcome(orders.map(|(n, side)| row(n, side).heard(i64::from(n), Filled, 1)));
    assert_eq!(trades(&end, "same"), [1, -1, -1, 1, 1, -1]);
    assert_eq!(trades(&end, "half"), NONE, "half a lot is never sent");
}

#[test]
fn an_order_fills_in_many_parts_at_one_moment() {
    let (a, b) = (row(1, Buy), row(2, Sell));
    let parts = [1, 2, 4, 5].map(|filled| a.heard(0, PartiallyFilled, filled));
    let end = outcome(parts.into_iter().chain([
        a.heard(0, Filled, 6),
        b.heard(5, PartiallyFilled, 5),
        b.heard(5, Filled, 6),
    ]));
    let expected = [
        vec![1, 1, 1, -2, -1],
        vec![1, 1, 2, 1, 1, -5, -1],
        vec![2, 2, 4, 2, 2, -10, -2],
        vec![3, -2, -1],
    ];
    assert_eq!(all_trades(&end), expected);
}

#[test]
fn an_order_is_cancelled_after_a_part() {
    let a = row(1, Buy);
    let end = outcome([
        a.heard(0, Open, 0),
        a.heard(20, PartiallyFilled, 4),
        a.heard(900, Cancelled, 4),
    ]);
    assert_eq!(all_trades(&end), [vec![2], vec![4], vec![8], vec![3]]);
}

#[test]
fn a_fill_is_first_heard_when_it_is_too_old() {
    let end = outcome([
        row(1, Buy).late(0, 40, Filled, 2),
        row(2, Sell).late(300, 2, Filled, 2),
        // Ten seconds are still in time.
        row(3, Buy).late(400, 10, Filled, 2),
    ]);
    // Nothing was held, so the close did nothing.
    assert_eq!(all_trades(&end), [vec![1], vec![2], vec![4], vec![3]]);
    assert_eq!(skipped(&end), [SkipReason::TooLate]);
}

#[test]
fn a_whole_day_is_heard_at_once_with_the_newest_first() {
    let end = outcome([
        row(4, Buy).late(0, HOUR, Filled, 1),
        row(3, Sell).late(0, 2 * HOUR, Filled, 3),
        row(2, Buy).late(0, 3 * HOUR, Filled, 1),
        row(1, Buy).late(0, 4 * HOUR, Filled, 1),
    ]);
    assert_eq!(all_trades(&end), [NONE, NONE, NONE, NONE]);
    assert_eq!(end.book.lead_net, [(key("I1"), 0)]);
}

#[test]
fn a_close_is_heard_just_before_its_open() {
    let end = outcome([
        row(2, Sell).late(0, 1, Filled, 2),
        row(1, Buy).late(0, 6, Filled, 2),
    ]);
    // Nobody can know better, but nothing is left.
    let expected = [vec![-1, 1], vec![-2, 2], vec![-4, 4], vec![-3, 3]];
    assert_eq!(all_trades(&end), expected);
}

#[test]
fn a_purchase_and_a_sale_come_within_a_second() {
    let end = outcome([
        row(1, Buy).heard(0, Filled, 1),
        row(2, Sell).heard(0, Filled, 1),
    ]);
    assert_eq!(
        all_trades(&end),
        [NONE, vec![1, -1], vec![2, -2], vec![3, -3]]
    );
}

#[test]
fn one_order_has_two_rows() {
    let first = row(1, Buy);
    let second = first.again(2);
    let end = outcome([
        first.heard(0, Filled, 2),
        second.heard(1, Filled, 2),
        first.heard(2, Filled, 2),
        row(3, Sell).heard(60, Filled, 2),
    ]);
    assert_eq!(trades(&end, "same"), [2, -2]);
}

/// The first order of the new day closes it. So the book could forget it, and
/// would count it again.
#[test]
fn an_order_of_yesterday_is_heard_all_night() {
    let yesterday = today().pred_opt().unwrap();
    let old = |tag| Row {
        id: order_id(yesterday, 1),
        created: -9 * HOUR,
        ..row(tag, Sell)
    };
    let nights = (1..35).flat_map(|n| {
        let at = 300 * i64::from(n);
        let new = row(100 + n, if n % 2 == 1 { Buy } else { Sell });
        [
            old(n).late(at, 9 * HOUR, Filled, 5),
            new.heard(at + 60, Filled, 1),
        ]
    });
    let first = [
        old(0).late(0, 9 * HOUR, Filled, 5),
        row(100, Buy).heard(60, Filled, 5),
    ];
    let end = outcome(first.into_iter().chain(nights));
    // Nobody has copied the five.
    assert_eq!(trades(&end, "same"), [1, -1].repeat(17));
    assert_eq!(net(&end.book, &key("I1")), 0);
}

#[test]
fn a_fill_is_taken_back_and_comes_again() {
    let a = row(1, Buy);
    let mut updates = vec![a.heard(0, Submitted, 0)];
    for round in 0..5 {
        updates.push(a.heard(1 + round, Filled, 2));
        updates.push(a.heard(1 + round, Rejected, 0));
    }
    updates.push(a.heard(9, Filled, 2));
    updates.push(row(2, Sell).heard(60, Filled, 2));
    assert_eq!(trades(&outcome(updates), "same"), [2, -2]);
}

#[test]
fn a_refused_order_fills_after_all() {
    let (a, b) = (row(1, Buy), row(2, Sell));
    let end = outcome([
        a.heard(0, Rejected, 0),
        a.heard(1, Open, 0),
        a.heard(2, PartiallyFilled, 1),
        a.heard(3, Filled, 2),
        b.heard(9, Rejected, 0),
        b.heard(10, Filled, 2),
    ]);
    assert_eq!(trades(&end, "same"), [1, 1, -2]);
}

/// The follower keeps what it bought. Only the lead's position shows it.
#[test]
fn a_fill_is_taken_back_for_good() {
    let a = row(1, Buy);
    let end = outcome([a.heard(0, Filled, 2), a.heard(60, Cancelled, 0)]);
    assert_eq!(trades(&end, "same"), [2]);
    let differs = lead_differs(&end.book, &[]);
    assert_eq!(differs.len(), 1);
    assert_eq!((differs[0].expected, differs[0].held), (2, 0));
}

#[test]
fn nobody_knows_for_a_while_what_became_of_an_order() {
    let (a, b) = (row(1, Buy), row(2, Buy));
    let end = outcome([
        a.heard(0, Submitted, 0),
        a.heard(30, Unknown, 0),
        a.heard(180, Rejected, 0),
        b.heard(200, Submitted, 0),
        b.heard(230, Unknown, 0),
        b.heard(240, Filled, 2),
    ]);
    assert_eq!(trades(&end, "same"), [2]);
}

#[test]
fn more_fills_after_the_end() {
    let end = outcome([
        row(1, Buy).heard(0, Filled, 2),
        row(1, Buy).heard(1, Filled, 3),
        row(1, Buy).heard(2, Filled, 5),
        row(2, Sell).heard(60, Filled, 5),
    ]);
    assert_eq!(trades(&end, "same"), [2, 1, 2, -5]);
    assert_eq!(trades(&end, "fixed"), [3, -3]);
}

#[test]
fn a_broker_sends_the_time_of_india_as_if_it_were_utc() {
    let end = outcome([
        // Hours ahead, so nobody knows how old it is.
        row(1, Buy).late(0, -INDIA_AHEAD, Filled, 2),
        row(2, Buy).late(10, 1, Filled, 1),
        row(3, Buy).late(20, INDIA_AHEAD, Filled, 1),
        // An exit never asks for the time.
        row(4, Sell).late(30, -INDIA_AHEAD, Filled, 4),
    ]);
    assert_eq!(trades(&end, "same"), [1, -1]);
    assert_eq!(skipped(&end), [SkipReason::TooLate; 2]);
}

#[test]
fn refused_orders_between_good_ones() {
    let end = outcome([
        row(1, Buy).heard(0, Rejected, 0),
        row(2, Buy).heard(1, Filled, 2),
        row(3, Sell).heard(2, Rejected, 0),
        row(4, Sell).heard(3, Cancelled, 0),
        row(5, Sell).heard(4, Filled, 2),
        row(6, Buy).heard(5, Rejected, 0),
    ]);
    assert_eq!(
        all_trades(&end),
        [vec![1, -1], vec![2, -2], vec![4, -4], vec![3, -3]]
    );
}

#[test]
fn a_stop_order_waits_again_and_every_state_is_repeated() {
    let stop = row(2, Sell);
    let states = [Submitted, Open, TriggerPending, Open, TriggerPending, Open];
    let states = states.into_iter().flat_map(|state| [state, state]);
    let waiting = (1..)
        .zip(states)
        .map(|(at, state)| stop.heard(at, state, 0));
    let filled = [stop.heard(50, Filled, 2), stop.heard(51, Filled, 2)];
    let first = [row(1, Buy).heard(0, Filled, 2)];
    let end = outcome(first.into_iter().chain(waiting).chain(filled));
    assert_eq!(trades(&end, "same"), [2, -2]);
}

/// Two of its units are from before the start and are never copied.
#[test]
fn an_order_of_yesterday_goes_on_filling() {
    let a = row(1, Buy);
    let end = played(&History {
        earlier: vec![a.heard(0, PartiallyFilled, 2).order],
        updates: vec![
            a.heard(5, PartiallyFilled, 4),
            a.heard(6, Filled, 5),
            row(2, Sell).heard(60, Filled, 3),
            row(3, Sell).heard(70, Filled, 2),
        ],
    });
    assert_eq!(trades(&end, "same"), [2, 1, -3]);
}

/// One lot goes at the end of a closing order only when it has closed units that
/// the follower has a share in.
#[test]
fn an_order_closes_only_what_the_follower_never_had() {
    let end = outcome([
        row(1, Sell).heard(0, Filled, 50),
        row(2, Buy).heard(10, Filled, 11),
        row(3, Sell).late(100, 40, Filled, 41),
        row(4, Buy).heard(200, Filled, 20),
    ]);
    // Half a lot is still owed for the second order, and stays owed.
    assert_eq!(trades(&end, "half"), [-25, 5]);
    assert_eq!(skipped(&end), [SkipReason::TooLate]);
}

#[test]
fn a_position_in_real_lots_is_closed_in_steps() {
    let end = outcome(in_lots([
        row(1, Buy).heard(0, Filled, 4 * LOT),
        row(2, Sell).heard(10, Filled, LOT),
        row(3, Sell).heard(20, Filled, 5 * LOT),
        row(4, Buy).heard(30, Filled, 2 * LOT),
    ]));
    let expected = [
        vec![2, -1, -1, -1, 1],
        vec![4, -1, -3, -2, 2],
        vec![8, -2, -6, -4, 4],
        // A quarter of three lots is under one, and the order is over.
        vec![3, -1, -2, -3, 3],
    ];
    assert_eq!(all_trades(&end), expected.map(in_units));
}

fn in_units(lots: Vec<i64>) -> Vec<i64> {
    lots.into_iter().map(|lots| lots * LOT).collect()
}

/// As long as it is open, only whole lots of what is owed go.
#[test]
fn an_order_has_closed_a_part_and_waits() {
    let (a, b) = (row(1, Buy), row(2, Sell));
    let end = outcome(in_lots([
        a.heard(0, Filled, 8 * LOT),
        b.heard(10, PartiallyFilled, LOT),
        b.heard(20, PartiallyFilled, 3 * LOT),
    ]));
    // Half a lot is owed first, and then one and a half.
    let expected = [vec![4, -1], vec![8, -1, -2], vec![16, -2, -4], vec![3, -1]];
    assert_eq!(all_trades(&end), expected.map(in_units));
}

#[test]
fn an_order_fills_in_parts_of_a_lot() {
    let (a, b) = (row(1, Buy), row(2, Sell));
    let end = outcome(in_lots([
        a.heard(0, PartiallyFilled, 50),
        a.heard(1, PartiallyFilled, 100),
        a.heard(2, Filled, 2 * LOT),
        b.heard(60, Filled, 2 * LOT),
    ]));
    let expected = [vec![1, -1], vec![1, 1, -2], vec![2, 2, -4], vec![3, -3]];
    assert_eq!(all_trades(&end), expected.map(in_units));
}

#[test]
fn the_limit_is_one_percent_from_what_the_new_units_cost() {
    let (a, b) = (row(1, Buy), row(2, Sell));
    let end = outcome([
        at_average(a.heard(0, PartiallyFilled, 1), dec!(100)),
        // Two for 220, so the second has cost 120.
        at_average(a.heard(1, Filled, 2), dec!(110)),
        at_average(b.heard(60, Filled, 4), dec!(200)),
    ]);
    let own = end.given.iter().filter(|copy| copy.follower.0 == "same");
    let limits: Vec<_> = own.filter_map(|copy| copy.limit).collect();
    assert_eq!(limits, [dec!(101), dec!(121.2), dec!(198)]);
}

/// The lead can be a follower too, of somebody else.
#[test]
fn orders_of_the_copier_itself_are_not_copied() {
    let own = |update: Update, tag: Option<&str>, app: Option<&str>| Update {
        order: LeadOrder {
            client_tag: tag.map(str::to_string),
            partner_client_id: app.map(str::to_string),
            ..update.order
        },
        ..update
    };
    let end = outcome([
        own(row(1, Buy).heard(0, Filled, 3), Some(OWN_TAG), None),
        own(row(2, Buy).heard(1, Filled, 3), None, Some(OWN_APP)),
        row(3, Buy).heard(2, Filled, 2),
        own(row(4, Sell).heard(3, Filled, 1), Some(OWN_TAG), None),
    ]);
    assert_eq!(trades(&end, "same"), [2]);
    assert_eq!(net(&end.book, &key("I1")), 2);
}
