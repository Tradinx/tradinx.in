//! A sold option whose bought one a follower did not get.

mod common;

use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    contracts_to_cover, cover_of, on_copy_ended, prune, Book, Contracts, CopyKind, Cover, Follower,
    FollowerState, InstrumentId, LeadOrder, OptionContract, Segment, Setup, Side, Step,
};
use Side::{Buy, Sell};

/// `CALL`, `LOW` and `HIGH` are calls of one expiry, `PUT` is a put of it, `LATER` is a
/// call of another expiry and `OTHER` one of another underlying.
fn contracts() -> Contracts {
    let option = |name: &str, underlying: &str, expiry: &str, is_call| {
        let contract = OptionContract {
            underlying: underlying.into(),
            expiry: expiry.parse().unwrap(),
            is_call,
        };
        (InstrumentId(name.into()), Some(contract))
    };
    Contracts::from([
        option("CALL", "X", "2027-01-28", true),
        option("LOW", "X", "2027-01-28", true),
        option("HIGH", "X", "2027-01-28", true),
        option("PUT", "X", "2027-01-28", false),
        option("LATER", "X", "2027-02-25", true),
        option("OTHER", "Y", "2027-01-28", true),
        (InstrumentId("FUTURE".into()), None),
    ])
}

fn option(id: &str, instrument: &str, side: Side, units: i64) -> LeadOrder {
    LeadOrder {
        key: key(instrument),
        segment: Some(Segment::Options),
        ..ended(order(id, side, units))
    }
}

/// What the lead's order gives, and what the last of its copies would be without.
fn given(book: &Book, setup: &Setup, order: &LeadOrder) -> (Step, Cover) {
    let step = step(book, setup, order);
    let entry = step.copies.last();
    let cover = entry.map(|copy| cover_of(&step.book, copy, &contracts(), today()));
    (step, cover.unwrap_or(Cover::Enough))
}

/// F was refused 10 `HIGH`.
fn refused() -> Book {
    let step = step(&lead_holds(0), &one_to_one(), &option("A", "HIGH", Buy, 10));
    settle_part(&step.book, &step.copies[0], 0).0
}

fn cover(book: &Book, order: &LeadOrder) -> Cover {
    given(book, &one_to_one(), order).1
}

#[test]
fn a_sold_option_is_not_copied_without_the_bought_one() {
    let sold = |name| cover(&refused(), &option("B", name, Sell, 10));

    assert_eq!(sold("CALL"), Cover::Missing);
    // The put belongs to the same series, and nothing covers it either.
    assert_eq!(sold("PUT"), Cover::Missing);
    let others = [sold("LATER"), sold("OTHER"), sold("FUTURE")];
    assert_eq!(others, [Cover::Enough; 3]);
    let bought = option("B", "CALL", Buy, 10);
    assert_eq!(cover(&refused(), &bought), Cover::Enough);
}

/// For whatever reason it was missed.
#[test]
fn skipped_and_partly_filled_ones_are_missed_too() {
    let (bought, sold) = (option("A", "HIGH", Buy, 10), option("B", "CALL", Sell, 10));
    let small = setup(&[follower("F", times(dec!(0.05)))]);
    let states = [
        FollowerState::Stopped,
        FollowerState::Paused { until: None },
    ];
    let halted = states.map(|state| {
        setup(&[Follower {
            state,
            ..follower("F", times(dec!(1)))
        }])
    });
    for before in halted.iter().chain([&small]) {
        let book = step(&lead_holds(0), before, &bought).book;
        assert_eq!(cover(&book, &sold), Cover::Missing, "{before:?}");
    }
    let step = step(&lead_holds(0), &one_to_one(), &bought);
    let part = settle_part(&step.book, &step.copies[0], 9).0;
    assert_eq!(cover(&part, &sold), Cover::Missing);
}

/// The lead is copied as it trades.
#[test]
fn nothing_changes_when_no_bought_option_was_missed() {
    let setup = one_to_one();
    let (naked, found) = given(&lead_holds(0), &setup, &option("A", "CALL", Sell, 10));
    assert_eq!(found, Cover::Enough);

    let bought = step(&lead_holds(0), &setup, &option("A", "HIGH", Buy, 10));
    let sold = option("B", "CALL", Sell, 20);
    assert_eq!(cover(&settle_all(&bought), &sold), Cover::Enough);
    // Nothing is missed when the lead only buys back, or buys something else.
    let short = settle_all(&naked);
    let future = LeadOrder {
        segment: Some(Segment::Futures),
        ..option("B", "FUTURE", Buy, 10)
    };
    for order in [option("B", "CALL", Buy, 10), future] {
        let step = step(&short, &setup, &order);
        let after = settle_part(&step.book, &step.copies[0], 0).0;
        assert!(after.missed_cover.is_empty());
    }
}

/// Of 20 units 10 have filled. They cover 10 units and no more.
#[test]
fn units_that_are_held_cover_as_many() {
    let setup = one_to_one();
    let bought = step(&lead_holds(0), &setup, &option("A", "HIGH", Buy, 20));
    let half = settle_part(&bought.book, &bought.copies[0], 5).0;

    let sold = |units| option("B", "CALL", Sell, units);
    assert_eq!(cover(&half, &sold(11)), Cover::Missing);
    // A call says nothing of a put.
    assert_eq!(cover(&half, &option("B", "PUT", Sell, 10)), Cover::Missing);
    let (first, found) = given(&half, &setup, &sold(10));
    assert_eq!(found, Cover::Enough);
    // Whether it waits or is held, it uses them up.
    let second = option("C", "CALL", Sell, 1);
    for book in [first.book.clone(), settle_all(&first)] {
        assert_eq!(cover(&book, &second), Cover::Missing);
    }
    // An exit takes them away, also before it was worked out.
    let exit = step(&half, &setup, &option("B", "HIGH", Sell, 5));
    assert!(matches!(exit.copies[0].kind, CopyKind::Exit { .. }));
    assert_eq!(cover(&exit.book, &second), Cover::Missing);
}

/// The 10 units cover what was sold before, and nobody knows that it needs them.
#[test]
fn a_sold_contract_that_nobody_knows_uses_cover_too() {
    let setup = one_to_one();
    let bought = step(&lead_holds(0), &setup, &option("A", "HIGH", Buy, 20));
    let half = settle_part(&bought.book, &bought.copies[0], 5).0;
    let first = step(&half, &setup, &option("B", "LOW", Sell, 10));
    let mut known = contracts();
    known.remove(&InstrumentId("LOW".into()));
    for book in [first.book.clone(), settle_all(&first)] {
        let second = step(&book, &setup, &option("C", "CALL", Sell, 1));
        let cover = cover_of(&second.book, &second.copies[0], &known, today());
        assert_eq!(cover, Cover::Missing);
    }
}

#[test]
fn it_counts_for_one_day() {
    let step = step(&refused(), &one_to_one(), &option("B", "CALL", Sell, 10));
    let on = |day| cover_of(&step.book, &step.copies[0], &contracts(), day);
    let tomorrow = today().succ_opt().unwrap();
    assert_eq!([on(today()), on(tomorrow)], [Cover::Missing, Cover::Enough]);
    assert_eq!(prune(&refused(), today()).missed_cover.len(), 1);
    assert!(prune(&refused(), tomorrow).missed_cover.is_empty());
}

/// The bought one was refused after the sold one was given.
#[test]
fn it_counts_as_soon_as_the_bought_one_has_ended() {
    let setup = one_to_one();
    let bought = step(&lead_holds(0), &setup, &option("A", "HIGH", Buy, 10));
    let (sold, found) = given(&bought.book, &setup, &option("B", "CALL", Sell, 10));
    assert_eq!(found, Cover::OnItsWay);

    let after = on_copy_ended(&sold.book, &bought.copies[0].id);

    let look = |contracts: &Contracts| cover_of(&after, &sold.copies[0], contracts, today());
    assert_eq!(look(&contracts()), Cover::Missing);
    let asked = contracts_to_cover(&after, &account("F"), today());
    let names: Vec<_> = asked.iter().map(|id| id.0.as_str()).collect();
    assert_eq!(names, ["HIGH", "CALL"]);
    for unknown in names {
        let mut known = contracts();
        known.remove(&InstrumentId(unknown.into()));
        assert_eq!(look(&known), Cover::Unknown, "{unknown}");
    }
}

#[test]
fn a_sold_option_waits_for_a_bought_one_that_is_on_its_way() {
    let bought = step(&lead_holds(0), &one_to_one(), &option("A", "HIGH", Buy, 10));
    let sold = |name| cover(&bought.book, &option("B", name, Sell, 10));

    assert_eq!([sold("CALL"), sold("PUT")], [Cover::OnItsWay; 2]);
    let others = [sold("LATER"), sold("OTHER"), sold("FUTURE")];
    assert_eq!(others, [Cover::Enough; 3]);
    // Nor does another follower wait, or one that buys.
    let setup = setup(&[follower("F", times(dec!(1))), follower("G", times(dec!(1)))]);
    let both = step(&lead_holds(0), &setup, &option("A", "HIGH", Buy, 10));
    let filled = settle_part(&both.book, &both.copies[1], 10).0;
    let next = step(&filled, &setup, &option("B", "CALL", Sell, 10));
    let looks = next.copies.iter();
    let looks = looks.map(|copy| cover_of(&next.book, copy, &contracts(), today()));
    assert_eq!(looks.collect::<Vec<_>>(), [Cover::OnItsWay, Cover::Enough]);
    let buys = option("B", "CALL", Buy, 10);
    assert_eq!(cover(&bought.book, &buys), Cover::Enough);
}

/// It makes no difference then whether the other one fills.
#[test]
fn nothing_waits_that_is_covered_already() {
    let setup = one_to_one();
    let held = settle_all(&step(&lead_holds(0), &setup, &option("A", "HIGH", Buy, 10)));
    let more = step(&held, &setup, &option("B", "LOW", Buy, 10)).book;
    let sold = |units| cover(&more, &option("C", "CALL", Sell, units));
    assert_eq!([sold(10), sold(11)], [Cover::Enough, Cover::OnItsWay]);
}

#[test]
fn one_that_nobody_knows_is_waited_for() {
    let setup = one_to_one();
    let bought = step(&lead_holds(0), &setup, &option("A", "HIGH", Buy, 10));
    let sold = step(&bought.book, &setup, &option("B", "CALL", Sell, 10));
    let asked = contracts_to_cover(&sold.book, &account("F"), today());
    let names: Vec<_> = asked.iter().map(|id| id.0.as_str()).collect();
    assert_eq!(names, ["HIGH", "CALL"]);
    for unknown in names {
        let mut known = contracts();
        known.remove(&InstrumentId(unknown.into()));
        let look = cover_of(&sold.book, &sold.copies[0], &known, today());
        assert_eq!(look, Cover::OnItsWay, "{unknown}");
    }
}

/// The setup was turned off and on.
#[test]
fn a_new_book_knows_what_was_missed_in_the_old_one() {
    let on_its_way = step(&lead_holds(0), &one_to_one(), &option("A", "HIGH", Buy, 10));
    let sold = option("B", "CALL", Sell, 10);
    for old in [refused(), on_its_way.book.clone()] {
        assert_eq!(cover(&lead_holds(0).after(&old), &sold), Cover::Missing);
    }
    let nothing = lead_holds(0).after(&settle_all(&on_its_way));
    assert_eq!(cover(&nothing, &sold), Cover::Enough);
}

/// All of it has filled, and only the order is not known to be over yet.
#[test]
fn nothing_waits_for_an_order_that_has_nothing_left_to_fill() {
    let bought = step(&lead_holds(0), &one_to_one(), &option("A", "PUT", Buy, 10));
    let filled = fill(&bought.book, &bought.copies[0], 10);
    assert_eq!(filled.waiting.len(), 1);
    let sold = option("B", "CALL", Sell, 10);
    assert_eq!(cover(&filled, &sold), Cover::Enough);
    assert_eq!(cover(&lead_holds(0).after(&filled), &sold), Cover::Enough);
}
