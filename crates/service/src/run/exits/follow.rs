//! Exits that nobody is working on.

use tradinx_core::{AccountId, Copy, CopyKind, CopyState};

use super::super::entries::follow::read_when_due;
use super::super::Ctx;
use super::after_all::search_settled;
use super::run::start_exit;
use super::search::search_given_up;
use super::settle::settle_when_due;
use super::still_open::follow_still_open;
use super::unseen::end_unseen;

/// Starts the open exits of one account that are not running: after a restart,
/// after a late fill, or when one could not be saved. Then it looks for the
/// orders of those that nobody knows the end of, and after ten minutes it finds
/// out whether they were placed at all. Orders of those that seemed not to be
/// are looked for as well, until the end of the day. Call it every second for each
/// account, without waiting for the calls for the others. It does not wait for
/// the exits.
///
/// `is_feed_ready` says whether the feed tells all changes at the moment. While
/// it does not, the order book is read.
pub async fn follow_exits(ctx: &Ctx, account: &AccountId, is_feed_ready: bool) {
    let (store, now) = (&ctx.store, ctx.clock.now());
    let copies = match store.watched_copies(&ctx.user, account, now).await {
        Ok(copies) => copies,
        Err(error) => {
            tracing::error!(account = account.0, %error, "the open exits were not read");
            return;
        }
    };
    let is_exit = |copy: &Copy| matches!(copy.kind, CopyKind::Exit { .. });
    let exits = copies.into_iter().filter(is_exit);
    let (unknown, open): (Vec<_>, Vec<_>) =
        exits.partition(|copy| copy.state == CopyState::Unknown);
    // In the order in which they were given.
    for exit in open.iter().filter(|exit| !ctx.lanes.is_running(&exit.id)) {
        start_exit(ctx, exit);
    }
    if !unknown.is_empty() && !is_feed_ready {
        read_when_due(ctx, account).await;
    }
    for exit in &unknown {
        if let Err(error) = search_given_up(ctx, exit).await {
            tracing::error!(copy = exit.id, %error, "the orders of an exit were not looked for");
        }
        settle_when_due(ctx, exit);
    }
    if let Err(error) = search_settled(ctx, account).await {
        tracing::error!(account = account.0, %error, "late orders of exits were not looked for");
    }
    // One that was found just now may be open.
    if let Err(error) = follow_still_open(ctx, account, is_feed_ready).await {
        tracing::error!(account = account.0, %error, "open orders of exits were not looked at");
    }
    if let Err(error) = end_unseen(ctx, account).await {
        tracing::error!(account = account.0, %error, "an old alert was not looked at");
    }
}
