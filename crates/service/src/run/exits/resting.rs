//! Orders of exits that were settled as never placed, and that rest at the
//! broker after all. They can still close units that are due, so no other exit
//! is sent for as many until they are over.

use tradinx_core::Copy;

use super::super::Ctx;
use super::still_open::units_open;
use crate::store::StoreError;

/// The other exits of the same setup and position that are over, and of which an
/// order may still be open or show up, listed or not.
pub async fn others_with_old_orders(ctx: &Ctx, exit: &Copy) -> Result<Vec<Copy>, StoreError> {
    let (store, now) = (&ctx.store, ctx.clock.now());
    let old = store.exits_with_old_orders(&ctx.user, &exit.follower, now);
    let is_other = |copy: &Copy| {
        copy.id != exit.id
            && copy.setup_id == exit.setup_id
            && copy.key == exit.key
            && copy.side == exit.side
    };
    Ok(old.await?.into_iter().filter(is_other).collect())
}

/// Units that orders of these exits can still close and the book of now would
/// count. The orders of an earlier book are for units that it does not know, and
/// those of an exit that is written off for units that are gone.
pub async fn units_resting(ctx: &Ctx, others: &[Copy]) -> Result<i64, StoreError> {
    let mut units = 0;
    let is_resting = |copy: &&Copy| !copy.is_written_off && units_open(copy) > 0;
    for copy in others.iter().filter(is_resting) {
        if ctx.store.is_of_current_book(&ctx.user, copy).await? {
            units += units_open(copy);
        }
    }
    Ok(units)
}

/// True when the last such order of this exit is over. What waited for it can go
/// on.
pub fn is_freed(before: &Copy, after: &Copy) -> bool {
    !after.is_written_off && units_open(before) > 0 && units_open(after) == 0
}
