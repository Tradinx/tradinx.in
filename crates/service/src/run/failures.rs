//! How often the task of a user has failed in a row.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use chrono::{DateTime, Utc};

use super::broken::why;
use super::user::copying_stopped;
use super::Ctx;

/// One failure can pass by itself. After so many the user is told.
const TELL_AFTER: u32 = 3;

/// Shared by the term, which counts, and the task, which says that it works.
#[derive(Clone, Default)]
pub struct Failures(Arc<Mutex<InARow>>);

#[derive(Clone, Copy, Default)]
struct InARow {
    count: u32,
    /// When the first of them was.
    since: Option<DateTime<Utc>>,
    /// The alert was saved after the last of them.
    is_saved: bool,
}

impl Failures {
    fn in_a_row(&self) -> MutexGuard<'_, InARow> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn one_more(&self, now: DateTime<Utc>) -> u32 {
        let mut row = self.in_a_row();
        *row = InARow {
            count: row.count.saturating_add(1),
            since: row.since.or(Some(now)),
            is_saved: false,
        };
        row.count
    }

    /// The alert was saved since the last failure. When it is not open any more, the
    /// user has marked it as done.
    pub fn is_saved(&self) -> bool {
        self.in_a_row().is_saved
    }

    pub fn are_over(&self) {
        *self.in_a_row() = InARow::default();
    }

    pub fn is_failing(&self) -> bool {
        self.in_a_row().count >= TELL_AFTER
    }

    /// When the first failure was, once they are so many that the user is told.
    pub fn failing_since(&self) -> Option<DateTime<Utc>> {
        let row = *self.in_a_row();
        row.since.filter(|_| row.count >= TELL_AFTER)
    }
}

/// Counts a failure, and tells the user when it does not pass. Nothing is read
/// for that, because what cannot be read may be the reason. The alert is saved
/// again with each further failure, so it is there whatever happened to it. It says
/// when the first failure was, and a new service knows only that: what was missed
/// before midnight is in no order book of today.
pub async fn has_failed(ctx: &Ctx) {
    let failed = ctx.failures.one_more(ctx.clock.now());
    if failed < TELL_AFTER {
        return;
    }
    let (ctx, alert) = (ctx.clone(), copying_stopped());
    let since = ctx.failures.failing_since();
    let tell = tokio::spawn(async move {
        let is_saved = if failed == TELL_AFTER {
            ctx.raise_since(alert, since).await
        } else {
            let raise = ctx.store.raise_alert_since(&ctx.user, &alert, since);
            let raised = raise.await;
            if let Err(error) = &raised {
                tracing::error!(%error, "an alert was not saved");
            }
            raised.is_ok()
        };
        ctx.failures.in_a_row().is_saved = is_saved;
    });
    if let Err(error) = tell.await {
        tracing::error!(
            why = why(&error),
            "the user was not told that copying has stopped"
        );
    }
}
