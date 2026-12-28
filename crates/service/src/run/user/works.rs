//! When the task of a user counts as working again.

use super::super::again::LONG_RUN;
use super::state::UserLoop;
use crate::alerts::{AlertKind, Solved};

impl UserLoop {
    /// Called after everything was looked at. Some things are done only every
    /// half a minute, so the task has to go on for longer than that. Without the
    /// feed it has not done its work yet, unless there can be none.
    pub(super) async fn has_worked(&mut self) {
        let ran = self.ctx.clock.steady().saturating_sub(self.began);
        let is_working = ran >= LONG_RUN && (self.is_ready() || self.is_out);
        if self.is_told_to_work || !is_working {
            return;
        }
        self.ctx.failures.are_over();
        let solved = Solved {
            kinds: vec![AlertKind::CopyingStopped],
            account: None,
            key: None,
            setup_id: None,
            copy_id: None,
        };
        // An alert can be from before a restart, and it is not read here.
        match self.ctx.store.solve_alerts(&self.ctx.user, &solved).await {
            Ok(()) => self.is_told_to_work = true,
            Err(error) => tracing::error!(%error, "an alert was not closed"),
        }
    }
}
