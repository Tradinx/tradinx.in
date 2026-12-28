//! What the user is told once about an exit, and which alerts are over with it.
//! Those about open units are worked out with every save, see `crate::open`.

use tradinx_core::{owed_units, Book, Copy};

use super::ending::Ending;
use super::texts;
use crate::alerts::{Alert, AlertChanges, AlertKind, Solved};
use crate::open::copied_units;

/// `copy` has ended. `book` is None when it knows nothing of it.
pub fn at_the_end(copy: &Copy, ending: &Ending, book: Option<&Book>) -> AlertChanges {
    // Only a request that was taken shows that the login works.
    let is_taken = copy.tries.last().is_some_and(|last| last.placed_units > 0);
    let login = is_taken.then(|| Solved {
        kinds: vec![AlertKind::LoginNeeded],
        account: Some(copy.follower.clone()),
        key: None,
        setup_id: None,
        copy_id: None,
    });
    let behind = matches!(ending, Ending::Flat).then(|| nothing_left_behind(copy));
    let place = book.map_or_else(Vec::new, |book| over(copy, book));
    let has_protection_left = copy.tries.iter().any(|one| one.has_protection_left);
    let protection = has_protection_left.then(|| texts::protection_left(copy));
    AlertChanges {
        solved: login.into_iter().chain(behind).chain(place).collect(),
        raised: raised(copy, ending).into_iter().chain(protection).collect(),
    }
}

/// The account holds nothing of the position, so it has no units from before the
/// setup was turned on again either.
pub fn nothing_left_behind(copy: &Copy) -> Solved {
    Solved {
        kinds: vec![AlertKind::LeftBehind],
        account: Some(copy.follower.clone()),
        key: Some(copy.key.clone()),
        setup_id: None,
        copy_id: None,
    }
}

/// The alerts that say nothing any more once the follower has exited what it
/// should, or everything.
pub fn over(copy: &Copy, book: &Book) -> Vec<Solved> {
    let is_flat = copied_units(book, &copy.follower, &copy.key) == 0;
    let is_exited = owed_units(book, &copy.follower, &copy.key) == 0;
    let kinds = [
        (is_exited, AlertKind::PositionTurned),
        (is_flat, AlertKind::HoldsLess),
    ];
    let kinds = kinds.into_iter().filter(|(is_over, _)| *is_over);
    let kinds: Vec<AlertKind> = kinds.map(|(_, kind)| kind).collect();
    let place = Solved {
        kinds,
        account: Some(copy.follower.clone()),
        key: Some(copy.key.clone()),
        setup_id: Some(copy.setup_id.clone()),
        copy_id: None,
    };
    let place = Some(place).filter(|place| !place.kinds.is_empty());
    place.into_iter().collect()
}

fn raised(copy: &Copy, ending: &Ending) -> Option<Alert> {
    match ending {
        Ending::Turned { was_sent } => Some(texts::turned(copy, *was_sent)),
        Ending::Failed { kind, .. } => match kind {
            AlertKind::LoginNeeded => Some(texts::login_needed(copy)),
            AlertKind::AccessRemoved => Some(texts::access_removed(copy)),
            _ => None,
        },
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::super::samples::exit;
    use super::*;
    use crate::samples::held;

    /// The account still holds fewer than were copied.
    #[test]
    fn units_that_go_only_by_hand_keep_the_account_from_being_flat() {
        let book = |by_hand| Book {
            held: vec![held("F", "I1", 0)],
            by_hand: vec![held("F", "I1", by_hand)],
            ..Book::begin("S1", &[], &[])
        };
        let ends = |by_hand| {
            let solved = over(&exit(), &book(by_hand)).into_iter();
            let kinds: Vec<AlertKind> = solved.flat_map(|solved| solved.kinds).collect();
            kinds.contains(&AlertKind::HoldsLess)
        };
        assert_eq!([ends(5), ends(0)], [false, true]);
    }
}
