//! Answers of Cirrus that are only for showing: asked for beside, waited for only a
//! moment, and kept for a while.

use std::collections::HashMap;
use std::future::Future;
use std::hash::Hash;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use tokio::sync::watch;
use tokio::time::timeout;

/// Then an answer goes on without it. The next one may have it.
pub const LONGEST_WAIT: Duration = Duration::from_secs(1);
/// After this long, what was not known is asked for again.
const RETRY_AFTER: TimeDelta = TimeDelta::minutes(1);
/// Then all are forgotten, and asked for anew when they are needed.
const MOST_KEPT: usize = 5_000;

struct Entry<V> {
    asked_at: DateTime<Utc>,
    /// None until the answer is there. An answer without a value was a failure.
    answer: watch::Receiver<Option<Option<V>>>,
}

#[derive(Clone)]
pub struct Remembered<K, V> {
    entries: Arc<Mutex<HashMap<K, Entry<V>>>>,
    lasts: TimeDelta,
}

impl<K: Eq + Hash, V: Clone + Send + Sync + 'static> Remembered<K, V> {
    pub fn new(lasts: TimeDelta) -> Self {
        Remembered {
            entries: Arc::default(),
            lasts,
        }
    }

    fn entries(&self) -> MutexGuard<'_, HashMap<K, Entry<V>>> {
        self.entries.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// None when it is not known, or not yet. However many want it, it is asked for
    /// once.
    pub async fn get<F>(&self, key: K, now: DateTime<Utc>, ask: impl FnOnce() -> F) -> Option<V>
    where
        F: Future<Output = Option<V>> + Send + 'static,
    {
        let mut answer = self.asked(key, now, ask);
        let there = timeout(LONGEST_WAIT, answer.wait_for(Option::is_some)).await;
        let answer = there.ok()?.ok()?.clone();
        answer?
    }

    fn asked<F>(
        &self,
        key: K,
        now: DateTime<Utc>,
        ask: impl FnOnce() -> F,
    ) -> watch::Receiver<Option<Option<V>>>
    where
        F: Future<Output = Option<V>> + Send + 'static,
    {
        let mut entries = self.entries();
        if let Some(entry) = entries.get(&key).filter(|entry| self.counts(entry, now)) {
            return entry.answer.clone();
        }
        if entries.len() >= MOST_KEPT {
            entries.clear();
        }
        let (tell, answer) = watch::channel(None);
        let asked = ask();
        tokio::spawn(async move {
            // Nobody waits any more when this fails.
            let _ = tell.send(Some(asked.await));
        });
        let entry = Entry {
            asked_at: now,
            answer: answer.clone(),
        };
        entries.insert(key, entry);
        answer
    }

    fn counts(&self, entry: &Entry<V>, now: DateTime<Utc>) -> bool {
        let lasts = match &*entry.answer.borrow() {
            Some(Some(_)) => self.lasts,
            // Also one that broke off or never ends.
            Some(None) | None => RETRY_AFTER,
        };
        now - entry.asked_at < lasts
    }
}

#[cfg(test)]
mod tests {
    use std::future::{pending, ready};
    use std::time::Instant;

    use super::*;

    fn at(minute: i64) -> DateTime<Utc> {
        DateTime::UNIX_EPOCH + TimeDelta::minutes(minute)
    }

    #[tokio::test]
    async fn it_is_asked_once_until_it_is_old() {
        let names = Remembered::new(TimeDelta::days(1));
        assert_eq!(names.get("a", at(0), || ready(Some(1))).await, Some(1));
        assert_eq!(names.get("a", at(1439), || ready(Some(2))).await, Some(1));
        assert_eq!(names.get("a", at(1440), || ready(Some(2))).await, Some(2));
    }

    #[tokio::test]
    async fn a_failure_is_asked_again_soon() {
        let names = Remembered::new(TimeDelta::days(1));
        assert_eq!(names.get("a", at(0), || ready(None::<i32>)).await, None);
        assert_eq!(names.get("a", at(0), || ready(Some(1))).await, None);
        assert_eq!(names.get("a", at(1), || ready(Some(1))).await, Some(1));
    }

    #[tokio::test]
    async fn nobody_waits_long_for_it() {
        let names: Remembered<&str, i32> = Remembered::new(TimeDelta::days(1));
        let began = Instant::now();
        assert_eq!(names.get("a", at(0), pending).await, None);
        assert!(began.elapsed() < 3 * LONGEST_WAIT);
    }

    #[tokio::test]
    async fn very_many_do_not_fill_the_memory() {
        let names = Remembered::new(TimeDelta::days(1));
        for n in 0..=MOST_KEPT {
            names.get(n, at(0), || ready(Some(n))).await;
        }
        assert_eq!(names.entries().len(), 1);
    }
}
