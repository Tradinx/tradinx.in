//! Changing an exit while its orders are counted at the same time.

use tradinx_core::Copy;

use super::super::entries::save::{find, Tries};
use super::super::Ctx;
use crate::store::StoreError;

/// Reads the copy, changes it and saves it, again when somebody was faster.
pub async fn change_copy(
    ctx: &Ctx,
    copy_id: &str,
    change: impl Fn(&Copy) -> Copy,
) -> Result<Copy, StoreError> {
    let mut tries = Tries::default();
    loop {
        let before = find(ctx, copy_id).await?;
        let after = change(&before);
        let (store, lease) = (&ctx.store, &ctx.lease);
        match store
            .save_copy(lease, &ctx.user, &before, &after, None)
            .await
        {
            Err(error) if tries.go_on(ctx, &error).await => {}
            result => return result.map(|()| after),
        }
    }
}
