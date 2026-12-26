//! Entries that wait for the price of the lead.

use futures_util::future::join_all;
use rust_decimal::Decimal;
use tradinx_core::{limit_price, Book, Copy, CopyKind, CopyState, SkipReason};

use super::super::Ctx;
use super::save::{find, skip, Tries};
use crate::store::StoreError;

/// Gives a limit to the entries of this setup and this order of the lead that
/// wait for one. `price` is from `Step.late_price`, or after a restart from
/// `saved_price`.
///
/// Gives every entry of that order that is still to be sent and has a limit,
/// also when an earlier call gave it. Send them with `send_entries`. One that
/// could not be saved is left out and stays as it was: call this again.
pub async fn price_entries(
    ctx: &Ctx,
    setup_id: &str,
    lead_order_id: &str,
    price: Decimal,
    tick: Decimal,
) -> Result<Vec<Copy>, StoreError> {
    let open = open_copies(ctx).await?;
    let is_asked = |copy: &&Copy| {
        copy.setup_id == setup_id && copy.lead_order_id == lead_order_id && is_unsent_entry(copy)
    };
    let priced = open.iter().filter(is_asked).map(|copy| async move {
        price_one(ctx, copy, price, tick)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(copy = copy.id, %error, "an entry did not get its price");
                None
            })
    });
    Ok(join_all(priced).await.into_iter().flatten().collect())
}

fn is_unsent_entry(copy: &Copy) -> bool {
    copy.state == CopyState::Pending && matches!(copy.kind, CopyKind::Entry { .. })
}

async fn open_copies(ctx: &Ctx) -> Result<Vec<Copy>, StoreError> {
    let mut tries = Tries::default();
    loop {
        match ctx.store.open_copies(&ctx.user).await {
            Err(error) if tries.go_on(ctx, &error).await => {}
            result => return result,
        }
    }
}

/// The entry with its limit, or None when it is not to be sent any more. When
/// somebody else changes it at the same time, the newest one is looked at.
async fn price_one(
    ctx: &Ctx,
    copy: &Copy,
    price: Decimal,
    tick: Decimal,
) -> Result<Option<Copy>, StoreError> {
    let mut tries = Tries::default();
    loop {
        match price_once(ctx, &copy.id, price, tick).await {
            Err(error) if tries.go_on(ctx, &error).await => {}
            result => return result,
        }
    }
}

async fn price_once(
    ctx: &Ctx,
    copy_id: &str,
    price: Decimal,
    tick: Decimal,
) -> Result<Option<Copy>, StoreError> {
    let copy = find(ctx, copy_id).await?;
    if !is_unsent_entry(&copy) {
        return Ok(None);
    }
    if copy.kind != (CopyKind::Entry { limit: None }) {
        return Ok(Some(copy));
    }
    let setup = ctx.store.setup(&ctx.user, &copy.setup_id).await?;
    let followers = setup.iter().flat_map(|setup| &setup.followers);
    let mut own = followers.filter(|row| row.account == copy.follower);
    let Some(follower) = own.next() else {
        skip(ctx, &copy, SkipReason::FollowerStopped).await;
        return Ok(None);
    };
    let Some(limit) = limit_price(copy.side, price, follower.max_gap_pct, tick) else {
        skip(ctx, &copy, SkipReason::NoPrice).await;
        return Ok(None);
    };
    let priced = Copy {
        kind: CopyKind::Entry { limit: Some(limit) },
        ..copy.clone()
    };
    let (lease, user) = (&ctx.lease, &ctx.user);
    let save = ctx.store.save_copy(lease, user, &copy, &priced, None);
    save.await?;
    Ok(Some(priced))
}

/// The average price at which this order of the lead filled. None while a part
/// of it has no price.
pub fn saved_price(book: &Book, lead_order_id: &str) -> Option<Decimal> {
    let mut orders = book.lead_orders.iter();
    let (_, order) = orders.find(|(id, _)| id == lead_order_id)?;
    let is_priced = order.priced_units > 0 && order.priced_units == order.filled_units;
    is_priced.then(|| order.value / Decimal::from(order.priced_units))
}
