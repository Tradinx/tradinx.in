use super::super::tests::exit;
use super::*;

/// An exit of an earlier book for 75 units that has ended without them.
fn left() -> Copy {
    Copy {
        id: "left".into(),
        state: CopyState::Skipped,
        units: 75,
        is_left_behind: true,
        ..exit()
    }
}

fn gone(units: i64) -> Copy {
    Copy {
        id: "gone".into(),
        is_left_behind: false,
        is_written_off: true,
        found_gone: units,
        ..left()
    }
}

/// An exit that was settled as never placed, and has filled so many units.
fn settled(filled_units: i64) -> Copy {
    Copy {
        state: CopyState::Rejected,
        never_placed: 150,
        filled_units,
        ..exit()
    }
}

/// The exits that units were taken from with their number, and the rest.
fn taken(late: &Late) -> (Vec<(&str, i64)>, i64) {
    let others = late.others.iter();
    let others = others.map(|(before, after)| {
        let units = after.closed_late - before.closed_late;
        (after.id.as_str(), units)
    });
    (others.collect(), late.beyond)
}

#[test]
fn units_are_taken_once_and_first_from_who_certainly_has_none() {
    let others = [left(), gone(75)];
    let first = late(&settled(0), settled(75), &others);
    assert_eq!(taken(&first), (vec![("gone", 75)], 0));
    let others = [left(), first.others[0].1.clone()];
    let second = late(&settled(75), settled(150), &others);
    assert_eq!(taken(&second), (vec![("left", 75)], 0));
    let others = [second.others[0].1.clone(), others[1].clone()];
    let third = late(&settled(150), settled(225), &others);
    assert_eq!(taken(&third), (vec![], 75));
}

/// Those that were found gone are explained already.
#[test]
fn units_left_behind_are_unclear_once_no_alert_names_them() {
    let before = settled(0);
    let of_others = late(&before, settled(150), &[left(), gone(75)]);
    assert_eq!(taken(&of_others), (vec![("gone", 75), ("left", 75)], 0));
    assert_eq!(of_others.explained, 75);
    assert_eq!(of_others.not_told(&before, |_| false), 75);
    assert_eq!(of_others.not_told(&before, |exit| exit.id == "left"), 0);

    let filled = Copy {
        filled_units: 75,
        ..left()
    };
    let own = late(&left(), filled, &[]);
    assert_eq!(own.not_told(&left(), |_| false), 75);
    assert_eq!(own.not_told(&left(), |_| true), 0);
}

#[test]
fn exits_that_can_still_close_their_units_come_last() {
    let running = Copy {
        id: "running".into(),
        state: CopyState::Sent,
        is_left_behind: false,
        filled_units: 25,
        ..left()
    };
    let lost = Copy {
        id: "lost".into(),
        state: CopyState::Unknown,
        ..running.clone()
    };
    let others = [lost, running, left()];
    let late = late(&settled(0), settled(150), &others);
    let wanted = vec![("left", 75), ("running", 50), ("lost", 25)];
    assert_eq!(taken(&late), (wanted, 0));
}

/// What an exit has left that ended while its own book had the units is in the
/// alert of that book.
#[test]
fn an_exit_that_ended_in_its_own_book_has_no_units() {
    let late = late(&settled(0), settled(75), &[settled(0)]);
    assert_eq!(taken(&late), (vec![], 75));
}

/// It was not worked out when the setup was turned on again.
#[test]
fn an_exit_with_an_unknown_number_takes_all() {
    let unplanned = Copy { units: 0, ..left() };
    let late = late(&settled(0), settled(150), &[unplanned]);
    assert_eq!(taken(&late), (vec![("left", 150)], 0));
}

#[test]
fn an_exit_closes_its_own_units_first() {
    let filled = |copy: &Copy, filled_units| Copy {
        filled_units,
        ..copy.clone()
    };
    let own = late(&left(), filled(&left(), 75), &[gone(75)]);
    assert_eq!(taken(&own), (vec![], 0));
    assert_eq!(own.copy.closed_late, 0, "they count as filled");
    // Another order has closed 50 of them.
    let less = Copy {
        closed_late: 50,
        ..left()
    };
    let more = late(&less, filled(&less, 75), &[]);
    assert_eq!(taken(&more), (vec![], 50));
}

/// The exit that found the units gone had an order that filled after all.
#[test]
fn an_exit_explains_what_it_has_found_gone_itself() {
    let after = Copy {
        filled_units: 50,
        ..gone(75)
    };
    let own = late(&gone(75), after.clone(), &[]);
    assert_eq!((own.copy.closed_late, own.beyond), (50, 0));
    let other = late(&settled(0), settled(75), &[own.copy]);
    assert_eq!(taken(&other), (vec![("gone", 25)], 50));
}

/// One that ended in its own book has given its units back to that.
#[test]
fn only_an_exit_that_no_book_answers_for_has_units_of_its_own() {
    let lost = Copy {
        state: CopyState::Unknown,
        filled_units: 25,
        ..exit()
    };
    let never_worked_out = Copy { units: 0, ..left() };
    let units = [left(), lost, settled(0), never_worked_out].map(|exit| own_units(&exit));
    assert_eq!(units, [75, 125, 0, 0]);
}
