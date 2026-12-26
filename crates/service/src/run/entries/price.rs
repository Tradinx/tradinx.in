//! Entries that wait for the price of the lead.

use rust_decimal::Decimal;
use tradinx_core::{limit_price, Book, Copy, CopyKind, CopyState, SkipReason};

use super::super::Ctx;
use super::save::skip;
use crate::store::StoreError;

/// Gives a limit to the entries of this order of the lead that wait for one.
/// `price` is from `Step.late_price`, or after a restart from `saved_price`.
/// Send what comes back with `send_entries`.
pub async fn price_entries(
    ctx: &Ctx,
    lead_order_id: &str,
    price: Decimal,
    tick: Decimal,
) -> Result<Vec<Copy>, StoreError> {
    let open = ctx.store.open_copies(&ctx.user).await?;
    let waits = |copy: &Copy| {
        copy.lead_order_id == lead_order_id
            && copy.state == CopyState::Pending
            && copy.kind == CopyKind::Entry { limit: None }
    };
    let mut priced = Vec::new();
    for copy in open.into_iter().filter(waits) {
        priced.extend(price_one(ctx, &copy, price, tick).await?);
    }
    Ok(priced)
}

async fn price_one(
    ctx: &Ctx,
    copy: &Copy,
    price: Decimal,
    tick: Decimal,
) -> Result<Option<Copy>, StoreError> {
    let setup = ctx.store.setup(&ctx.user, &copy.setup_id).await?;
    let followers = setup.iter().flat_map(|setup| &setup.followers);
    let mut own = followers.filter(|row| row.account == copy.follower);
    let Some(follower) = own.next() else {
        skip(ctx, copy, SkipReason::FollowerStopped).await;
        return Ok(None);
    };
    let Some(limit) = limit_price(copy.side, price, follower.max_gap_pct, tick) else {
        skip(ctx, copy, SkipReason::NoPrice).await;
        return Ok(None);
    };
    let priced = Copy {
        kind: CopyKind::Entry { limit: Some(limit) },
        ..copy.clone()
    };
    let save = ctx
        .store
        .save_copy(&ctx.lease, &ctx.user, copy, &priced, None);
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
