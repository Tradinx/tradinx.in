//! A stand-in for the public Cirrus API, for tests only. It listens on a random
//! port of this machine and follows the rules of the real API that the copier
//! relies on. All its state is in one `World`.

mod calendar;
mod control;
mod exit;
mod feed;
mod gate;
mod model;
mod number;
mod oauth;
mod orders;
mod place;
mod positions;
mod reply;
mod routes;
mod rows;
mod script;
mod server;
mod socket;
mod stream;
mod world;

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use rust_decimal::Decimal;
use tokio::sync::Mutex as AsyncMutex;
use tradinx_core::{Product, Side};
use url::Url;

pub use gate::Gate;
pub use model::{FakeAccount, FakeInstrument, FakeOrder, Recorded, Settlement, Split};
pub use script::Behaviour;
use server::Server;
pub use stream::Sent;
pub use world::BrokerClock;
use world::World;

type Shared = Arc<Mutex<World>>;

fn lock(shared: &Shared) -> MutexGuard<'_, World> {
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

pub struct FakeCirrus {
    url: Url,
    world: Shared,
    server: AsyncMutex<Server>,
}

impl FakeCirrus {
    /// Starts with no user, account or instrument.
    pub async fn start() -> Self {
        let world = Shared::default();
        let router = |url| routes::router(world.clone(), url);
        let (url, server) = Server::start(router).await;
        FakeCirrus {
            url,
            world,
            server: AsyncMutex::new(server),
        }
    }

    /// Refuses new connections, and breaks those that wait for an answer. Open
    /// streams stay: `DropStream` ends them.
    pub async fn close(&self) {
        self.server.lock().await.close().await;
    }

    /// Takes connections again after `close`.
    pub async fn open_again(&self) {
        self.server.lock().await.open_again().await;
    }

    /// The one app that may log users in.
    pub fn add_app(&self, client_id: &str, client_secret: &str, redirect_uri: &str) {
        self.world().add_app(client_id, client_secret, redirect_uri);
    }

    /// What happens when this user approves on the login page: the address the
    /// browser goes to, with the code. Panics when the page would show an error.
    pub fn approve(&self, user: &str, login: &Url) -> Url {
        self.world().approve(user, login, None)
    }

    /// The same for a user who allows less than was asked for.
    pub fn approve_only(&self, user: &str, login: &Url, scope: &str) -> Url {
        self.world().approve(user, login, Some(scope))
    }

    /// From now on a real browser that comes to the login page is this user.
    pub fn is_visited_by(&self, user: &str) {
        self.world().oauth.visitor = Some(user.into());
    }

    /// The user ends the connection to the app.
    pub fn disconnect(&self, user: &str) {
        self.world().disconnect(user);
    }

    /// Every code and token that a login or a refresh ever gave.
    pub fn issued(&self) -> Vec<String> {
        self.world().oauth.issued.clone()
    }

    pub fn url(&self) -> Url {
        self.url.clone()
    }

    fn world(&self) -> MutexGuard<'_, World> {
        lock(&self.world)
    }

    /// Changes something at the broker, and tells the streams.
    fn change<T>(&self, change: impl FnOnce(&mut World) -> T) -> T {
        let mut world = self.world();
        let result = change(&mut world);
        world.publish();
        result
    }

    /// Lets this made-up access token sign in as the user. A user is a name
    /// with any number of tokens; accounts, orders and keys belong to the name.
    pub fn add_token(&self, user: &str, token: &str) {
        self.world().add_token(user, token);
    }

    /// This token stops working, and the streams it opened end.
    pub fn revoke_token(&self, token: &str) {
        self.world().revoke(token);
    }

    /// From now on Cirrus takes no call any more once it has refused too many.
    pub fn count_refused_calls(&self) {
        self.world().counts_refused_calls = true;
    }

    /// How many calls were refused so far because of their login. A stream that was
    /// closed for it is one.
    pub fn refused_calls(&self) -> usize {
        self.world().refused_calls
    }

    /// Adds an account of that user, or replaces the one with the same ID.
    pub fn add_account(&self, user: &str, account: FakeAccount) {
        self.world().add_account(user, account);
    }

    /// Panics when the tick size is not above 0.
    pub fn add_instrument(&self, instrument: FakeInstrument) {
        // Before the lock, as in `script`.
        instrument.check();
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
        let mut world = self.world();
        let id = world.lead_fill(account, instrument, product, side, quantity, price);
        world.publish();
        id
    }

    /// What happens to a later request. See `Behaviour`.
    pub fn script(&self, behaviour: Behaviour) {
        // Before the lock: a test that scripts what cannot be panics here.
        behaviour.check();
        self.world().script(behaviour);
    }

    /// Drops the behaviours that no request has used yet.
    pub fn clear_script(&self) {
        self.world().script.clear();
    }

    /// Settles an order that an `UnknownSlice` left open.
    pub fn settle(&self, order_tag: &str, settlement: Settlement) {
        self.change(|world| world.settle(order_tag, settlement));
    }

    /// The broker rejects a working order after it had accepted it.
    pub fn reject(&self, order_tag: &str) {
        self.change(|world| world.reject(order_tag));
    }

    /// Fills up to this many more units of a working order.
    pub fn fill(&self, order_tag: &str, units: i64) {
        self.change(|world| world.fill_later(order_tag, units));
    }

    /// The next lookups of this order answer 404.
    pub fn hide_from_lookup(&self, order_tag: &str, misses: u32) {
        self.world().hide(order_tag, misses);
    }

    /// Time passes for codes, tokens and keys. An answer is remembered under
    /// its key for 24 hours.
    pub fn pass_time(&self, time: Duration) {
        self.world().pass_time(time);
    }

    /// Forgets every idempotency key, as Cirrus does within minutes for a
    /// request that died.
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
