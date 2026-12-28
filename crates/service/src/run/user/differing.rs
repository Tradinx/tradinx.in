//! Since when a position of a lead differs from what its orders say.
//!
//! A fill and the position that it leads to do not arrive together. So with every
//! order of the lead another difference can be seen for a moment, or none. That
//! neither begins the time of the real one anew nor ends it.

use std::time::Duration;

/// No longer than this.
const A_MOMENT: Duration = Duration::from_secs(5);

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Differing {
    /// What the lead holds more than its orders say, without the orders of which
    /// both know. So it stays the same when the lead trades on.
    pub more: i64,
    pub since: Duration,
    /// The user was told, and the alert could not be saved.
    pub is_unsaved: bool,
    /// What was seen before, while this can be for a moment only.
    earlier: Option<Earlier>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct Earlier {
    more: i64,
    since: Duration,
    is_unsaved: bool,
    until: Duration,
}

impl Differing {
    /// `more` is 0 when nothing differs now. None when nothing did just before
    /// either.
    pub fn after(before: Option<&Differing>, more: i64, now: Duration) -> Option<Differing> {
        let recent = before.and_then(|before| before.earlier_at(now));
        let next = match (before, recent) {
            (Some(before), _) if before.more == more => Differing {
                earlier: recent,
                ..*before
            },
            (_, Some(earlier)) if earlier.more == more => Differing {
                more,
                since: earlier.since,
                is_unsaved: earlier.is_unsaved,
                earlier: None,
            },
            (before, recent) => Differing {
                more,
                since: now,
                is_unsaved: false,
                earlier: recent.or(before.map(|before| before.ending(now))),
            },
        };
        (next.more != 0 || next.earlier.is_some()).then_some(next)
    }

    /// The user was told, and the alert is saved or not.
    pub fn told(self, is_saved: bool) -> Differing {
        Differing {
            is_unsaved: !is_saved,
            ..self
        }
    }

    fn earlier_at(&self, now: Duration) -> Option<Earlier> {
        let is_recent = |earlier: &Earlier| now.saturating_sub(earlier.until) <= A_MOMENT;
        self.earlier.filter(is_recent)
    }

    fn ending(&self, now: Duration) -> Earlier {
        Earlier {
            more: self.more,
            since: self.since,
            is_unsaved: self.is_unsaved,
            until: now,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What is known after these differences, each with its second.
    fn seen(all: &[(u64, i64)]) -> Option<Differing> {
        let start: Option<Differing> = None;
        all.iter().fold(start, |before, (at, more)| {
            Differing::after(before.as_ref(), *more, Duration::from_secs(*at))
        })
    }

    fn since(all: &[(u64, i64)]) -> Option<(i64, u64)> {
        seen(all).map(|row| (row.more, row.since.as_secs()))
    }

    #[test]
    fn the_same_difference_goes_on_and_another_one_begins_anew() {
        assert_eq!(since(&[(7, -25), (8, -25), (30, -25)]), Some((-25, 7)));
        assert_eq!(since(&[(7, -25), (30, -50)]), Some((-50, 30)));
        assert_eq!(since(&[(7, -25), (30, -50), (31, -50)]), Some((-50, 30)));
        assert_eq!(since(&[(7, 0)]), None);
    }

    #[test]
    fn another_one_for_a_moment_does_not_count() {
        for moment in [50, 0] {
            let back = [(7, -25), (30, moment), (31, moment), (35, -25)];
            assert_eq!(since(&back), Some((-25, 7)));
            let late = [(7, -25), (30, moment), (36, moment), (37, -25)];
            assert_eq!(since(&late), Some((-25, 37)));
        }
        // Two updates can come one after the other.
        assert_eq!(
            since(&[(7, -25), (30, 50), (31, 0), (32, -25)]),
            Some((-25, 7))
        );
    }

    #[test]
    fn nothing_is_remembered_once_it_is_gone() {
        assert_eq!(since(&[(7, -25), (30, 0)]), Some((0, 30)));
        assert_eq!(since(&[(7, -25), (30, 0), (35, 0)]), Some((0, 30)));
        assert_eq!(since(&[(7, -25), (30, 0), (36, 0)]), None);
    }

    #[test]
    fn what_was_told_stays_told_after_a_moment() {
        let told = Differing {
            is_unsaved: true,
            ..seen(&[(7, -25)]).unwrap()
        };
        let at = |second| Duration::from_secs(second);
        let other = Differing::after(Some(&told), 50, at(40)).unwrap();
        assert!(!other.is_unsaved);
        let back = Differing::after(Some(&other), -25, at(41)).unwrap();
        assert!(back.is_unsaved);
    }
}
