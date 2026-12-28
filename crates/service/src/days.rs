//! What must outlive a book on its day: what an account has lost in books that
//! ended, and that it was stopped by its daily loss. It belongs to the account,
//! so it stays when the setup is turned off and on or deleted, and when the
//! account moves to another setup.

use std::collections::{BTreeMap, BTreeSet};

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use tradinx_core::AccountId;

/// One book: a setup has a new one each time it is turned on.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct BookId {
    pub setup_id: String,
    /// The version of its first save.
    pub began_at: u64,
}

/// One account on one day in India.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Day {
    pub account: AccountId,
    /// The result of each book that ended for this account. One per book, so
    /// saving it twice counts it once.
    pub results: Vec<(BookId, Decimal)>,
    /// It has reached its daily loss.
    pub is_stopped: bool,
}

impl Day {
    fn new(account: &AccountId) -> Day {
        Day {
            account: account.clone(),
            results: Vec::new(),
            is_stopped: false,
        }
    }

    fn with(&self, book: &BookId, result: Decimal) -> Day {
        let others = self.without(book).results.into_iter();
        Day {
            results: others.chain([(book.clone(), result)]).collect(),
            ..self.clone()
        }
    }

    fn without(&self, book: &BookId) -> Day {
        let others = self.results.iter().filter(|(own, _)| own != book);
        Day {
            results: others.cloned().collect(),
            ..self.clone()
        }
    }
}

/// The accounts of one day.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Days(BTreeMap<AccountId, Day>);

impl Days {
    /// What each account has made in other books than this one, which counts for
    /// itself.
    pub fn kept(&self, current: &BookId) -> BTreeMap<AccountId, Decimal> {
        let kept = self.0.iter().map(|(account, day)| {
            let others = day.results.iter().filter(|(book, _)| book != current);
            (account.clone(), others.map(|(_, result)| *result).sum())
        });
        kept.collect()
    }

    pub fn stopped(&self) -> BTreeSet<AccountId> {
        let stopped = self.0.values().filter(|day| day.is_stopped);
        stopped.map(|day| day.account.clone()).collect()
    }

    /// True when the result of this book was kept for the account.
    pub fn has_kept(&self, book: &BookId, account: &AccountId) -> bool {
        let day = self.0.get(account);
        day.is_some_and(|day| day.results.iter().any(|(own, _)| own == book))
    }

    /// `book` ended for these accounts with these results.
    pub fn with_results(&self, book: &BookId, results: &BTreeMap<AccountId, Decimal>) -> Days {
        results
            .iter()
            .fold(self.clone(), |days, (account, result)| {
                let day = days.of(account).with(book, *result);
                days.put(day)
            })
    }

    /// The account follows this book again, which counts for itself then.
    pub fn without_result(&self, book: &BookId, account: &AccountId) -> Days {
        self.put(self.of(account).without(book))
    }

    pub fn with_stop(&self, account: &AccountId) -> Days {
        self.put(Day {
            is_stopped: true,
            ..self.of(account)
        })
    }

    /// Those that are not the same as in `before`.
    pub fn changed(&self, before: &Days) -> Vec<Day> {
        let days = self.0.iter();
        let changed = days.filter(|(account, day)| before.0.get(*account) != Some(*day));
        changed.map(|(_, day)| day.clone()).collect()
    }

    fn of(&self, account: &AccountId) -> Day {
        let day = self.0.get(account).cloned();
        day.unwrap_or_else(|| Day::new(account))
    }

    fn put(&self, day: Day) -> Days {
        let days = self.0.values().cloned();
        days.chain([day]).collect()
    }
}

impl FromIterator<Day> for Days {
    fn from_iter<T: IntoIterator<Item = Day>>(days: T) -> Days {
        let rows = days.into_iter().map(|day| (day.account.clone(), day));
        Days(rows.collect())
    }
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;

    use super::*;

    fn book(setup_id: &str, began_at: u64) -> BookId {
        BookId {
            setup_id: setup_id.into(),
            began_at,
        }
    }

    fn account(name: &str) -> AccountId {
        AccountId(name.into())
    }

    fn money(rows: &[(&str, Decimal)]) -> BTreeMap<AccountId, Decimal> {
        let rows = rows.iter();
        rows.map(|(name, money)| (account(name), *money)).collect()
    }

    /// S1 was turned off and on again, and then F1 moved to S2.
    fn moved() -> Days {
        Days::default()
            .with_results(
                &book("S1", 0),
                &money(&[("F1", dec!(-100)), ("F2", dec!(5))]),
            )
            .with_results(&book("S1", 9), &money(&[("F1", dec!(-30))]))
    }

    #[test]
    fn what_other_books_have_made_is_added_up() {
        let all = money(&[("F1", dec!(-130)), ("F2", dec!(5))]);
        assert_eq!(moved().kept(&book("S2", 0)), all);
        // The book that goes on counts for itself.
        let others = money(&[("F1", dec!(-100)), ("F2", dec!(5))]);
        assert_eq!(moved().kept(&book("S1", 9)), others);
    }

    #[test]
    fn a_result_that_is_kept_twice_counts_once() {
        let again = moved().with_results(&book("S1", 9), &money(&[("F1", dec!(-40))]));
        let all = money(&[("F1", dec!(-140)), ("F2", dec!(5))]);
        assert_eq!(again.kept(&book("S2", 0)), all);
    }

    #[test]
    fn a_book_that_an_account_follows_again_is_not_kept() {
        let (old, f1) = (book("S1", 9), account("F1"));
        assert!(moved().has_kept(&old, &f1));
        assert!(!moved().has_kept(&old, &account("F2")));

        let back = moved().without_result(&old, &f1);

        assert!(!back.has_kept(&old, &f1));
        let rest = money(&[("F1", dec!(-100)), ("F2", dec!(5))]);
        assert_eq!(back.kept(&book("S2", 0)), rest);
    }

    #[test]
    fn a_stop_belongs_to_the_account_and_changes_no_result() {
        let days = moved().with_stop(&account("F1")).with_stop(&account("F3"));
        assert_eq!(days.stopped(), [account("F1"), account("F3")].into());
        assert_eq!(days.kept(&book("S1", 0))[&account("F1")], dec!(-30));
        let kept = days.with_results(&book("S2", 0), &money(&[("F1", dec!(-1))]));
        assert_eq!(kept.stopped(), days.stopped());
    }

    #[test]
    fn only_what_changed_is_saved() {
        let days = moved().with_stop(&account("F1"));
        assert_eq!(days.changed(&days), []);
        let changed = days.changed(&moved());
        let names: Vec<&str> = changed.iter().map(|day| day.account.0.as_str()).collect();
        assert_eq!(names, ["F1"]);
        assert_eq!(moved().changed(&Days::default()).len(), 2);
    }
}
