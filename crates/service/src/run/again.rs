//! Starting again what has broken off, with growing waits.

use std::future::Future;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use crate::clock::Clock;

const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// What ran for this long starts again without a long wait.
const LONG_RUN: Duration = Duration::from_secs(5 * 60);

pub struct Restarts {
    clock: Clock,
    wait: Duration,
    began: Duration,
}

impl Restarts {
    pub fn new(clock: &Clock) -> Restarts {
        Restarts {
            clock: clock.clone(),
            wait: FIRST_WAIT,
            began: clock.steady(),
        }
    }

    /// Waits before the next start. False when nothing is to start any more.
    pub async fn wait(&mut self, stop: &CancellationToken) -> bool {
        if self.clock.steady().saturating_sub(self.began) >= LONG_RUN {
            self.wait = FIRST_WAIT;
        }
        tokio::select! {
            () = stop.cancelled() => return false,
            () = self.clock.pause(self.wait) => {}
        }
        self.wait = (self.wait * 2).min(LONGEST_WAIT);
        self.began = self.clock.steady();
        true
    }
}

/// Runs a loop beside everything else until it ends by itself, which it does
/// after `stop`. When it breaks off it starts again.
pub fn keep_running<F>(
    clock: &Clock,
    stop: &CancellationToken,
    what: String,
    work: impl Fn() -> F + Send + 'static,
) where
    F: Future<Output = ()> + Send + 'static,
{
    let (clock, stop) = (clock.clone(), stop.clone());
    tokio::spawn(async move {
        let mut restarts = Restarts::new(&clock);
        while let Err(error) = tokio::spawn(work()).await {
            tracing::error!(what, %error, "a loop broke off");
            if !restarts.wait(&stop).await {
                return;
            }
        }
    });
}
