//! The time, and waiting for it to pass. Tests bring their own.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, SubsecRound, Utc};

type Pause = Pin<Box<dyn Future<Output = ()> + Send>>;

#[derive(Clone)]
pub struct Clock {
    now: Arc<dyn Fn() -> DateTime<Utc> + Send + Sync>,
    pause: Arc<dyn Fn(Duration) -> Pause + Send + Sync>,
}

impl Clock {
    /// The clock of this computer.
    pub fn real() -> Self {
        Clock::new(Utc::now, tokio::time::sleep)
    }

    pub fn new<P>(
        now: impl Fn() -> DateTime<Utc> + Send + Sync + 'static,
        pause: impl Fn(Duration) -> P + Send + Sync + 'static,
    ) -> Self
    where
        P: Future<Output = ()> + Send + 'static,
    {
        Clock {
            now: Arc::new(now),
            pause: Arc::new(move |time| Box::pin(pause(time))),
        }
    }

    /// In whole milliseconds, as the database keeps it. So a saved time is
    /// still the same time when it is read again.
    pub fn now(&self) -> DateTime<Utc> {
        (self.now)().trunc_subsecs(3)
    }

    pub async fn pause(&self, time: Duration) {
        (self.pause)(time).await;
    }
}
