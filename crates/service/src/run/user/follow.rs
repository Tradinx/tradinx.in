//! The loops of each account. One that Cirrus answers slowly holds up nobody.

use std::collections::BTreeSet;
use std::future::Future;
use std::sync::atomic::Ordering;

use tradinx_core::{AccountId, Copy, CopyKind};

use super::super::again::keep_running;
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
            self.keep_looking("entries", &account, |ctx, account, is_ready| async move {
                follow_entries(&ctx, &account, is_ready).await;
            });
            self.keep_looking("exits", &account, |ctx, account, is_ready| async move {
                look_at_exits(&ctx, &account, is_ready).await;
            });
        }
    }

    /// Looks once a second, also after a look that broke off. A call that has
    /// begun is never cut off, only the wait after it.
    fn keep_looking<F>(
        &self,
        what: &str,
        account: &AccountId,
        look: impl Fn(Ctx, AccountId, bool) -> F + Clone + Send + Sync + 'static,
    ) where
        F: Future<Output = ()> + Send + 'static,
    {
        let (ctx, stop, is_ready) = (self.ctx.clone(), self.stop.clone(), self.is_ready.clone());
        let what = format!("the {what} of account {}", account.0);
        let account = account.clone();
        keep_running(&self.ctx.clock, &self.stop, what, move || {
            let (ctx, stop, is_ready) = (ctx.clone(), stop.clone(), is_ready.clone());
            let (account, look) = (account.clone(), look.clone());
            async move {
                while !stop.is_cancelled() {
                    let is_ready = is_ready.load(Ordering::SeqCst);
                    look(ctx.clone(), account.clone(), is_ready).await;
                    ctx.clock.pause(ctx.timings.look_every).await;
                }
            }
        });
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
