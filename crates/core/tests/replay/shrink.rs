//! Finds the smallest history that still fails in the same way.

use std::collections::BTreeSet;

use crate::history::History;

/// `fails` says how a history fails. Whole orders go first, then single updates.
pub fn smallest<T: PartialEq>(history: &History, fails: impl Fn(&History) -> Option<T>) -> History {
    let failure = fails(history);
    let is_same = |smaller: &History| fails(smaller) == failure;
    let mut history = history.clone();
    loop {
        let before = history.updates.len() + history.earlier.len();
        let tags: BTreeSet<u32> = history.updates.iter().map(|update| update.tag).collect();
        for tag in tags {
            let smaller = without(&history, |_, update| update == tag);
            if is_same(&smaller) {
                history = smaller;
            }
        }
        for place in (0..history.updates.len()).rev() {
            let smaller = without(&history, |own, _| own == place);
            if is_same(&smaller) {
                history = smaller;
            }
        }
        for place in (0..history.earlier.len()).rev() {
            let mut smaller = history.clone();
            smaller.earlier.remove(place);
            if is_same(&smaller) {
                history = smaller;
            }
        }
        if history.updates.len() + history.earlier.len() == before {
            return history;
        }
    }
}

/// `is_out` gets the place and the tag of an update.
fn without(history: &History, is_out: impl Fn(usize, u32) -> bool) -> History {
    let updates = history.updates.iter().enumerate();
    let kept = updates.filter(|(place, update)| !is_out(*place, update.tag));
    History {
        updates: kept.map(|(_, update)| update.clone()).collect(),
        ..history.clone()
    }
}
