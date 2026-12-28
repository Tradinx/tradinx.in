//! How often the task of a user has failed in a row.

use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Arc;

use super::user::copying_stopped;
use super::Ctx;

/// One failure can pass by itself. After so many the user is told.
const TELL_AFTER: u32 = 3;

/// Shared by the term, which counts, and the task, which says that it works.
#[derive(Clone, Default)]
pub struct Failures(Arc<AtomicU32>);

impl Failures {
    fn one_more(&self) -> u32 {
        self.0.fetch_add(1, Ordering::SeqCst).saturating_add(1)
    }

    pub fn are_over(&self) {
        self.0.store(0, Ordering::SeqCst);
    }

    pub fn is_failing(&self) -> bool {
        self.0.load(Ordering::SeqCst) >= TELL_AFTER
    }
}

/// Counts a failure, and tells the user when it does not pass. Nothing is read
/// for that, because what cannot be read may be the reason. The alert is saved
/// again with each further failure, so it is there whatever happened to it.
pub async fn has_failed(ctx: &Ctx) {
    let failed = ctx.failures.one_more();
    if failed < TELL_AFTER {
        return;
    }
    let (ctx, alert) = (ctx.clone(), copying_stopped());
    let tell = tokio::spawn(async move {
        if failed == TELL_AFTER {
            ctx.raise(alert).await;
        } else if let Err(error) = ctx.store.raise_alert(&ctx.user, &alert).await {
            tracing::error!(%error, "an alert was not saved");
        }
    });
    if let Err(error) = tell.await {
        tracing::error!(%error, "the user was not told that copying has stopped");
    }
}
