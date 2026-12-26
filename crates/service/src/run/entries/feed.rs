//! What the feed, or a read of the order book, brings.

use tradinx_cirrus::{OrderData, PositionRow};
use tradinx_core::AccountId;

use super::super::login::with_login;
use super::super::Ctx;
use super::count::count;
use crate::india;
use crate::store::StoreError;

/// Takes orders of one account and counts what is new for its entries. With
/// `is_all` they are the whole order book of the account, so never give an
/// empty list for an account that is not known.
///
/// What cannot be saved now is counted by a later `follow_entries`.
pub async fn take_orders(ctx: &Ctx, account: &AccountId, orders: &[OrderData], is_all: bool) {
    let today = india::day(ctx.clock.now());
    for tag in ctx.known.take(account, orders, is_all, today) {
        count_tag(ctx, account, &tag).await;
    }
}

/// Keeps the factors of the contracts, which orders do not have.
pub fn take_positions(ctx: &Ctx, account: &AccountId, rows: &[PositionRow]) {
    ctx.known.take_positions(account, rows);
}

/// The entry is found by the tag in whatever state it is.
async fn count_tag(ctx: &Ctx, account: &AccountId, tag: &str) {
    if let Err(error) = try_count_tag(ctx, account, tag).await {
        tracing::error!(account = account.0, %error, "a fill was not saved, it is counted later");
        ctx.known.count_later(account, tag);
    }
}

async fn try_count_tag(ctx: &Ctx, account: &AccountId, tag: &str) -> Result<(), StoreError> {
    let copy = ctx.store.copy_by_tag(&ctx.user, tag).await?;
    let Some(copy) = copy.filter(|copy| copy.follower == *account) else {
        return Ok(());
    };
    count(ctx, &copy.id, None).await.map(|_| ())
}

/// Counts again what could not be saved.
pub async fn count_missed(ctx: &Ctx, account: &AccountId) {
    for tag in ctx.known.to_count(account) {
        count_tag(ctx, account, &tag).await;
    }
}

/// Reads the order book of an account and counts it. False when it is not
/// known, which says nothing about its orders.
pub async fn read_orders(ctx: &Ctx, account: &AccountId) -> bool {
    let cirrus = &ctx.cirrus;
    let read = with_login(
        ctx,
        |token| async move { cirrus.orders(&token, account).await },
    );
    match read.await {
        Ok(Some(orders)) => {
            take_orders(ctx, account, &orders, true).await;
            true
        }
        Ok(None) => {
            tracing::warn!(
                account = account.0,
                "Cirrus does not know the orders of this account"
            );
            false
        }
        Err(error) => {
            tracing::warn!(account = account.0, %error, "the orders were not read");
            false
        }
    }
}
