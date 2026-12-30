//! A sold option waits until the bought one that covers it has ended. The lead places
//! both within a second, so this is the usual case.

use std::time::Duration;

use tradinx_core::{Copy, SkipReason};

use super::super::market::market_of;
use super::check::Checked;
use super::save::skip;
use super::send::{Ended, Sending};

/// It costs the follower time against the price of the lead, so it is short.
const LOOK_EVERY: Duration = Duration::from_millis(100);

impl Sending<'_> {
    /// Gives the entry back when nothing that belongs to it is on its way any more.
    /// One that may not be sent any more has ended, at the latest after the longest
    /// delay of its follower. Only this entry waits: call it for each on its own.
    pub(super) async fn wait_for_cover(&self, copy: Copy) -> Result<Copy, Ended> {
        let market = market_of(self.ctx, &copy.key.instrument).await;
        loop {
            let checked = match Checked::read(self.ctx, &copy, market.as_ref()).await {
                Ok(checked) => checked,
                Err(error) => {
                    tracing::error!(copy = copy.id, %error, "an entry was not checked");
                    return Err(Box::new(copy));
                }
            };
            let now = self.ctx.clock.now();
            if !checked.waits_for_cover(now) {
                return Ok(copy);
            }
            if let Err(reason) = checked.allows(self.filled_at, now, Duration::ZERO) {
                let reason = match reason {
                    // Only because of the wait.
                    SkipReason::TooLate => SkipReason::CoverMissed,
                    reason => reason,
                };
                return Err(Box::new(skip(self.ctx, &copy, reason).await));
            }
            self.ctx.clock.pause(LOOK_EVERY).await;
        }
    }
}
