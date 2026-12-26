//! Another running copy of the service, which can be killed.

use std::future::Future;
use std::sync::Arc;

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

    /// Nothing of it runs after this.
    pub fn kill(self) {
        drop(self);
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}
