//! One user whose followers copy the lead L1, from a fill to its copies.

use std::collections::{BTreeMap, BTreeSet};
use std::future::Future;
use std::pin::pin;
use std::task::{Context, Waker};
use std::time::{Duration, Instant};

use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tradinx::alerts::AlertKind;
use tradinx::run::entries::{follow_entries, send_entries, take_orders};
use tradinx::run::{Ctx, Gate, Notice, Parts, Timings};
use tradinx::store::{Lease, Saved, StoreError};
use tradinx_cirrus::{Cirrus, OrderData, Timeouts};
use tradinx_core::{
    on_lead_order, AccountId, Book, Conditions, Copy, CopyState, Follower, InstrumentId, LeadOrder,
    OrderState, PositionKey, Product, Secret, Seen, Segment, Setup, SetupState, Side, Size, Step,
};
use tradinx_fake_cirrus::{FakeAccount, FakeCirrus, FakeInstrument, FakeOrder, Recorded};

use crate::keeper::Keeper;
use crate::world::{World, USER};

pub const INSTRUMENT: &str = "I1";
/// Traded on MCX.
pub const COPPER: &str = "M1";
/// An instrument with lots of 50.
pub const SMALL: &str = "S1";
pub const LOT: i64 = 75;
pub const TICK: Decimal = dec!(0.05);
/// The lead pays 100, and a follower at most 1 percent more.
pub const PRICE: Decimal = dec!(100);
pub const LIMIT: Decimal = dec!(101);
const HOLDER: &str = "A";
/// A step that is not saved by then never is.
const LONGEST_STEP: Duration = Duration::from_secs(30);

pub struct Desk {
    pub world: World,
    pub parts: Parts,
    pub ctx: Ctx,
    pub notices: UnboundedReceiver<Notice>,
    pub lease: Lease,
    pub keeper: Keeper,
}

pub fn account(name: &str) -> AccountId {
    AccountId(name.into())
}

pub fn key(instrument: &str) -> PositionKey {
    PositionKey {
        instrument: InstrumentId(instrument.into()),
        product: Product::Mis,
    }
}

pub fn follower(name: &str, size: Size) -> Follower {
    Follower {
        max_lots: Some(20),
        daily_loss: Some(dec!(10000)),
        max_delay_secs: Some(10),
        max_gap_pct: Some(dec!(1)),
        ..Follower::new(account(name), size)
    }
}

/// `setup` with followers that copy one to one.
pub fn setup(followers: &[&str]) -> Setup {
    let follower = |name: &&str| follower(name, Size::Multiplier(dec!(1)));
    Setup {
        id: "S1".into(),
        user: USER.into(),
        lead: account("L1"),
        followers: followers.iter().map(follower).collect(),
        state: SetupState::On,
        combine_ms: None,
    }
}

/// An order of the lead that has filled `filled` units at `PRICE`.
pub fn lead_order(number: &str, side: Side, filled: i64) -> LeadOrder {
    LeadOrder {
        order_id: Some(format!("20270115-{number}")),
        key: key(INSTRUMENT),
        side,
        state: OrderState::Filled,
        filled_units: filled,
        average_price: Some(PRICE),
        broker_updated_at: None,
        lot_size: LOT,
        segment: Some(Segment::Options),
        client_tag: None,
        partner_client_id: None,
    }
}

pub fn client(fake: &FakeCirrus) -> Cirrus {
    let timeouts = Timeouts {
        connect: Duration::from_secs(2),
        total: Duration::from_secs(10),
    };
    let http = tradinx_cirrus::http_client(timeouts).unwrap();
    Cirrus::new(fake.url(), http)
}

impl Desk {
    /// `name` must be different in each test.
    pub async fn new(name: &str, followers: &[&str]) -> Desk {
        Desk::with(name, setup(followers)).await
    }

    pub async fn with(name: &str, setup: Setup) -> Desk {
        Desk::starting(name, setup, 0).await
    }

    /// The lead holds `lead_units` from before.
    pub async fn starting(name: &str, setup: Setup, lead_units: i64) -> Desk {
        let world = World::new(&format!("desk_{name}")).await;
        world.logged_in(USER).await;
        let fake = &world.fake;
        let clock = world.db.clock.clone();
        fake.use_clock(move || clock.now());
        let followers = setup.followers.iter().map(|row| row.account.0.as_str());
        for name in ["L1"].into_iter().chain(followers) {
            fake.add_account(USER, FakeAccount::ready(name));
        }
        fake.add_instrument(FakeInstrument::new(INSTRUMENT, LOT, PRICE));
        fake.add_instrument(FakeInstrument::new(SMALL, 50, PRICE));
        fake.add_instrument(FakeInstrument {
            exchange: "MCX".into(),
            kind: Some("FUTCOM".into()),
            underlying_symbol: Some("COPPER".into()),
            expiry: Some("2027-01-29".into()),
            ..FakeInstrument::new(COPPER, LOT, PRICE)
        });
        let store = world.db.store.clone();
        let lease = world.db.lease().await;
        world.db.add_setup(&setup).await;
        let first = Book::begin("S1", &[], &[(key(INSTRUMENT), lead_units)]);
        let begun = store.create_book(&lease, USER, &setup, None, &first);
        begun.await.unwrap();
        let keeper = Keeper::new(&world, &lease).await;
        let (tell, notices) = unbounded_channel();
        let parts = Parts {
            store,
            lease: lease.clone(),
            gate: Gate::default(),
            cirrus: client(fake),
            tokens: world.tokens.clone(),
            clock: keeper.clock(&world.time, &world.time.moving(), || async {}),
            own_app: "client-1".into(),
            timings: Timings::default(),
            paper_only: false,
            notices: tell,
        };
        Desk {
            ctx: Ctx::for_user(&parts, USER),
            parts,
            notices,
            lease,
            keeper,
            world,
        }
    }

    /// A long time passes, and the lease is taken again.
    pub async fn jump(&mut self, seconds: u64) {
        self.world.time.pass(seconds);
        let now = self.world.db.clock.now();
        let lease = self.ctx.store.take_lease(HOLDER, now).await;
        self.lease = lease.unwrap().unwrap();
        self.parts.lease = self.lease.clone();
        self.restart();
    }

    /// From now on this happens each time the code waits, before it goes on.
    pub fn on_pause<F>(&mut self, act: impl Fn() -> F + Send + Sync + 'static)
    where
        F: Future<Output = ()> + Send + 'static,
    {
        let time = &self.world.time;
        self.parts.clock = self.keeper.clock(time, &self.parts.clock, act);
        self.restart();
    }

    /// The service was started again: nothing of the feed is remembered.
    pub fn restart(&mut self) {
        self.ctx = Ctx::for_user(&self.parts, USER);
    }

    /// The same with the setting that keeps real money out.
    pub fn restart_paper_only(&mut self) {
        self.parts.paper_only = true;
        self.restart();
    }

    /// Cirrus names this broker for the account.
    pub fn use_broker(&self, name: &str, broker: Option<&str>) {
        let account = FakeAccount {
            broker: broker.map(String::from),
            ..FakeAccount::ready(name)
        };
        self.fake().add_account(USER, account);
    }

    pub fn fake(&self) -> &FakeCirrus {
        &self.world.fake
    }

    pub async fn setup(&self) -> Setup {
        let setup = self.ctx.store.setup(USER, "S1").await;
        setup.unwrap().unwrap()
    }

    pub async fn change_setup(&self, change: impl FnOnce(&mut Setup)) {
        let before = self.setup().await;
        let mut after = before.clone();
        change(&mut after);
        let store = &self.ctx.store;
        let changed = store.change_setup(USER, &before, &after).await;
        changed.unwrap();
    }

    pub async fn book(&self) -> Book {
        let book = self.ctx.store.book(USER, "S1").await;
        book.unwrap().unwrap()
    }

    pub async fn copy(&self, id: &str) -> Copy {
        self.ctx.store.copy(USER, id).await.unwrap().unwrap()
    }

    /// Copied units of a follower, as the book counts them.
    pub async fn held(&self, follower: &str) -> i64 {
        let book = self.book().await;
        let rows = book.held.iter();
        let rows = rows.filter(|row| row.account.0 == follower);
        rows.map(|row| row.units).sum()
    }

    pub async fn waiting(&self) -> usize {
        self.book().await.waiting.len()
    }

    /// The one entry that has not ended in the book.
    pub async fn waiting_id(&self) -> String {
        let book = self.book().await;
        assert_eq!(book.waiting.len(), 1);
        book.waiting[0].copy_id.clone()
    }

    /// Takes an update of the lead, and saves it with its copies. As the service
    /// does, it tries again when the database does not answer in time, but not for
    /// ever.
    pub async fn step(&self, order: &LeadOrder) -> Step {
        let began = Instant::now();
        loop {
            let (book, step, saved) = self.try_step(order).await;
            match saved {
                Ok(_) => return step,
                Err(StoreError::Unavailable) if began.elapsed() < LONGEST_STEP => {}
                Err(error) => panic!("the step is not saved: {error}"),
            }
            // It may be saved all the same.
            let now = self.book().await;
            let version = now.version;
            if version > book.version
                && now
                    == (Book {
                        version,
                        ..step.book.clone()
                    })
            {
                return step;
            }
        }
    }

    async fn try_step(&self, order: &LeadOrder) -> (Book, Step, Result<Saved, StoreError>) {
        self.renew_lease().await;
        let setup = self.setup().await;
        let followers = setup.followers.iter();
        let conditions = Conditions {
            now: self.ctx.clock.now(),
            logged_in: followers.map(|row| row.account.clone()).collect(),
            day_pnl: BTreeMap::new(),
            day_unreadable: BTreeSet::new(),
            unclear: BTreeSet::new(),
        };
        let book = self.book().await;
        let step = on_lead_order(&book, &setup, order, TICK, "app", Seen::Live, &conditions);
        let store = &self.ctx.store;
        let saved = store.save_step(&self.lease, USER, &setup, book.version, &step);
        let saved = saved.await;
        (book, step, saved)
    }

    /// The copies for a new order of the lead that has filled.
    pub async fn lead(&self, number: &str, side: Side, units: i64) -> Vec<Copy> {
        self.step(&lead_order(number, side, units)).await.copies
    }

    pub async fn buy(&self, units: i64) -> Vec<Copy> {
        self.lead("1", Side::Buy, units).await
    }

    pub async fn send(&self, copies: &[Copy]) -> Vec<Copy> {
        self.renew_lease().await;
        send_entries(&self.ctx, copies).await
    }

    /// A buy of the lead, and its entries sent.
    pub async fn sent(&self, units: i64) -> Vec<Copy> {
        self.send(&self.buy(units).await).await
    }

    pub async fn renew_lease(&self) {
        let now = self.world.db.clock.now();
        let renewed = self.ctx.store.take_lease(HOLDER, now).await;
        assert_eq!(renewed.unwrap().unwrap(), self.lease, "the lease was lost");
    }

    /// Time passes, and nothing looks at the entries.
    pub async fn pass(&self, seconds: u64) {
        let time = &self.world.time;
        self.keeper.pass(time, Duration::from_secs(seconds)).await;
        self.renew_lease().await;
    }

    /// The order book of an account, as the feed or a read gives it.
    pub async fn rows(&self, follower: &str) -> Vec<OrderData> {
        let token = Secret::new(self.world.newest_access());
        let rows = client(self.fake()).orders(&token, &account(follower)).await;
        rows.unwrap().expect("the account is known")
    }

    /// The feed brings all orders of the account.
    pub async fn snapshot(&self, follower: &str) {
        let rows = self.rows(follower).await;
        take_orders(&self.ctx, &account(follower), &rows, true).await;
    }

    /// The orders of the account are known from now on, and nobody has counted
    /// them yet: the feed puts them in memory first.
    pub fn make_known(&self, follower: &str) {
        make_known(&self.ctx, self.fake(), follower);
    }

    /// The feed brings one order.
    pub async fn update(&self, follower: &str, row: OrderData) {
        take_orders(&self.ctx, &account(follower), &[row], false).await;
    }

    pub async fn follow(&self) {
        self.follow_all(true).await;
    }

    /// The same while the feed is lost.
    pub async fn follow_without_feed(&self) {
        self.follow_all(false).await;
    }

    async fn follow_all(&self, is_feed_ready: bool) {
        self.renew_lease().await;
        for row in &self.setup().await.followers {
            follow_entries(&self.ctx, &row.account, is_feed_ready).await;
        }
    }

    /// Follows the entries once a second, for so long.
    pub async fn follow_for(&self, seconds: u64) {
        for _ in 0..seconds {
            self.pass(1).await;
            self.follow().await;
        }
    }

    /// The requests that place orders.
    pub fn requests(&self) -> Vec<Recorded> {
        self.requests_to("POST", "/v1/orders")
    }

    pub fn cancels(&self) -> usize {
        self.requests_to("DELETE", "/v1/orders/").len()
    }

    /// The requests for what an instrument is.
    pub fn lookups(&self) -> usize {
        self.requests_to("GET", "/v1/instruments/").len()
    }

    pub fn reads(&self) -> usize {
        self.requests_to("GET", "/v1/portfolio/orders").len()
    }

    pub fn requests_to(&self, method: &str, path: &str) -> Vec<Recorded> {
        let requests = self.fake().requests().into_iter();
        let is_it = |row: &Recorded| row.method == method && row.path.starts_with(path);
        requests.filter(is_it).collect()
    }

    /// The orders at the broker of one follower.
    pub fn orders_of(&self, follower: &str) -> Vec<FakeOrder> {
        let orders = self.fake().orders().into_iter();
        orders.filter(|row| row.account == follower).collect()
    }

    /// What the user was told since the last time.
    pub fn told(&mut self) -> Vec<(String, AlertKind)> {
        let mut told = Vec::new();
        while let Ok(notice) = self.notices.try_recv() {
            assert_eq!(notice.user, USER);
            let alert = notice.alert;
            told.push((alert.copy_id.expect("a copy"), alert.kind));
        }
        told
    }
}

pub fn make_known(ctx: &Ctx, fake: &FakeCirrus, follower: &str) {
    let rows: Vec<OrderData> = serde_json::from_str(&fake.order_rows(follower)).unwrap();
    let account = account(follower);
    let taken = pin!(take_orders(ctx, &account, &rows, true));
    // The first look puts them in memory, and nobody looks again.
    let _ = taken.poll(&mut Context::from_waker(Waker::noop()));
}

pub fn states(copies: &[Copy]) -> Vec<CopyState> {
    copies.iter().map(|copy| copy.state).collect()
}

/// The end of the key of a request, after the hash.
pub fn key_end(request: &Recorded) -> String {
    let key = request.idempotency_key.as_ref().unwrap();
    key[key.rfind("-e").unwrap()..].to_string()
}
