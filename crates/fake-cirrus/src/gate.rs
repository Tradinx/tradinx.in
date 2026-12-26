use std::time::Duration;

use tokio::sync::watch;
use tokio::time::timeout;

/// Far longer than any request takes.
const LONGEST_WAIT: Duration = Duration::from_secs(20);

/// Holds an answer until the test opens it, so no test depends on timing.
#[derive(Clone, Debug, Default)]
pub struct Gate {
    reached: watch::Sender<bool>,
    opened: watch::Sender<bool>,
}

async fn until_set(flag: &watch::Sender<bool>) {
    // The sender is in hand, so this cannot fail.
    flag.subscribe().wait_for(|set| *set).await.ok();
}

impl Gate {
    pub fn new() -> Self {
        Gate::default()
    }

    /// Waits until the request is done and its answer is being held. Panics
    /// when that takes too long, so that a broken guard fails its test instead
    /// of stopping all of them.
    pub async fn reached(&self) {
        let reached = timeout(LONGEST_WAIT, until_set(&self.reached)).await;
        reached.expect("no request came to this gate, so nothing asked Cirrus");
    }

    /// Lets the held answer go.
    pub fn open(&self) {
        self.opened.send_replace(true);
    }

    pub(crate) async fn hold(&self) {
        self.reached.send_replace(true);
        until_set(&self.opened).await;
    }
}
