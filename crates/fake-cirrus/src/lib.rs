//! A stand-in for the public Cirrus API, for tests only. It listens on a random
//! port of this machine and follows the rules of the real API that the copier
//! relies on. All its state is in one `World`.

mod exit;
mod model;
mod number;
mod orders;
mod place;
mod reply;
mod routes;
mod script;
mod server;
mod world;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use rust_decimal::Decimal;
use tokio::task::JoinHandle;
use tradinx_core::{Product, Side};
use url::Url;

pub use model::{FakeAccount, FakeInstrument, FakeOrder, Recorded};
pub use script::Behaviour;
use world::World;

type Shared = Arc<Mutex<World>>;

fn lock(shared: &Shared) -> MutexGuard<'_, World> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct FakeCirrus {
    url: Url,
    world: Shared,
    server: JoinHandle<()>,
}

impl Drop for FakeCirrus {
    fn drop(&mut self) {
        self.server.abort();
    }
}

impl FakeCirrus {
    /// Starts with no user, account or instrument.
    pub async fn start() -> Self {
        let world = Shared::default();
        let (url, server) = server::start(routes::router(world.clone())).await;
        FakeCirrus { url, world, server }
    }

    pub fn url(&self) -> Url {
        self.url.clone()
    }

    fn world(&self) -> MutexGuard<'_, World> {
        lock(&self.world)
    }

    /// A user known by this made-up access token.
    pub fn add_user(&self, token: &str) {
        self.world().add_user(token);
    }

    /// Adds an account of that user, or replaces the one with the same ID.
    pub fn add_account(&self, token: &str, account: FakeAccount) {
        self.world().add_account(token, account);
    }

    pub fn add_instrument(&self, instrument: FakeInstrument) {
        self.world().add_instrument(instrument);
    }

    /// An order placed outside the API, for example in the broker's own app,
    /// that filled at once. Returns its broker order ID.
    pub fn lead_fill(
        &self,
        account: &str,
        instrument: &str,
        product: Product,
        side: Side,
        quantity: i64,
        price: Decimal,
    ) -> String {
        self.world()
            .lead_fill(account, instrument, product, side, quantity, price)
    }

    /// What happens to a later request. See `Behaviour`.
    pub fn script(&self, behaviour: Behaviour) {
        self.world().script(behaviour);
    }

    /// Forgets every idempotency key, as Cirrus does in time.
    pub fn forget_keys(&self) {
        self.world().forget_keys();
    }

    pub fn requests(&self) -> Vec<Recorded> {
        self.world().requests.clone()
    }

    /// Every order the broker has.
    pub fn orders(&self) -> Vec<FakeOrder> {
        self.world().orders.clone()
    }

    /// How many orders reached the broker through the API, counted per slice.
    pub fn placed(&self) -> u64 {
        self.world().placed
    }

    /// The net position: positive long, negative short.
    pub fn position(&self, account: &str, instrument: &str, product: Product) -> i64 {
        self.world().position(account, instrument, product)
    }
}
