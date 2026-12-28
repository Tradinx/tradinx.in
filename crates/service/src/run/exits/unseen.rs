//! Exits without an answer that were written off, and whose order nobody has
//! ever seen. When its day is over such an order can't fill any more, but it
//! may have closed what the account holds since.

use tradinx_core::{AccountId, Book, Copy};

use super::super::entries::count::book_of;
use super::super::Ctx;
use super::still_open::{is_of_an_earlier_day, is_unseen, units_open};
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
        let is_over = |copy: &Copy| {
            is_unseen(copy) && units_open(copy) == 0 && is_of_an_earlier_day(copy, now)
        };
        let Some(copy) = copy.filter(is_over) else {
            continue;
        };
        let changes = over(&copy, &book_of(ctx, &copy).await?);
        ctx.store.change_alerts(&ctx.user, &changes).await?;
        changes.raised.iter().for_each(|alert| ctx.tell(alert));
    }
    Ok(())
}

/// The units are saved nowhere, as with an order whose end nobody heard.
fn over(copy: &Copy, book: &Book) -> AlertChanges {
    let held = copied_against(book, &copy.follower, &copy.key, copy.side);
    let asked = copy.tries.last().map_or(0, |last| last.units);
    let units = asked.min(held);
    let too_many = TooMany {
        certain: copy.closed_too_many,
        maybe: copy.maybe_too_many + units,
        are_uncounted: false,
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
