//! A sold option whose bought one a follower did not get.

mod common;

use std::collections::BTreeMap;

use chrono::NaiveDate;
use common::*;
use rust_decimal_macros::dec;
use tradinx_core::{
    contracts_of_sold, contracts_to_cover, cover_of, on_copy_ended, prune, uncovered, Book,
    Contracts, Copy, CopyKind, Cover, Follower, FollowerState, InAccount, InstrumentId, LeadOrder,
    OptionContract, Segment, Setup, Side, Size, Step, Uncovered, WhyBare,
};
use Side::{Buy, Sell};

/// The size of `one_to_one`.
const ONE: Size = Size::Multiplier(dec!(1));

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
    let cover = entry.map(|copy| looked(&step.book, copy, setup, today()));
    (step, cover.unwrap_or(Cover::Enough))
}

/// `cover_of` for the follower of this copy, with all contracts known.
fn looked(book: &Book, copy: &Copy, setup: &Setup, day: NaiveDate) -> Cover {
    let mut followers = setup.followers.iter();
    let follower = followers.find(|row| row.account == copy.follower).unwrap();
    cover_of(book, copy, &follower.size, &contracts(), day)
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
        let cover = cover_of(&second.book, &second.copies[0], &ONE, &known, today());
        assert_eq!(cover, Cover::Missing);
    }
}

/// The lead has it still, and the follower does not.
#[test]
fn it_counts_as_long_as_the_lead_holds_it() {
    let tomorrow = today().succ_opt().unwrap();
    assert_eq!(prune(&refused(), today()).missed_cover.len(), 1);
    let next_day = prune(&refused(), tomorrow);
    assert!(next_day.missed_cover.is_empty());
    let sold = option("C", "CALL", Sell, 10);
    let on = |book: &Book, day| {
        let step = step(book, &one_to_one(), &sold);
        looked(&step.book, &step.copies[0], &one_to_one(), day)
    };
    assert_eq!(on(&next_day, tomorrow), Cover::Missing);

    let closed = step(&refused(), &one_to_one(), &option("B", "HIGH", Sell, 10)).book;

    assert_eq!(on(&closed, today()), Cover::Missing);
    assert_eq!(on(&closed, tomorrow), Cover::Enough);
}

/// Nobody copied it then.
#[test]
fn what_the_lead_had_bought_before_the_start_is_missing_too() {
    let had = |name: &str, units| Book::begin("S1", &[], &[(key(name), units)]);
    let sold = option("A", "CALL", Sell, 10);
    assert_eq!(cover(&had("HIGH", 10), &sold), Cover::Missing);
    let others = [("LATER", 10), ("OTHER", 10), ("FUTURE", 10), ("HIGH", -10)];
    for (name, units) in others {
        assert_eq!(cover(&had(name, units), &sold), Cover::Enough, "{name}");
    }
    let step = step(&had("HIGH", 10), &one_to_one(), &sold);
    let asked = contracts_to_cover(&step.book, &step.copies[0], &ONE, today());
    assert!(asked.contains(&InstrumentId("HIGH".into())));
}

/// The follower has as much of it as its own size gives.
#[test]
fn a_small_follower_is_covered_as_well_as_it_can_be() {
    for (size, bought, sold, expected) in [
        (times(dec!(0.5)), 3, 2, Cover::Enough),
        // One lot of the lead is none here, and nothing else is to come.
        (times(dec!(0.5)), 3, 4, Cover::Enough),
        (Size::FixedLots(2), 5, 5, Cover::Enough),
    ] {
        let setup = setup(&[follower("F", size)]);
        let held = settle_all(&step(
            &lead_holds(0),
            &setup,
            &option("A", "HIGH", Buy, bought),
        ));
        let (_, found) = given(&held, &setup, &option("B", "CALL", Sell, sold));
        assert_eq!(found, expected, "{setup:?}");
        // The lead has closed a part, and the follower its own.
        let less = settle_all(&step(&held, &setup, &option("B", "HIGH", Sell, 1)));
        let (_, found) = given(&less, &setup, &option("C", "CALL", Sell, 2));
        assert_eq!(found, Cover::Enough, "{setup:?} after an exit");
    }
}

/// The bought one was refused after the sold one was given.
#[test]
fn it_counts_as_soon_as_the_bought_one_has_ended() {
    let setup = one_to_one();
    let bought = step(&lead_holds(0), &setup, &option("A", "HIGH", Buy, 10));
    let (sold, found) = given(&bought.book, &setup, &option("B", "CALL", Sell, 10));
    assert_eq!(found, Cover::OnItsWay);

    let after = on_copy_ended(&sold.book, &bought.copies[0].id);

    let look = |contracts: &Contracts| cover_of(&after, &sold.copies[0], &ONE, contracts, today());
    assert_eq!(look(&contracts()), Cover::Missing);
    let asked = contracts_to_cover(&after, &sold.copies[0], &ONE, today());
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
    let looks = looks.map(|copy| looked(&next.book, copy, &setup, today()));
    assert_eq!(looks.collect::<Vec<_>>(), [Cover::OnItsWay, Cover::Enough]);
    let buys = option("B", "CALL", Buy, 10);
    assert_eq!(cover(&bought.book, &buys), Cover::Enough);
}

/// One of yesterday that nobody has ended yet says nothing about today.
#[test]
fn nothing_waits_for_a_bought_one_of_another_day() {
    let bought = step(&lead_holds(0), &one_to_one(), &option("A", "HIGH", Buy, 10));
    let sold = step(&bought.book, &one_to_one(), &option("B", "CALL", Sell, 10));
    let on = |day| looked(&sold.book, &sold.copies[0], &one_to_one(), day);
    let tomorrow = today().succ_opt().unwrap();
    assert_eq!(
        [on(today()), on(tomorrow)],
        [Cover::OnItsWay, Cover::Enough]
    );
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
    let asked = contracts_to_cover(&sold.book, &sold.copies[0], &ONE, today());
    let names: Vec<_> = asked.iter().map(|id| id.0.as_str()).collect();
    assert_eq!(names, ["HIGH", "CALL"]);
    for unknown in names {
        let mut known = contracts();
        known.remove(&InstrumentId(unknown.into()));
        let look = cover_of(&sold.book, &sold.copies[0], &ONE, &known, today());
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

/// What F has sold without cover, when the account holds these units of its own.
fn bare(book: &Book, own: &[(&str, i64)]) -> Vec<Uncovered> {
    bare_on(today(), book, &ONE, own)
}

fn bare_on(day: NaiveDate, book: &Book, size: &Size, own: &[(&str, i64)]) -> Vec<Uncovered> {
    let of = |name: &str| {
        let rows = book.held.iter().filter(|row| row.key == key(name));
        rows.map(|row| row.units).sum::<i64>()
    };
    let in_account = |(name, units): &(&str, i64)| {
        let copied = of(name);
        let net = copied + units;
        (key(name), InAccount { net, copied })
    };
    let held = own.iter().map(in_account).collect();
    uncovered(book, (&account("F"), Some(size)), &contracts(), &held, day)
}

/// The lead has sold a call, and F did not get the bought one that came after it.
#[test]
fn sold_units_are_uncovered_until_they_are_bought_back_or_covered() {
    let sold = step(
        &lead_holds(0),
        &one_to_one(),
        &option("A", "CALL", Sell, 10),
    );
    let sold = settle_all(&sold);
    assert_eq!(bare(&sold, &[])[0].why, WhyBare::AsTheLead);
    let bought = step(&sold, &one_to_one(), &option("B", "HIGH", Buy, 10));
    let why = bare(&bought.book, &[])[0].why;
    assert_eq!(why, WhyBare::AsTheLead, "it is on its way");
    let book = settle_part(&bought.book, &bought.copies[0], 0).0;

    let found = bare(&book, &[]);

    assert_eq!(found.len(), 1);
    assert_eq!(found[0].why, WhyBare::Missed);
    assert_eq!(found[0].sold, [(key("CALL"), 10)]);
    // Of the user's own, the same kind of the same series covers.
    let left = |own: &[(&str, i64)]| {
        let found = bare(&book, own);
        found
            .iter()
            .flat_map(|one| &one.sold)
            .map(|(_, units)| *units)
            .sum::<i64>()
    };
    assert_eq!(left(&[("HIGH", 4)]), 6);
    assert_eq!(left(&[("HIGH", 10)]), 0);
    assert_eq!(left(&[("LATER", 10)]), 10);
    // The user has bought back a part of the sold ones.
    assert_eq!(left(&[("CALL", 7)]), 3);
}

/// Each order of the lead is rounded on its own, so F can get less cover than it needs. All
/// orders of the lead are covered.
#[test]
fn the_size_alone_can_leave_sold_units_without_cover() {
    let half = || times(dec!(0.5));
    for (size, bought, sold, expected) in [
        (half(), vec![3, 3], vec![6], Some(1)),
        (half(), vec![1, 1], vec![2], Some(1)),
        (Size::FixedLots(1), vec![2], vec![1, 1], Some(1)),
        // It is covered as well as the lead.
        (half(), vec![4], vec![2, 2], None),
        (ONE, vec![3, 3], vec![6], None),
        // The lead has sold one more than it has bought.
        (half(), vec![3, 3], vec![7], Some(0)),
    ] {
        let setup = setup(&[follower("F", size.clone())]);
        let trade = |book: Book, (count, name, side, units): (usize, &str, Side, i64)| {
            let id = format!("{name}{count}");
            settle_all(&step(&book, &setup, &option(&id, name, side, units)))
        };
        let bought_ones = bought.iter().enumerate();
        let bought_ones = bought_ones.map(|(count, units)| (count, "HIGH", Buy, *units));
        let covered = bought_ones.fold(lead_holds(0), trade);
        let sold_ones = sold.iter().enumerate();
        let sold_ones = sold_ones.map(|(count, units)| (count, "CALL", Sell, *units));
        let book = sold_ones.fold(covered, trade);

        // On the first day an order that gave nothing counts as missed.
        let next_day = today().succ_opt().unwrap();
        let found = bare_on(next_day, &prune(&book, next_day), &size, &[]);

        let units = found
            .iter()
            .flat_map(|one| &one.sold)
            .map(|(_, units)| units);
        let units: i64 = units.sum();
        let by_size = found.iter().filter(|one| one.why == WhyBare::Size).count();
        let what = format!("{size:?} {bought:?} {sold:?}");
        match expected {
            None => assert_eq!(units, 0, "{what}"),
            Some(0) => assert_eq!(by_size, 0, "{what}"),
            Some(expected) => assert_eq!((units, by_size), (expected, 1), "{what}"),
        }
    }
}

/// The cover is on its way to F, and then it goes together with the sold ones.
#[test]
fn units_on_their_way_say_nothing_about_the_size() {
    let setup = one_to_one();
    let sold = settle_all(&step(&lead_holds(0), &setup, &option("A", "CALL", Sell, 2)));
    let bought = step(&sold, &setup, &option("B", "HIGH", Buy, 2));
    let why = |book: &Book| bare(book, &[]).first().map(|one| one.why);
    assert_eq!(why(&bought.book), Some(WhyBare::AsTheLead));
    let both = settle_all(&bought);
    assert_eq!(why(&both), None);

    let less = step(&both, &setup, &option("C", "HIGH", Sell, 1));
    let less = step(&less.book, &setup, &option("D", "CALL", Buy, 1));

    assert_eq!(why(&less.book), Some(WhyBare::AsTheLead));
}

/// The lead has sold one more than it has bought, and that contract is not known yet.
#[test]
fn nobody_says_that_the_lead_is_covered_before_all_is_known() {
    let size = Size::FixedLots(1);
    let setup = setup(&[follower("F", size.clone())]);
    let trade = |book: &Book, id: &str, name: &str, side: Side, units: i64| {
        settle_all(&step(book, &setup, &option(id, name, side, units)))
    };
    let bought = trade(&lead_holds(0), "A", "HIGH", Buy, 2);
    let first = trade(&bought, "B", "CALL", Sell, 1);
    let covered = trade(&first, "C", "CALL", Sell, 1);
    let look = |book: &Book, size: Option<&Size>, contracts: &Contracts| {
        let of = (&account("F"), size);
        let found = uncovered(book, of, contracts, &BTreeMap::new(), today());
        assert_eq!(found.len(), 1);
        found[0].why
    };
    assert_eq!(look(&covered, Some(&size), &contracts()), WhyBare::Size);
    // It follows no more.
    assert_eq!(look(&covered, None, &contracts()), WhyBare::AsTheLead);

    let more = trade(&covered, "D", "LOW", Sell, 1);

    let mut half_known = contracts();
    half_known.remove(&InstrumentId("LOW".into()));
    for contracts in [&contracts(), &half_known] {
        assert_eq!(look(&more, Some(&size), contracts), WhyBare::AsTheLead);
    }
    let without_low = Book {
        held: more
            .held
            .iter()
            .filter(|row| row.key != key("LOW"))
            .cloned()
            .collect(),
        ..more
    };
    let asked = contracts_of_sold(&without_low, &account("F"));
    assert!(asked.contains(&InstrumentId("LOW".into())));
}
