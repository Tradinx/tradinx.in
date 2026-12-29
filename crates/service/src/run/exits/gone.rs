//! Copied units that the account does not have any more when they are to go. They leave
//! the book, or a later exit would close units of the user's own. The user is told,
//! because nobody here knows who has closed them: units of their own on the other side
//! can hide copied ones that are still open.

use tradinx_core::Copy;

use super::super::Ctx;
use super::ending::Ending;
use crate::alerts::Alert;
use crate::open::gone_unseen;
use crate::store::StoreError;

/// `exit` has ended, and with it units that it has found gone have left the book. One
/// that has turned has an alert of its own, which names all of its units.
///
/// `beside` is about the same units, when the account can hold them as another product.
/// Then only that is told: both together would ask for two orders. And neither is, when
/// orders have closed them.
pub async fn told(
    ctx: &Ctx,
    (exit, ending): (&Copy, &Ending),
    beside: Vec<Alert>,
) -> Result<Vec<Alert>, StoreError> {
    if !matches!(ending, Ending::Flat) || exit.found_gone <= 0 {
        return Ok(beside);
    }
    let is_explained = are_explained(ctx, exit).await?;
    Ok(match is_explained || beside.is_empty() {
        true => vec![gone_unseen(exit, is_explained)],
        false => beside,
    })
}

/// Whether orders that are not ours have closed as many since the last unit was copied.
/// Those that closed something before that can have been for units of the user's own.
async fn are_explained(ctx: &Ctx, exit: &Copy) -> Result<bool, StoreError> {
    let (now, account, key) = (ctx.clock.now(), &exit.follower, &exit.key);
    let place = (key, exit.side);
    let since = ctx.known.copied_since(account, place, now);
    let closed = ctx.known.closed_by_others(account, place, since, now);
    // The same orders explain nothing twice.
    let others = ctx.store.exits_of_today(&ctx.user, (account, key), now);
    let others = others.await?.into_iter().filter(|one| one.id != exit.id);
    let missed = others.map(|one| one.found_gone).sum::<i64>() + exit.found_gone;
    Ok(closed >= missed)
}
