//! Renews the lease beside the work, as the service that runs does.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, Utc};
use tradinx::clock::Clock;
use tradinx::store::{Lease, Store, LEASE_RENEW_EVERY};

use crate::world::{Time, World};

#[derive(Clone)]
pub struct Keeper {
    /// It goes on when a test breaks the store of the service.
    store: Store,
    clock: crate::mongo::Clock,
    lease: Lease,
    /// When another copy of the service takes over.
    ends_at: Arc<Mutex<Option<DateTime<Utc>>>>,
}

impl Keeper {
    pub async fn new(world: &World, lease: &Lease) -> Keeper {
        Keeper {
            store: world.db.connect_apart().await,
            clock: world.db.clock.clone(),
            lease: lease.clone(),
            ends_at: Arc::default(),
        }
    }

    #[allow(dead_code)]
    pub fn lose_at(&self, at: DateTime<Utc>) {
        *self.ends_at.lock().unwrap() = Some(at);
    }

    /// Whoever waits lets the time pass, and then this happens.
    pub fn clock<F>(
        &self,
        time: &Time,
        before: &Clock,
        act: impl Fn() -> F + Send + Sync + 'static,
    ) -> Clock
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let (now, steady) = (before.clone(), before.clone());
        let (keeper, time, act) = (self.clone(), time.clone(), Arc::new(act));
        Clock::new(
            move || now.now(),
            move || steady.steady(),
            move |pause: Duration| {
                let first = pause.min(LEASE_RENEW_EVERY);
                time.pass_by(first);
                let (keeper, time, act) = (keeper.clone(), time.clone(), act.clone());
                async move {
                    keeper.renew().await;
                    keeper.pass(&time, pause - first).await;
                    act().await;
                }
            },
        )
    }

    pub async fn pass(&self, time: &Time, left: Duration) {
        let mut left = left;
        while !left.is_zero() {
            let part = left.min(LEASE_RENEW_EVERY);
            time.pass_by(part);
            self.renew().await;
            left -= part;
        }
    }

    async fn renew(&self) {
        let now = self.clock.now();
        let ends_at = *self.ends_at.lock().unwrap();
        if ends_at.is_none_or(|at| now < at) {
            self.store
                .take_lease(&self.lease.holder, now)
                .await
                .unwrap();
            return;
        }
        // Nothing happens when it was given up before.
        self.store.release_lease(&self.lease).await.unwrap();
        self.store.take_lease("B", now).await.unwrap();
    }
}
