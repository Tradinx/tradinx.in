//! One term of the lease, with a task for each user.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::again::Restarts;
use super::broken::why;
use super::failures::{has_failed, Failures};
use super::removed::Removed;
use super::shown::{Now, Shown};
use super::user::{Request, Source, UserLoop};
use super::{Ctx, Parts};

/// Requests of a user that wait.
const REQUESTS: usize = 8;

pub struct Term {
    pub parts: Parts,
    source: Source,
    pub stop: CancellationToken,
    /// The way to the task of each user that runs now.
    users: Mutex<BTreeMap<String, mpsc::Sender<Request>>>,
    /// Of each user whose task was started.
    failures: Mutex<Vec<Failures>>,
    /// What each of them could not turn off.
    removed: Mutex<BTreeMap<String, Removed>>,
    /// What each of them knows, to be shown.
    shown: Mutex<BTreeMap<String, Shown>>,
    tasks: TaskTracker,
}

impl Term {
    pub fn new(parts: Parts, source: Source) -> Arc<Term> {
        Arc::new(Term {
            parts,
            source,
            stop: CancellationToken::new(),
            users: Mutex::default(),
            failures: Mutex::default(),
            removed: Mutex::default(),
            shown: Mutex::default(),
            tasks: TaskTracker::new(),
        })
    }

    fn users(&self) -> MutexGuard<'_, BTreeMap<String, mpsc::Sender<Request>>> {
        self.users.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Starts the task of a user who has none.
    pub fn ensure(self: &Arc<Self>, user: &str) {
        let requests = {
            let mut users = self.users();
            if users.contains_key(user) || self.stop.is_cancelled() {
                return;
            }
            let (sender, requests) = mpsc::channel(REQUESTS);
            users.insert(user.to_string(), sender);
            requests
        };
        let (term, user) = (self.clone(), user.to_string());
        self.tasks
            .spawn(async move { term.keep_running(&user, requests).await });
    }

    pub fn to(&self, user: &str) -> Option<mpsc::Sender<Request>> {
        self.users().get(user).cloned()
    }

    fn failures(&self) -> MutexGuard<'_, Vec<Failures>> {
        self.failures.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn failing_users(&self) -> usize {
        let failures = self.failures();
        failures.iter().filter(|user| user.is_failing()).count()
    }

    fn removed(&self) -> MutexGuard<'_, BTreeMap<String, Removed>> {
        self.removed.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// True for a setup that counts as off and may still be saved as on.
    pub fn is_not_off(&self, user: &str, setup_id: &str) -> bool {
        let removed = self.removed();
        removed
            .get(user)
            .is_some_and(|row| row.is_not_off(setup_id))
    }

    pub fn shown(&self, user: &str) -> Option<Now> {
        let shown = self.shown.lock().unwrap_or_else(PoisonError::into_inner);
        shown.get(user).map(Shown::now)
    }

    /// However the task of a user ends, it starts again, and nobody else notices
    /// it. What the user's feed has said and what is under way is kept: there is
    /// one context for the whole term.
    async fn keep_running(&self, user: &str, requests: mpsc::Receiver<Request>) {
        let ctx = Ctx::for_user(&self.parts, user);
        self.failures().push(ctx.failures.clone());
        self.removed().insert(user.to_string(), ctx.removed.clone());
        self.shown
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(user.to_string(), ctx.shown.clone());
        let (mut restarts, mut requests) = (Restarts::new(&ctx.clock), requests);
        while !self.stop.is_cancelled() {
            let work = UserLoop::new(&ctx, &self.source, &self.stop);
            let ended = tokio::spawn(work.run(requests)).await;
            // Nobody follows what goes on until it runs again.
            ctx.shown.not_ready();
            if self.stop.is_cancelled() {
                return;
            }
            match ended {
                Ok(Ok(())) => tracing::error!("the task of a user has ended"),
                Ok(Err(error)) => tracing::error!(%error, "the task of a user has failed"),
                Err(error) => {
                    tracing::error!(why = why(&error), "the task of a user broke off");
                }
            }
            let (sender, next) = mpsc::channel(REQUESTS);
            self.users().insert(user.to_string(), sender);
            requests = next;
            has_failed(&ctx).await;
            if !restarts.wait(&self.stop).await {
                return;
            }
        }
    }

    /// Ends when the tasks of all users are over. Only after `stop`.
    pub async fn over(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }
}
