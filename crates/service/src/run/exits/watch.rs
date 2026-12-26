//! Following the orders of one try until none of them can fill any more.

use std::time::Duration;

use tradinx_core::Copy;

use super::super::entries::feed::read_orders;
use super::super::entries::follow::{cancel, read_when_due};
use super::super::Ctx;
use super::count::count_exit;
use super::position::LOOK_EVERY;
use super::progress::{progress, Progress};
use crate::store::StoreError;

/// An exit that has not filled by then is cancelled, and sent again.
const LONGEST_REST: Duration = Duration::from_secs(10);

pub struct Watched {
    pub copy: Copy,
    pub progress: Progress,
}

/// Counts the orders until they are over. When they are not over for too long,
/// `progress.is_finished` is false.
pub async fn watch(ctx: &Ctx, copy_id: &str) -> Result<Watched, StoreError> {
    let began = ctx.clock.steady();
    loop {
        let copy = count_exit(ctx, copy_id).await?;
        let progress = progress(&copy, &ctx.known.orders(&copy.follower));
        let passed = ctx.clock.steady().saturating_sub(began);
        if progress.is_finished || passed >= ctx.timings.lost {
            return Ok(Watched { copy, progress });
        }
        if passed >= LONGEST_REST && !progress.open.is_empty() {
            cancel_all(ctx, &copy, &progress).await;
        } else if passed >= ctx.timings.read_every {
            // The feed is faster, but it can be lost.
            read_when_due(ctx, &copy.follower).await;
        }
        ctx.clock.pause(LOOK_EVERY).await;
    }
}

async fn cancel_all(ctx: &Ctx, copy: &Copy, progress: &Progress) {
    let every = |_| ctx.timings.cancel_every;
    let now = ctx.clock.now();
    if ctx.known.cancel_now(&copy.id, now, every).is_none() {
        return;
    }
    cancel(ctx, copy, &progress.open).await;
    if let Some(_reading) = ctx.known.read_alone(&copy.follower) {
        read_orders(ctx, &copy.follower).await;
    }
}
