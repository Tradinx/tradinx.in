//! What to do when Cirrus refuses a login. It can be wrong, so a refusal alone
//! never ends the feed: only the source of the tokens knows that the access is
//! gone.

use std::time::Duration;

use tokio::time::Instant;
use tradinx_core::Secret;

/// Refusals of one token in a row, since it last worked.
#[derive(Default)]
pub struct Refusals {
    token: Option<Secret>,
    count: u32,
    /// When another token was asked for, by any refusal.
    renewed_at: Option<Instant>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Advice {
    /// Try the same token once more after a short wait.
    TryAgain,
    /// Ask for another token.
    Renew,
    /// Go on with the usual waits.
    Wait,
}

impl Refusals {
    /// A connection worked.
    pub fn start_again(&mut self) {
        self.count = 0;
    }

    pub fn refused(&mut self, token: &Secret, now: Instant, renew_every: Duration) -> Advice {
        if self.token.as_ref() != Some(token) {
            (self.token, self.count) = (Some(token.clone()), 0);
        }
        self.count = self.count.saturating_add(1);
        if self.count == 1 {
            return Advice::TryAgain;
        }
        let since = self.renewed_at.map(|at| now.duration_since(at));
        if since.is_some_and(|since| since < renew_every) {
            return Advice::Wait;
        }
        self.renewed_at = Some(now);
        Advice::Renew
    }
}
