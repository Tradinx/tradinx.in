//! What the feed, or a read of the order book, brings.

use tradinx_cirrus::{HoldingRow, OrderData, PositionRow};
use tradinx_core::AccountId;

use super::super::exits::count_order;
use super::super::ids::PREFIX;
use super::super::login::with_login;
use super::super::Ctx;
use super::count::count;
use crate::store::StoreError;

/// Takes orders of one account and counts what is new for its entries. With
/// `is_all` they are the whole order book of the account, so never give an
/// empty list for an account that is not known.
///
/// What cannot be saved now is counted by a later `follow_entries`.
pub async fn take_orders(ctx: &Ctx, account: &AccountId, orders: &[OrderData], is_all: bool) {
    let (known, now) = (&ctx.known, ctx.clock.now());
    let changed = known.take(account, orders, is_all, (now, &ctx.own_app));
    for tag in changed {
        count_tag(ctx, account, &tag).await;
    }
}

/// Keeps what the account holds, and what the rows say about the contracts.
/// `rows` are all positions of the account.
pub fn take_positions(ctx: &Ctx, account: &AccountId, rows: &[PositionRow]) {
    ctx.known.take_positions(account, rows);
    ctx.quotes.take(rows, ctx.clock.now());
    ctx.shown.take_positions(account, rows, ctx.clock.now());
}

/// The same for the shares that the account has from before today. `rows` are all.
pub fn take_holdings(ctx: &Ctx, account: &AccountId, rows: &[HoldingRow]) {
    ctx.known.take_holdings(account, rows);
    ctx.quotes.take_holdings(rows, ctx.clock.now());
    ctx.shown.take_holdings(account, rows, ctx.clock.now());
}

/// Cirrus does not know the positions of this account now. Call it when the feed
/// says that an account is missing, or that its positions are.
pub fn forget_positions(ctx: &Ctx, account: &AccountId) {
    ctx.known.forget_positions(account);
    ctx.shown.forget_positions(account);
}

/// What was told of all positions may be over. Call it when the connection of
/// the feed is lost and when a new set of snapshots begins.
pub fn forget_all_positions(ctx: &Ctx) {
    ctx.known.forget_all_positions();
}

/// An entry is found by the client tag that its orders carry, and an exit by the
/// tag that Cirrus gave the order. Either can be in any state.
async fn count_tag(ctx: &Ctx, account: &AccountId, tag: &str) {
    if let Err(error) = try_count_tag(ctx, account, tag).await {
        tracing::error!(account = account.0, %error, "a fill was not saved, it is counted later");
        ctx.known.count_later(account, tag);
    }
}

async fn try_count_tag(ctx: &Ctx, account: &AccountId, tag: &str) -> Result<(), StoreError> {
    if !tag.starts_with(PREFIX) {
        return count_order(ctx, account, tag).await;
    }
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
    read_order_rows(ctx, account).await.is_some()
}

/// The same, with all orders of the account as they were read, also those of
/// others.
pub async fn read_order_rows(ctx: &Ctx, account: &AccountId) -> Option<Vec<OrderData>> {
    let cirrus = &ctx.cirrus;
    let read = with_login(
        ctx,
        |token| async move { cirrus.orders(&token, account).await },
    );
    match read.await {
        Ok(Some(orders)) => {
            take_orders(ctx, account, &orders, true).await;
            Some(orders)
        }
        Ok(None) => {
            tracing::warn!(
                account = account.0,
                "Cirrus does not know the orders of this account"
            );
            None
        }
        Err(error) => {
            tracing::warn!(account = account.0, %error, "the orders were not read");
            None
        }
    }
}
