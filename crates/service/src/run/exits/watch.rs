//! Following the orders of one try until none of them can fill any more.

use std::time::Duration;

use tradinx_core::Copy;

use super::super::entries::feed::read_orders;
use super::super::entries::follow::{cancel, read_when_due};
use super::super::Ctx;
use super::count::{count_exit, Counted};
use super::position::LOOK_EVERY;
use super::progress::Progress;
use crate::store::StoreError;

/// An exit that has not filled by then is cancelled, and sent again.
const LONGEST_REST: Duration = Duration::from_secs(10);

/// Counts the orders until they are over. When they are not over for too long,
/// `progress.is_finished` is false.
pub async fn watch(ctx: &Ctx, copy_id: &str) -> Result<Counted, StoreError> {
    let began = ctx.clock.steady();
    loop {
        let counted = count_exit(ctx, copy_id).await?;
        let progress = &counted.progress;
        let passed = ctx.clock.steady().saturating_sub(began);
        if progress.is_finished || passed >= ctx.timings.lost {
            return Ok(counted);
        }
        if passed >= LONGEST_REST && !progress.open.is_empty() {
            let every = |_| ctx.timings.cancel_every;
            cancel_all(ctx, &counted.copy, progress, every).await;
        } else if passed >= ctx.timings.read_every {
            // The feed is faster, but it can be lost.
            read_when_due(ctx, &counted.copy.follower).await;
        }
        ctx.clock.pause(LOOK_EVERY).await;
    }
}

/// Not more often than `wait` says for so many cancels.
pub async fn cancel_all(
    ctx: &Ctx,
    copy: &Copy,
    progress: &Progress,
    wait: impl Fn(u32) -> Duration,
) {
    let now = ctx.clock.now();
    if ctx.known.cancel_now(&copy.id, now, wait).is_none() {
        return;
    }
    cancel(ctx, copy, &progress.open).await;
    if let Some(_reading) = ctx.known.read_alone(&copy.follower) {
        read_orders(ctx, &copy.follower).await;
    }
}
