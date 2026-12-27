//! The desk of the entry tests, with a feed that brings the orders and
//! positions of all followers whenever the code waits.

use std::future::pending;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::Semaphore;
use tokio::time::timeout;
use tradinx::alerts::{AlertKind, SavedAlert};
use tradinx::clock::Clock;
use tradinx::run::entries::{forget_all_positions, forget_positions, take_orders, take_positions};
use tradinx::run::exits::{follow_exits, run_copies};
use tradinx::run::{Ctx, Parts};
use tradinx::store::{Lease, Store};
use tradinx_cirrus::ExitOrder;
use tradinx_core::{Copy, CopyKind, CopyState, OrderState, Secret, Setup, Side};
use tradinx_fake_cirrus::{Behaviour, FakeCirrus, FakeOrder, Recorded};

use crate::desk::*;
use crate::world::USER;

/// Far longer than any test works.
const LONGEST_WAIT: Duration = Duration::from_secs(60);
const HOLDER: &str = "A";
const EXIT_PATH: &str = "/v1/positions/exit";

type Act = Box<dyn FnOnce(&FakeCirrus) + Send>;

/// What happens each time the code waits.
struct Feed {
    ctx: Mutex<Option<Ctx>>,
    fake: Arc<FakeCirrus>,
    store: Store,
    clock: crate::mongo::Clock,
    followers: Vec<String>,
    /// The feed brings nothing.
    is_silent: AtomicBool,
    /// Each with the time at which it happens.
    acts: Mutex<Vec<(chrono::DateTime<chrono::Utc>, Act)>>,
    lease: Lease,
    /// When another copy of the service takes over.
    lease_ends_at: Mutex<Option<chrono::DateTime<chrono::Utc>>>,
    /// Who waits first after so many requests to exit is held.
    hold: Mutex<Option<(usize, Held)>>,
}

/// Somebody who waits, until the test lets them go.
#[derive(Clone)]
pub struct Held {
    reached: Arc<Semaphore>,
    let_go: Arc<Semaphore>,
}

impl Held {
    pub async fn reached(&self) {
        in_time(self.reached.acquire()).await.unwrap().forget();
    }

    pub fn let_go(&self) {
        self.let_go.add_permits(1);
    }
}

impl Feed {
    async fn hold(&self) {
        let requests = self.fake.requests();
        let exits = requests.iter().filter(|row| row.path == EXIT_PATH);
        let requests = exits.count();
        let held = {
            let mut hold = self.hold.lock().unwrap();
            hold.take_if(|(after, _)| requests >= *after)
        };
        if let Some((_, held)) = held {
            held.reached.add_permits(1);
            held.let_go.acquire().await.unwrap().forget();
        }
    }

    async fn bring(&self) {
        let now = self.clock.now();
        let due: Vec<Act> = {
            let mut acts = self.acts.lock().unwrap();
            let (due, later) = acts.drain(..).partition(|(at, _)| *at <= now);
            *acts = later;
            due.into_iter().map(|(_, act)| act).collect()
        };
        due.into_iter().for_each(|act| act(&self.fake));
        self.renew_lease(now).await;
        self.tell().await;
    }

    async fn renew_lease(&self, now: chrono::DateTime<chrono::Utc>) {
        let ends_at = *self.lease_ends_at.lock().unwrap();
        if ends_at.is_none_or(|at| now < at) {
            self.store.take_lease(HOLDER, now).await.unwrap();
            return;
        }
        // Nothing happens when it was given up before.
        self.store.release_lease(&self.lease).await.unwrap();
        self.store.take_lease("B", now).await.unwrap();
    }

    fn lose(&self) {
        self.is_silent.store(true, Ordering::SeqCst);
        if let Some(ctx) = self.ctx.lock().unwrap().as_ref() {
            forget_all_positions(ctx);
        }
    }

    async fn tell(&self) {
        let ctx = self.ctx.lock().unwrap().clone();
        if let Some(ctx) = ctx.filter(|_| !self.is_silent.load(Ordering::SeqCst)) {
            self.tell_to(&ctx).await;
        }
    }

    async fn tell_to(&self, ctx: &Ctx) {
        for name in &self.followers {
            let orders: Vec<_> = serde_json::from_str(&self.fake.order_rows(name)).unwrap();
            let rows: Vec<_> = serde_json::from_str(&self.fake.position_rows(name)).unwrap();
            take_positions(ctx, &account(name), &rows);
            take_orders(ctx, &account(name), &orders, true).await;
        }
    }
}

pub struct Room {
    pub desk: Desk,
    feed: Arc<Feed>,
    /// Whether the service that runs now has stopped. Each start gets its own,
    /// so one that has stopped never goes on beside the next.
    is_stopped: Arc<AtomicBool>,
}

/// Whoever waits brings the feed, and never goes on once this service has
/// stopped.
fn waits_with(desk: &mut Desk, feed: &Arc<Feed>) -> Arc<AtomicBool> {
    let is_stopped = Arc::new(AtomicBool::new(false));
    let (feed, stopped) = (feed.clone(), is_stopped.clone());
    desk.on_pause(move || {
        let (feed, stopped) = (feed.clone(), stopped.clone());
        async move {
            if stopped.load(Ordering::SeqCst) {
                pending::<()>().await;
            }
            feed.hold().await;
            feed.bring().await;
        }
    });
    is_stopped
}

impl Room {
    /// `name` must be different in each test.
    pub async fn new(name: &str, followers: &[&str]) -> Room {
        Room::with(name, setup(followers)).await
    }

    pub async fn with(name: &str, setup: Setup) -> Room {
        Room::starting(name, setup, 0).await
    }

    /// The lead holds `lead_units` from before.
    pub async fn starting(name: &str, setup: Setup, lead_units: i64) -> Room {
        let followers = setup.followers.iter().map(|row| row.account.0.clone());
        let followers = followers.collect();
        let mut desk = Desk::starting(&format!("exits_{name}"), setup, lead_units).await;
        let feed = Arc::new(Feed {
            ctx: Mutex::default(),
            fake: desk.world.fake.clone(),
            // The feed goes on when a test breaks the store of the service.
            store: desk.world.db.connect_apart().await,
            lease: desk.lease.clone(),
            lease_ends_at: Mutex::default(),
            clock: desk.world.db.clock.clone(),
            followers,
            is_silent: AtomicBool::new(false),
            acts: Mutex::default(),
            hold: Mutex::default(),
        });
        let is_stopped = waits_with(&mut desk, &feed);
        *feed.ctx.lock().unwrap() = Some(desk.ctx.clone());
        Room {
            desk,
            feed,
            is_stopped,
        }
    }

    /// The followers of `name` hold `units` that the lead has bought.
    pub async fn holding(name: &str, followers: &[&str], units: i64) -> Room {
        let room = Room::new(name, followers).await;
        room.open(units).await;
        room
    }

    /// The lead buys, and the entries fill.
    pub async fn open(&self, units: i64) {
        self.desk.sent(units).await;
        self.tell().await;
        assert_eq!(self.desk.waiting().await, 0, "every entry has ended");
        self.tell().await;
    }

    pub fn fake(&self) -> &FakeCirrus {
        self.desk.fake()
    }

    /// The feed brings all orders and positions.
    pub async fn tell(&self) {
        self.feed.tell().await;
    }

    /// The same while the store of the service fails.
    pub async fn tell_apart(&self) {
        let parts = Parts {
            store: self.desk.world.db.connect_apart().await,
            ..self.desk.parts.clone()
        };
        self.feed.tell_to(&Ctx::for_user(&parts, USER)).await;
    }

    /// The feed is connected, and nothing of these accounts comes.
    pub fn silence_feed(&self) {
        self.feed.is_silent.store(true, Ordering::SeqCst);
    }

    /// There is no connection any more.
    pub fn lose_feed(&self) {
        self.feed.lose();
    }

    /// The feed says that it does not know this account any more.
    pub fn lose_account(&self, name: &str) {
        self.silence_feed();
        forget_positions(&self.desk.ctx, &account(name));
    }

    pub fn lose_feed_after(&self, seconds: i64) {
        let feed = self.feed.clone();
        self.after(seconds, move |_| feed.lose());
    }

    /// Another copy of the service takes over when so many seconds have passed.
    pub fn lose_lease_after(&self, seconds: i64) {
        let at = self.feed.clock.now() + chrono::TimeDelta::seconds(seconds);
        *self.feed.lease_ends_at.lock().unwrap() = Some(at);
    }

    /// Whoever waits from now on never goes on.
    pub fn stop_service(&self) {
        self.is_stopped.store(true, Ordering::SeqCst);
    }

    /// Nothing of the feed is remembered, and nothing runs.
    pub fn restart(&mut self) {
        self.stop_service();
        self.is_stopped = waits_with(&mut self.desk, &self.feed);
        self.desk.restart();
        *self.feed.ctx.lock().unwrap() = Some(self.desk.ctx.clone());
    }

    /// The service was started again with another clock.
    pub fn change_clock(&mut self, change: impl FnOnce(Clock) -> Clock) {
        self.restart();
        self.desk.parts.clock = change(self.desk.parts.clock.clone());
        self.desk.restart();
        *self.feed.ctx.lock().unwrap() = Some(self.desk.ctx.clone());
    }

    /// This happens when so many seconds have passed.
    pub fn after(&self, seconds: i64, act: impl FnOnce(&FakeCirrus) + Send + 'static) {
        let at = self.feed.clock.now() + chrono::TimeDelta::seconds(seconds);
        self.feed.acts.lock().unwrap().push((at, Box::new(act)));
    }

    /// Whoever waits first after the next request to exit goes on only when the
    /// test says so.
    pub fn hold_after_next_exit(&self) -> Held {
        let held = Held {
            reached: Arc::new(Semaphore::new(0)),
            let_go: Arc::new(Semaphore::new(0)),
        };
        let next = self.exits().len() + 1;
        *self.feed.hold.lock().unwrap() = Some((next, held.clone()));
        held
    }

    /// Runs copies to their end.
    pub async fn run(&self, copies: &[Copy]) -> Vec<Copy> {
        self.desk.renew_lease().await;
        in_time(run_copies(&self.desk.ctx, copies)).await
    }

    /// The lead sells, and the copies of that run to their end.
    pub async fn sell(&self, number: &str, units: i64) -> Vec<Copy> {
        let copies = self.desk.lead(number, Side::Sell, units).await;
        self.run(&copies).await
    }

    /// Follows the exits of all followers until none is open.
    pub async fn follow_to_the_end(&self) {
        let ends = async {
            while !self.open_exits().await.is_empty() {
                self.follow().await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        in_time(ends).await;
    }

    pub async fn follow(&self) {
        self.desk.renew_lease().await;
        for name in &self.feed.followers {
            follow_exits(&self.desk.ctx, &account(name), true).await;
        }
    }

    /// Follows the exits until nobody wonders any more what became of this one.
    pub async fn follow_until_known(&self, copy_id: &str) -> Copy {
        let known = async {
            loop {
                let copy = self.desk.copy(copy_id).await;
                if copy.state != CopyState::Unknown {
                    return copy;
                }
                self.follow().await;
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        in_time(known).await
    }

    /// Waits for the end of an exit that runs, without following any.
    pub async fn ends_by_itself(&self, copy_id: &str) {
        let is_open = |copy: Copy| matches!(copy.state, CopyState::Pending | CopyState::Sent);
        let ends = async {
            while is_open(self.desk.copy(copy_id).await) {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        };
        in_time(ends).await;
    }

    /// Follows the exits for as long as something could still come of it.
    pub async fn follow_for(&self, rounds: u32) {
        for _ in 0..rounds {
            self.follow().await;
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub async fn open_exits(&self) -> Vec<Copy> {
        let open = self.desk.ctx.store.open_copies(USER).await.unwrap();
        let is_exit = |copy: &Copy| matches!(copy.kind, CopyKind::Exit { .. });
        open.into_iter().filter(is_exit).collect()
    }

    /// The requests that exit positions.
    pub fn exits(&self) -> Vec<Recorded> {
        self.desk.requests_to("POST", EXIT_PATH)
    }

    pub fn refreshes(&self) -> usize {
        let path = "/v1/portfolio/refresh";
        self.desk.requests_to("POST", path).len()
    }

    /// The units that exits of this app have sold in the account.
    pub fn sold(&self, follower: &str) -> i64 {
        let sells = self.sells(follower).into_iter();
        let own = sells.filter(|row| row.app.is_some());
        own.map(|row| row.filled).sum()
    }

    /// The one open alert of a kind.
    pub async fn text_of(&self, kind: AlertKind) -> String {
        let alerts = self.alerts().await;
        let mut texts = alerts.iter().filter(|row| row.alert.kind == kind);
        let text = texts.next().map(|row| row.alert.text.clone());
        assert!(texts.next().is_none(), "several alerts of {kind:?}");
        text.unwrap_or_else(|| panic!("no alert of {kind:?} in {alerts:?}"))
    }

    /// The orders of a follower that sell.
    pub fn sells(&self, follower: &str) -> Vec<FakeOrder> {
        let orders = self.desk.orders_of(follower).into_iter();
        orders.filter(|row| row.side == Side::Sell).collect()
    }

    pub fn position(&self, follower: &str) -> i64 {
        let product = key(INSTRUMENT).product;
        self.fake().position(follower, INSTRUMENT, product)
    }

    /// The user trades by hand, in the app of the broker.
    pub fn by_hand(&self, follower: &str, side: Side, units: i64) {
        let product = key(INSTRUMENT).product;
        self.fake()
            .lead_fill(follower, INSTRUMENT, product, side, units, PRICE);
    }

    /// This app exits something, and the copier does not know of it.
    pub async fn exit_unseen(&self, name: &str, units: i64) {
        let token = Secret::new(self.desk.world.newest_access());
        let order = ExitOrder {
            account: account("F1"),
            instrument_token: key(INSTRUMENT).instrument,
            product: key(INSTRUMENT).product,
            quantity: units,
        };
        let sent = client(self.fake()).exit(&token, name, &order).await;
        sent.unwrap();
    }

    /// The user has the account read from the broker.
    pub async fn refresh(&self, name: &str) {
        let token = Secret::new(self.desk.world.newest_access());
        let asked = client(self.fake()).refresh(&token, &account(name)).await;
        asked.unwrap();
    }

    pub async fn alerts(&self) -> Vec<SavedAlert> {
        self.desk.ctx.store.open_alerts(USER).await.unwrap()
    }

    pub async fn alert_kinds(&self) -> Vec<AlertKind> {
        let alerts = self.alerts().await;
        alerts.iter().map(|row| row.alert.kind).collect()
    }
}

/// F1 holds 75 units. Nobody knows what became of the entry for 75 more, whose
/// order has this tag. The lead holds 150.
pub async fn with_a_lost_entry(name: &str) -> (Room, String) {
    let room = Room::new(name, &["F1"]).await;
    let state = OrderState::Submitted;
    room.fake().script(Behaviour::UnknownSlice { state });
    let lost = room.desk.sent(75).await.remove(0);
    room.desk.follow_for(61).await;
    assert_eq!(room.desk.copy(&lost.id).await.state, CopyState::Unknown);
    let tag = room.desk.orders_of("F1")[0].order_tag.clone();
    let more = room.desk.lead("2", Side::Buy, 75).await;
    room.desk.send(&more).await;
    room.tell().await;
    assert_eq!(room.desk.held("F1").await, 75);
    (room, tag)
}

pub async fn in_time<T>(work: impl std::future::Future<Output = T>) -> T {
    let done = timeout(LONGEST_WAIT, work).await;
    done.expect("the work never ended")
}

/// The numbers at the end of the keys.
pub fn attempts(requests: &[Recorded]) -> Vec<String> {
    let end = |request: &Recorded| {
        let key = request.idempotency_key.clone().unwrap();
        key[key.rfind('-').unwrap() + 1..].to_string()
    };
    requests.iter().map(end).collect()
}

/// The units that a request asks for.
pub fn asked_units(requests: &[Recorded]) -> Vec<i64> {
    let units = |request: &Recorded| {
        let body: serde_json::Value = serde_json::from_str(&request.body).unwrap();
        body["quantity"].as_i64().unwrap()
    };
    requests.iter().map(units).collect()
}

/// State, units and filled units.
pub fn end(copy: &Copy) -> (CopyState, i64, i64) {
    (copy.state, copy.units, copy.filled_units)
}
