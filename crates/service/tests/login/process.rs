//! Another running copy of the service, which can be killed.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use tokio::runtime::{Builder, Runtime};
use tokio::task::JoinHandle;
use tradinx::clock::Clock;
use tradinx::store::Store;
use tradinx::tokens::{TokenError, Tokens};
use tradinx_core::Secret;

use crate::world::{tokens, World};

pub struct Process {
    runtime: Option<Runtime>,
    tokens: Tokens,
}

impl Process {
    pub async fn start(world: &World, clock: Clock) -> Process {
        let db = Arc::clone(&world.db);
        Self::with_store(world, clock, async move { db.connect_again().await }).await
    }

    /// Like `start`, but forced database failures do not reach it.
    pub async fn start_apart(world: &World, clock: Clock) -> Process {
        let db = Arc::clone(&world.db);
        Self::with_store(world, clock, async move { db.connect_apart().await }).await
    }

    async fn with_store(
        world: &World,
        clock: Clock,
        store: impl Future<Output = Store> + Send + 'static,
    ) -> Process {
        let runtime = Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let cirrus = world.fake.url();
        let start = async move { tokens(store.await, cirrus, clock) };
        Process {
            tokens: runtime.spawn(start).await.unwrap(),
            runtime: Some(runtime),
        }
    }

    pub fn get(&self, user: &'static str) -> JoinHandle<Result<Secret, TokenError>> {
        let tokens = self.tokens.clone();
        let runtime = self.runtime.as_ref().unwrap();
        runtime.spawn(async move { tokens.get(user).await })
    }

    pub fn renew(
        &self,
        user: &'static str,
        refused: &str,
    ) -> JoinHandle<Result<Secret, TokenError>> {
        let (tokens, refused) = (self.tokens.clone(), Secret::new(refused));
        let runtime = self.runtime.as_ref().unwrap();
        runtime.spawn(async move { tokens.renew(user, &refused).await })
    }

    /// Nothing of it runs after this.
    pub async fn kill(mut self) {
        let runtime = self.runtime.take().unwrap();
        let stop = move || runtime.shutdown_timeout(Duration::from_secs(10));
        tokio::task::spawn_blocking(stop).await.unwrap();
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}
