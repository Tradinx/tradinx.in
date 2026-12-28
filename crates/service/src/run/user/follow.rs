//! The loops of each account. One that Cirrus answers slowly holds up nobody.

use std::collections::BTreeSet;
use std::sync::atomic::Ordering;

use tradinx_core::{AccountId, Copy, CopyKind};

use super::super::entries::{follow::read_when_due, follow_entries};
use super::super::exits::follow_exits;
use super::super::Ctx;
use super::state::UserLoop;

impl UserLoop {
    /// Each account gets its loops once. They go on until the end, also when no
    /// setup copies into it any more: an order can still be open.
    pub(super) fn follow(&mut self, accounts: BTreeSet<AccountId>) {
        for account in accounts {
            if !self.followed.insert(account.clone()) {
                continue;
            }
            let (ctx, stop, is_ready) = (&self.ctx, &self.stop, &self.is_ready);
            let entries = (ctx.clone(), stop.clone(), is_ready.clone(), account.clone());
            let exits = (ctx.clone(), stop.clone(), is_ready.clone(), account);
            // A call that has begun is never cut off, only the wait after it.
            tokio::spawn(async move {
                let (ctx, stop, is_ready, account) = entries;
                while !stop.is_cancelled() {
                    follow_entries(&ctx, &account, is_ready.load(Ordering::SeqCst)).await;
                    ctx.clock.pause(ctx.timings.look_every).await;
                }
            });
            tokio::spawn(async move {
                let (ctx, stop, is_ready, account) = exits;
                while !stop.is_cancelled() {
                    look_at_exits(&ctx, &account, is_ready.load(Ordering::SeqCst)).await;
                    ctx.clock.pause(ctx.timings.look_every).await;
                }
            });
        }
    }
}

/// `follow_exits` also starts exits. After a start one that was sent before may
/// have filled, so that waits until the whole order book is known. The feed
/// brings it, and while there is none it is read.
async fn look_at_exits(ctx: &Ctx, account: &AccountId, is_feed_ready: bool) {
    if !ctx.known.has_order_book(account) {
        if !is_feed_ready {
            read_when_due(ctx, account).await;
        }
        if !ctx.known.has_order_book(account) && !has_no_open_exit(ctx, account).await {
            return;
        }
    }
    follow_exits(ctx, account, is_feed_ready).await;
}

async fn has_no_open_exit(ctx: &Ctx, account: &AccountId) -> bool {
    let is_own =
        |copy: &Copy| copy.follower == *account && matches!(copy.kind, CopyKind::Exit { .. });
    match ctx.store.open_copies(&ctx.user).await {
        Ok(open) => !open.iter().any(is_own),
        Err(_) => false,
    }
}
