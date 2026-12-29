//! Starting again what has broken off, with growing waits.

use std::future::Future;
use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::broken::why;
use crate::clock::Clock;

const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// What ran for this long has worked, and starts again without a long wait. It
/// is no shorter than the longest wait, so what breaks off now and then still
/// runs most of the time.
pub const LONG_RUN: Duration = LONGEST_WAIT;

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
            // A stop comes first, also when the wait is over too.
            biased;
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
            tracing::error!(what, why = why(&error), "a loop broke off");
            if !restarts.wait(&stop).await {
                return;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use chrono::Utc;

    use super::*;

    /// The waits get longer, up to a minute. After a long run the first one is
    /// short again.
    #[tokio::test]
    async fn waits_grow_until_something_has_run_for_long() {
        let time = Arc::new(AtomicU64::new(0));
        let (steady, paused) = (time.clone(), time.clone());
        let clock = Clock::new(
            Utc::now,
            move || Duration::from_secs(steady.load(Ordering::SeqCst)),
            move |wait| {
                paused.fetch_add(wait.as_secs(), Ordering::SeqCst);
                std::future::ready(())
            },
        );
        let (mut restarts, stop) = (Restarts::new(&clock), CancellationToken::new());
        let mut waited = Vec::new();
        for ran in [0, 0, 0, 0, 0, 0, 59, 60, 0] {
            let ended = time.fetch_add(ran, Ordering::SeqCst) + ran;
            assert!(restarts.wait(&stop).await);
            waited.push(time.load(Ordering::SeqCst) - ended);
        }
        assert_eq!(waited, [1, 2, 4, 8, 16, 32, 60, 1, 2]);

        stop.cancel();
        assert!(!restarts.wait(&stop).await);
    }
}
