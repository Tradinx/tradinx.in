//! One term of the lease, with a task for each user.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

use super::user::{Request, Source, UserLoop};
use super::{Ctx, Parts};

/// Requests of a user that wait.
const REQUESTS: usize = 8;
const FIRST_WAIT: Duration = Duration::from_secs(1);
const LONGEST_WAIT: Duration = Duration::from_secs(60);
/// A task that ran for this long starts again without a long wait.
const LONG_RUN: Duration = Duration::from_secs(5 * 60);

pub struct Term {
    pub parts: Parts,
    source: Source,
    pub stop: CancellationToken,
    /// The way to the task of each user that runs now.
    users: Mutex<BTreeMap<String, mpsc::Sender<Request>>>,
    tasks: TaskTracker,
}

impl Term {
    pub fn new(parts: Parts, source: Source) -> Arc<Term> {
        Arc::new(Term {
            parts,
            source,
            stop: CancellationToken::new(),
            users: Mutex::default(),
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

    /// However the task of a user ends, it starts again, and nobody else notices
    /// it. What the user's feed has said and what is under way is kept: there is
    /// one context for the whole term.
    async fn keep_running(&self, user: &str, requests: mpsc::Receiver<Request>) {
        let ctx = Ctx::for_user(&self.parts, user);
        let (mut wait, mut requests) = (FIRST_WAIT, requests);
        while !self.stop.is_cancelled() {
            let began = ctx.clock.steady();
            let work = UserLoop::new(&ctx, &self.source, &self.stop);
            let ended = tokio::spawn(work.run(requests)).await;
            if self.stop.is_cancelled() {
                return;
            }
            match ended {
                Ok(Ok(())) => tracing::error!("the task of a user has ended"),
                Ok(Err(error)) => tracing::error!(%error, "the task of a user has failed"),
                Err(error) => tracing::error!(%error, "the task of a user broke off"),
            }
            if ctx.clock.steady().saturating_sub(began) >= LONG_RUN {
                wait = FIRST_WAIT;
            }
            let (sender, next) = mpsc::channel(REQUESTS);
            self.users().insert(user.to_string(), sender);
            requests = next;
            tokio::select! {
                () = self.stop.cancelled() => return,
                () = ctx.clock.pause(wait) => {}
            }
            wait = (wait * 2).min(LONGEST_WAIT);
        }
    }

    /// Ends when the tasks of all users are over. Only after `stop`.
    pub async fn over(&self) {
        self.tasks.close();
        self.tasks.wait().await;
    }
}
