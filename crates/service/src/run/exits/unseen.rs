//! Exits without an answer that were written off, and whose order nobody has
//! ever seen. When its day is over such an order can't fill any more, but it
//! may have closed what the account holds since.

use chrono::{DateTime, Utc};
use tradinx_core::{AccountId, Book, Copy};

use super::super::entries::count::book_of;
use super::super::Ctx;
use super::still_open::{is_of_an_earlier_day, is_unseen, maybe_too_many, units_open};
use crate::alerts::{AlertChanges, AlertKind, Solved};
use crate::open::{copied_against, too_much, TooMany};
use crate::store::StoreError;

/// Ends the alert that such an order may still be there. Call it after the
/// orders that are known were counted.
pub async fn end_unseen(ctx: &Ctx, account: &AccountId) -> Result<(), StoreError> {
    let alerts = ctx.store.open_alerts(&ctx.user).await?.into_iter();
    let own = alerts.filter(|row| {
        let (kind, of) = (row.alert.kind, &row.alert.account);
        kind == AlertKind::UnknownResult && of.as_ref() == Some(account)
    });
    for copy_id in own.flat_map(|row| row.copy_ids) {
        let copy = ctx.store.copy(&ctx.user, &copy_id).await?;
        let now = ctx.clock.now();
        let Some(copy) = copy.filter(|copy| is_over(copy, now)) else {
            continue;
        };
        let is_of_this_book = ctx.store.is_of_current_book(&ctx.user, &copy).await?;
        let book = book_of(ctx, &copy).await?;
        let changes = over(&copy, (&book, is_of_this_book));
        ctx.store.change_alerts(&ctx.user, &changes).await?;
        changes.raised.iter().for_each(|alert| ctx.tell(alert));
    }
    Ok(())
}

/// Orders that are known are followed until their own end.
fn is_over(copy: &Copy, now: DateTime<Utc>) -> bool {
    is_unseen(copy) && units_open(copy) == 0 && is_of_an_earlier_day(copy, now)
}

/// The units are saved nowhere, as with an order whose end nobody heard.
fn over(copy: &Copy, (book, is_of_this_book): (&Book, bool)) -> AlertChanges {
    let held = copied_against(book, &copy.follower, &copy.key, copy.side);
    let asked = copy.tries.last().map_or(0, |last| last.units);
    let units = asked.min(held);
    let too_many = TooMany {
        certain: copy.closed_too_many,
        maybe: maybe_too_many(copy, units, held),
        are_uncounted: !is_of_this_book,
        // Units are held, so it is there: the book of a deleted one is empty.
        has_setup: true,
    };
    let solved = Solved {
        kinds: vec![AlertKind::UnknownResult],
        account: Some(copy.follower.clone()),
        key: Some(copy.key.clone()),
        setup_id: Some(copy.setup_id.clone()),
        copy_id: Some(copy.id.clone()),
    };
    let raised = (units > 0).then(|| too_much(copy, too_many));
    AlertChanges {
        solved: vec![solved],
        raised: raised.into_iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use tradinx_core::{CopyState, ExitTry, StillOpen};

    use super::super::samples::exit;
    use super::*;
    use crate::samples::held;

    fn yesterday() -> DateTime<Utc> {
        "2027-01-15T18:29:59Z".parse().unwrap()
    }

    fn today() -> DateTime<Utc> {
        "2027-01-15T18:30:00Z".parse().unwrap()
    }

    /// Its last try asked for these units, and nobody answered.
    fn lost(units: i64) -> Copy {
        let last = ExitTry {
            units,
            sent_at: yesterday(),
            ..ExitTry::default()
        };
        Copy {
            state: CopyState::Unknown,
            is_written_off: true,
            tries: vec![last],
            ..exit()
        }
    }

    #[test]
    fn only_an_order_that_nobody_saw_ends_with_its_day() {
        assert!(is_over(&lost(75), today()));
        assert!(!is_over(&lost(75), yesterday()));
        let answered = ExitTry {
            is_answered: true,
            ..lost(75).tries.remove(0)
        };
        let answered = Copy {
            tries: vec![answered],
            ..lost(75)
        };
        assert!(!is_over(&answered, today()));
        let known = StillOpen {
            order_tag: "tag".into(),
            filled_units: 0,
            open_units: 10,
        };
        let known = Copy {
            still_open: vec![known],
            ..lost(75)
        };
        assert!(!is_over(&known, today()));
    }

    /// 50 are held, 30 of them go only by hand.
    #[test]
    fn it_is_told_for_no_more_than_was_asked_and_is_held() {
        let book = Book {
            held: vec![held("F", "I1", 20)],
            by_hand: vec![held("F", "I1", 30)],
            ..Book::begin("S1", &[], &[])
        };
        // 7 were told before, and they can be some of the same units.
        for (asked, may_be) in [(30, 37), (75, 50)] {
            let copy = Copy {
                closed_too_many: 5,
                maybe_too_many: 7,
                ..lost(asked)
            };
            let all = TooMany {
                certain: 5,
                maybe: may_be,
                are_uncounted: false,
                has_setup: true,
            };
            assert_eq!(over(&copy, (&book, true)).raised, [too_much(&copy, all)]);
            let of_an_earlier_book = TooMany {
                are_uncounted: true,
                ..all
            };
            let told = over(&copy, (&book, false)).raised;
            assert_eq!(told, [too_much(&copy, of_an_earlier_book)]);
        }
        let flat = Book::begin("S1", &[], &[]);
        assert_eq!(over(&lost(75), (&flat, true)).raised, []);
    }
}
