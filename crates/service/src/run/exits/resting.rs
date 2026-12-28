//! Orders of exits that were settled as never placed, and that rest at the
//! broker after all. They can still close units that are due, so no other exit
//! is sent for as many until they are over.

use tradinx_core::{Copy, StillOpen};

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

/// True when an order of this exit can close fewer units than before and has not
/// filled them, or when its last one is over. What waited for it can go on, while
/// others still hold back theirs.
pub fn is_freed(before: &Copy, after: &Copy) -> bool {
    let is_over = units_open(before) > 0 && units_open(after) == 0;
    let is_less = |was: &StillOpen| {
        let mut now = after.still_open.iter();
        let now = now.find(|now| now.order_tag == was.order_tag);
        now.is_some_and(|now| was.open_units - now.open_units > now.filled_units - was.filled_units)
    };
    !after.is_written_off && (is_over || before.still_open.iter().any(is_less))
}
