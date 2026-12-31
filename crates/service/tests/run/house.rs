//! The whole service beside the fake Cirrus and a real MongoDB, with a user
//! whose accounts F1, F2 and so on follow the lead L1.
//!
//! Each start of the service has threads of its own, so that a test can kill it
//! at any point. The time stands still until a test moves it, and whoever waits
//! in the service looks again some milliseconds later.

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, NaiveDate, TimeDelta, Utc};
use mongodb::bson::{doc, Document};
use mongodb::options::{CollectionOptions, ReadConcern};
use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tokio::runtime::{Builder, Runtime};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio::task::JoinHandle;
use tokio::time::{sleep, timeout};
use tokio_util::sync::CancellationToken;
use tradinx::alerts::{AlertKind, SavedAlert};
use tradinx::record::Recorder;
use tradinx::run::{Deleted, Notice, Runner, RunnerParts, Timings, TurnOnError, TurnedOn};
use tradinx::store::Store;
use tradinx_cirrus::{http_client, Cirrus, FeedTimings, Timeouts};
use tradinx_core::{
    AccountId, Book, Copy, CopyKind, CopyState, Follower, FollowerState, Held, InstrumentId,
    PositionKey, Product, Secret, Setup, SetupState, Side, Size,
};
use tradinx_fake_cirrus::{
    Behaviour, FakeAccount, FakeCirrus, FakeInstrument, FakeOrder, Gate, Recorded,
};

use crate::world::{tokens, World, HOUR, MINUTE, USER};

pub const INSTRUMENT: &str = "I1";
pub const OTHER: &str = "I2";
pub const LOT: i64 = 75;
pub const PRICE: Decimal = dec!(100);
/// Only `caught_up` uses it.
const MARK: &str = "I3";
/// How long a second of the test lasts while it only waits.
const A_SECOND: Duration = Duration::from_millis(30);
/// Far longer than any test works.
const LONGEST_WAIT: Duration = Duration::from_secs(30);
/// So often does the service renew its lease within the time that it lasts.
const STEP: u64 = 3;
/// Longer than a lease lasts.
pub const LEASE: u64 = 16;

pub fn account(name: &str) -> AccountId {
    AccountId(name.into())
}

pub fn key(instrument: &str) -> PositionKey {
    PositionKey {
        instrument: InstrumentId(instrument.into()),
        product: Product::Mis,
    }
}

pub fn setup(id: &str, lead: &str, followers: &[&str]) -> Setup {
    let follower = |name: &&str| Follower {
        // The next start gets the lease of a killed one only a while later.
        max_delay_secs: Some(60),
        max_lots: Some(20),
        daily_loss: Some(dec!(10000)),
        max_gap_pct: Some(dec!(1)),
        ..Follower::new(account(name), Size::Multiplier(dec!(1)))
    };
    Setup {
        id: id.into(),
        user: USER.into(),
        lead: account(lead),
        followers: followers.iter().map(follower).collect(),
        state: SetupState::Off,
        combine_ms: None,
    }
}

/// One start of the service.
pub struct Service {
    pub runner: Arc<Runner>,
    pub notices: UnboundedReceiver<Notice>,
    pub stop: CancellationToken,
    running: JoinHandle<()>,
    runtime: Option<Runtime>,
}

impl Service {
    /// Nothing that it does goes on after this.
    pub fn kill(mut self) {
        self.end();
    }

    fn end(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }

    /// A normal stop.
    pub async fn stop(mut self) {
        self.stop.cancel();
        in_time(&mut self.running).await.unwrap();
        self.end();
    }

    pub async fn stopped(&mut self) {
        in_time(&mut self.running).await.unwrap();
    }

    /// The time stands still meanwhile, so this is only for what is refused at
    /// once.
    pub async fn refusal(&self, setup_id: &str) -> TurnOnError {
        let answer = in_time(self.runner.turn_on(USER, setup_id, false)).await;
        answer.expect_err("a refusal")
    }

    /// Asks for S1 to be turned on.
    pub fn begin(&self, user_knows: bool) -> JoinHandle<Result<TurnedOn, TurnOnError>> {
        self.begin_with("S1", user_knows)
    }

    fn begin_with(
        &self,
        setup_id: &str,
        user_knows: bool,
    ) -> JoinHandle<Result<TurnedOn, TurnOnError>> {
        let (runner, setup_id) = (self.runner.clone(), setup_id.to_string());
        tokio::spawn(async move { runner.turn_on(USER, &setup_id, user_knows).await })
    }

    /// The kinds that the user was told since the last time.
    pub fn told(&mut self) -> Vec<AlertKind> {
        let mut told = Vec::new();
        while let Ok(notice) = self.notices.try_recv() {
            told.push(notice.alert.kind);
        }
        told
    }
}

impl Drop for Service {
    fn drop(&mut self) {
        self.end();
    }
}

pub struct House {
    pub world: World,
    pub timings: Timings,
    pub paper_only: bool,
    pub recorder: Option<Arc<Recorder>>,
}

impl House {
    /// `name` must be different in each test. The setup S1 is saved and off.
    pub async fn new(name: &str, followers: &[&str]) -> House {
        let house = House::empty(&format!("house_{name}")).await;
        house.add(&setup("S1", "L1", followers)).await;
        house
    }

    async fn empty(name: &str) -> House {
        let world = World::with_still_time(name).await;
        world.logged_in(USER).await;
        let clock = world.db.clock.clone();
        world.fake.use_clock(move || clock.now());
        for name in [INSTRUMENT, OTHER, MARK] {
            let instrument = FakeInstrument::new(name, LOT, PRICE);
            world.fake.add_instrument(instrument);
        }
        House {
            world,
            timings: Timings::default(),
            paper_only: false,
            recorder: None,
        }
    }

    /// The same shortly before midnight in India, with contracts that trade
    /// until 23:55.
    pub async fn at_night(name: &str, followers: &[&str]) -> (House, Service) {
        let house = House::new(name, followers).await;
        for name in [INSTRUMENT, OTHER, MARK] {
            house.fake().change_instrument(name, |found| {
                found.exchange = "MCX".into();
                found.kind = Some("FUTCOM".into());
                found.underlying_symbol = Some("GOLD".into());
            });
        }
        // It is 23:50.
        house.world.time.pass(13 * HOUR + 20 * MINUTE);
        let service = house.start().await;
        in_charge(&service).await;
        house.turn_on(&service, "S1").await;
        (house, service)
    }

    /// The next day begins, and the service has looked at it.
    pub async fn until_tomorrow(&self) {
        let today = self.day();
        while self.day() == today {
            self.pass(STEP).await;
        }
        self.looked_at().await;
    }

    pub fn day(&self) -> NaiveDate {
        (self.world.db.clock.now() + TimeDelta::minutes(330)).date_naive()
    }

    /// The price moves, and the service has heard of it.
    pub fn price(&self, price: Decimal) {
        self.fake().move_price(INSTRUMENT, price);
    }

    pub async fn state_of(&self, setup_id: &str, follower: &str) -> FollowerState {
        let setup = self.store().setup(USER, setup_id).await.unwrap().unwrap();
        let mut followers = setup.followers.into_iter();
        let found = followers.find(|row| row.account.0 == follower);
        found.unwrap().state
    }

    /// Saves a setup, and links its accounts in Cirrus.
    pub async fn add(&self, setup: &Setup) {
        let followers = setup.followers.iter().map(|row| &row.account);
        for account in followers.chain([&setup.lead]) {
            let account = FakeAccount::ready(&account.0);
            self.fake().add_account(USER, account);
        }
        self.store().create_setup(USER, setup).await.unwrap();
    }

    /// How many streams were opened so far.
    pub fn streams(&self) -> usize {
        self.fake().streams_opened_at().len()
    }

    pub fn fake(&self) -> &FakeCirrus {
        &self.world.fake
    }

    pub fn store(&self) -> &Store {
        &self.world.db.store
    }

    /// Starts the service. It waits for the lease when another one has it.
    pub async fn start(&self) -> Service {
        let mut threads = Builder::new_multi_thread();
        let runtime = threads.worker_threads(2).enable_all().build().unwrap();
        let (tell, notices) = unbounded_channel();
        let (db, time, url) = (
            self.world.db.clone(),
            self.world.time.clone(),
            self.fake().url(),
        );
        let (timings, paper_only) = (self.timings, self.paper_only);
        let recorder = self.recorder.clone();
        // What it uses belongs to its own threads too.
        let runner = runtime.spawn(async move {
            let clock = db.clock.clone();
            let store = db.connect_again().await.with_clock(move || clock.now());
            let clock = time.still();
            let tokens = tokens(store.clone(), url.clone(), clock.clone());
            let cirrus = Cirrus::new(url.clone(), http_client(timeouts()).unwrap());
            Runner::new(RunnerParts {
                cirrus: cirrus.with_budget(tokens.budget().clone()),
                tokens,
                feed_url: url,
                feed_timings: feed_timings(),
                store,
                clock,
                own_app: "client-1".into(),
                timings,
                paper_only,
                recorder,
                notices: tell,
            })
        });
        let runner = Arc::new(runner.await.unwrap());
        let stop = CancellationToken::new();
        let (runs, until) = (runner.clone(), stop.clone());
        let running = runtime.spawn(async move { runs.run_all(until).await });
        Service {
            runner,
            notices,
            stop,
            running,
            runtime: Some(runtime),
        }
    }

    /// Time passes until it is on: Cirrus must read the lead's orders some time
    /// after its positions.
    pub async fn turn_on(&self, service: &Service, setup_id: &str) -> TurnedOn {
        self.answered(service.begin_with(setup_id, false))
            .await
            .unwrap()
    }

    /// The user knows what is still open. No time passes.
    pub async fn delete(&self, service: &Service, setup_id: &str) -> Deleted {
        let deleted = in_time(service.runner.delete_setup(USER, setup_id, true)).await;
        deleted.unwrap()
    }

    /// Time passes until there is an answer.
    pub async fn answered<T>(&self, asked: JoinHandle<T>) -> T {
        let is_answered = || async { asked.is_finished() };
        self.pass_until("there is no answer", is_answered).await;
        asked.await.unwrap()
    }

    /// The service runs, and S1 is on.
    pub async fn on(name: &str, followers: &[&str]) -> (House, Service) {
        let house = House::new(name, followers).await;
        let service = house.start().await;
        in_charge(&service).await;
        house.turn_on(&service, "S1").await;
        (house, service)
    }

    /// The same, and every follower has copied so many units.
    pub async fn holding(name: &str, followers: &[&str], units: i64) -> (House, Service) {
        let (house, service) = House::on(name, followers).await;
        house.lead(Side::Buy, units);
        for follower in followers {
            house.until_held(follower, units).await;
        }
        (house, service)
    }

    /// An order of the lead that fills at once.
    pub fn lead(&self, side: Side, units: i64) -> String {
        self.lead_of("L1", INSTRUMENT, side, units)
    }

    pub fn lead_of(&self, lead: &str, instrument: &str, side: Side, units: i64) -> String {
        let (fake, product) = (self.fake(), Product::Mis);
        fake.lead_fill(lead, instrument, product, side, units, PRICE)
    }

    /// Time passes in steps in which the lease is renewed.
    pub async fn pass(&self, seconds: u64) {
        let steps = std::iter::repeat_n(STEP, (seconds / STEP) as usize);
        for step in steps.chain([seconds % STEP]).filter(|step| *step > 0) {
            self.world.time.pass(step);
            self.until("the lease was not renewed", || async {
                let left = self.lease_left().await;
                // Whole seconds, and never a full 15 of them.
                left.is_some_and(|left| left >= 15 - STEP as i64)
            })
            .await;
        }
    }

    /// The service looks at everything in each of these seconds, however slow this
    /// computer is. Only while it works.
    pub async fn pass_with_looks(&self, seconds: u64) {
        let looks = || self.world.time.waits_of("UserLoop>::run::");
        for _ in 0..seconds {
            let before = looks();
            self.pass(1).await;
            // The first of the two can have begun before that second.
            self.until("the service does not look", || async {
                looks() >= before + 2
            })
            .await;
        }
    }

    /// Seconds until the day ends in India.
    pub fn until_midnight(&self) -> u64 {
        let left = midnight() - self.world.db.clock.now();
        u64::try_from(left.num_seconds()).unwrap()
    }

    /// Time passes until this is so, about as fast as the service can follow.
    pub async fn pass_until<F: Future<Output = bool>>(&self, what: &str, is_so: impl Fn() -> F) {
        let looks = async {
            while !is_so().await {
                self.pass(1).await;
                sleep(A_SECOND).await;
            }
        };
        assert!(timeout(LONGEST_WAIT, looks).await.is_ok(), "{what}");
    }

    /// A request has come to this gate. Time passes meanwhile, because an exit can wait
    /// for a position that is newer than the last fill.
    pub async fn until_reached(&self, gate: &Gate) {
        let gate = gate.clone();
        let reached = tokio::spawn(async move { gate.reached().await });
        self.answered(reached).await;
    }

    /// The service has asked for the accounts two times, and between that it has
    /// looked at everything once.
    pub async fn looked_at(&self) {
        let before = self.requests_to("GET", "/v1/accounts").len();
        self.pass_until("nobody asks for the accounts", || async {
            self.requests_to("GET", "/v1/accounts").len() >= before + 2
        })
        .await;
    }

    /// Cirrus cannot be reached any more, and the stream is gone too.
    pub async fn cut_off(&self) {
        self.fake().close().await;
        self.fake().script(Behaviour::DropStream);
    }

    /// The service has a set of snapshots that is newer than this call.
    pub async fn new_stream(&self) {
        let before = self.fake().snapshot_sets();
        self.fake().script(Behaviour::DropStream);
        self.until("there is no new stream", || async {
            self.fake().snapshot_sets() > before
        })
        .await;
    }

    /// The lead sells 75 two times. The first exit is on its way to Cirrus until
    /// the gate is opened, and the second one is saved and waits for its turn.
    pub async fn exit_behind_an_exit(&self) -> Gate {
        let gate = Gate::new();
        self.fake().script(Behaviour::HoldRequest(gate.clone()));
        self.lead(Side::Sell, 75);
        gate.reached().await;
        self.lead(Side::Sell, 75);
        self.until("the second exit is not saved", || async {
            self.open_copies().await.len() == 2
        })
        .await;
        let states = self.exits("F1").await.into_iter().map(|exit| exit.state);
        let states: Vec<_> = states.collect();
        assert_eq!(states, [CopyState::Sent, CopyState::Pending]);
        gate
    }

    /// Everything that the feed brought until now is worked on: an order of the
    /// lead that came after it was copied into F1 and exited again.
    pub async fn caught_up(&self) {
        self.mark(Side::Buy).await;
        self.mark(Side::Sell).await;
    }

    async fn mark(&self, side: Side) {
        let before = self.copies("F1").await.len();
        self.lead_of("L1", MARK, side, LOT);
        self.pass_until("the feed is not worked on", || async {
            // In this order: a copy that is saved between the two is open.
            let is_given = self.copies("F1").await.len() > before;
            let open = self.open_copies().await;
            is_given && !open.iter().any(|copy| copy.key == key(MARK))
        })
        .await;
    }

    /// How many seconds the lease still lasts. None when nobody has it.
    pub async fn lease_left(&self) -> Option<i64> {
        let row = self.lease_row().await?;
        row.get_str("holder").ok()?;
        let ends: DateTime<Utc> = row
            .get_datetime("expires_at")
            .unwrap()
            .to_system_time()
            .into();
        Some((ends - self.world.db.clock.now()).num_seconds())
    }

    pub async fn term(&self) -> i64 {
        let row = self.lease_row().await.unwrap();
        row.get_i64("term").unwrap()
    }

    /// The lease as another copy of the service on another computer has it.
    pub async fn give_lease_away(&self, seconds: i64) {
        let ends = self.world.db.clock.now() + TimeDelta::seconds(seconds);
        let ends = mongodb::bson::DateTime::from_millis(ends.timestamp_millis());
        let leases = self.world.db.raw.collection::<Document>("lease");
        let change =
            doc! { "$set": { "holder": "another", "expires_at": ends }, "$inc": { "term": 1_i64 } };
        leases.update_one(doc! {}, change).await.unwrap();
    }

    async fn lease_row(&self) -> Option<Document> {
        let leases = self.world.db.raw.collection::<Document>("lease");
        leases.find_one(doc! {}).await.unwrap()
    }

    /// Waits for something, and fails with `what` when it does not come.
    pub async fn until<F: Future<Output = bool>>(&self, what: &str, is_so: impl Fn() -> F) {
        let looks = async {
            while !is_so().await {
                sleep(Duration::from_millis(2)).await;
            }
        };
        assert!(timeout(LONGEST_WAIT, looks).await.is_ok(), "{what}");
    }

    pub async fn setup(&self) -> Setup {
        let setup = self.store().setup(USER, "S1").await;
        setup.unwrap().unwrap()
    }

    pub async fn change_setup(&self, change: impl Fn(&mut Setup)) {
        let before = self.setup().await;
        let mut after = before.clone();
        change(&mut after);
        let changed = self.store().change_setup(USER, &before, &after).await;
        changed.unwrap();
    }

    pub async fn book(&self) -> Option<Book> {
        self.store().book(USER, "S1").await.unwrap()
    }

    /// Copied units of a follower, as the book counts them.
    pub async fn held(&self, follower: &str) -> i64 {
        let held = self.book().await.map_or(Vec::new(), |book| book.held);
        let rows = held.iter().filter(|row| row.account.0 == follower);
        rows.map(|row| row.units).sum()
    }

    /// Nothing of the follower is on its way any more, and it holds this.
    pub async fn until_held(&self, follower: &str, units: i64) {
        let what = format!("{follower} does not hold {units}");
        self.until(&what, || async {
            let is_open = |copy: &Copy| copy.follower.0 == follower;
            // In this order: a copy that is saved between the two is open.
            let is_held = self.held(follower).await == units;
            let open = self.open_copies().await;
            is_held && !open.iter().any(is_open)
        })
        .await;
        assert_eq!(self.position(follower), units, "{follower}");
    }

    /// The same for one instrument of several. Own units do not matter.
    pub async fn until_held_of(&self, follower: &str, instrument: &str, units: i64) {
        let what = format!("{follower} does not hold {units} of {instrument}");
        self.pass_until(&what, || async {
            let held = self.book().await.map_or(Vec::new(), |book| book.held);
            let is_it = |row: &&Held| row.account.0 == follower && row.key == key(instrument);
            held.iter().filter(is_it).map(|row| row.units).sum::<i64>() == units
        })
        .await;
    }

    pub fn position(&self, account: &str) -> i64 {
        let (fake, product) = (self.fake(), Product::Mis);
        fake.position(account, INSTRUMENT, product)
    }

    pub async fn open_copies(&self) -> Vec<Copy> {
        self.store().open_copies(USER).await.unwrap()
    }

    /// All copies of a follower that were ever saved, the oldest first.
    pub async fn copies(&self, follower: &str) -> Vec<Copy> {
        // As the service reads them, so that none is seen before it is saved.
        let majority = CollectionOptions::builder().read_concern(ReadConcern::majority());
        let raw = &self.world.db.raw;
        let rows = raw.collection_with_options::<Document>("copies", majority.build());
        let filter = doc! { "copy.follower": follower };
        let mut found = rows.find(filter).sort(doc! { "created_at": 1 }).await;
        let found = found.as_mut().unwrap();
        let mut copies = Vec::new();
        while found.advance().await.unwrap() {
            let id = found.deserialize_current().unwrap();
            let id = id.get_document("copy").unwrap().get_str("id").unwrap();
            copies.push(self.store().copy(USER, id).await.unwrap().unwrap());
        }
        copies
    }

    pub async fn entries(&self, follower: &str) -> Vec<Copy> {
        let is_entry = |copy: &Copy| matches!(copy.kind, CopyKind::Entry { .. });
        let copies = self.copies(follower).await;
        copies.into_iter().filter(is_entry).collect()
    }

    pub async fn exits(&self, follower: &str) -> Vec<Copy> {
        let is_exit = |copy: &Copy| matches!(copy.kind, CopyKind::Exit { .. });
        let copies = self.copies(follower).await;
        copies.into_iter().filter(is_exit).collect()
    }

    pub async fn alerts(&self) -> Vec<SavedAlert> {
        self.store().open_alerts(USER).await.unwrap()
    }

    pub async fn alert(&self, kind: AlertKind) -> Option<SavedAlert> {
        let alerts = self.alerts().await.into_iter();
        alerts.into_iter().find(|row| row.alert.kind == kind)
    }

    pub async fn until_alert(&self, kind: AlertKind) -> SavedAlert {
        let what = format!("no alert {kind:?}");
        self.until(&what, || async { self.alert(kind).await.is_some() })
            .await;
        self.alert(kind).await.unwrap()
    }

    /// The orders at the broker of one account.
    pub fn orders_of(&self, account: &str) -> Vec<FakeOrder> {
        let orders = self.fake().orders().into_iter();
        orders.filter(|row| row.account == account).collect()
    }

    pub fn requests_to(&self, method: &str, path: &str) -> Vec<Recorded> {
        let requests = self.fake().requests().into_iter();
        let is_it = |row: &Recorded| row.method == method && row.path.starts_with(path);
        requests.filter(is_it).collect()
    }

    /// The requests that place or exit.
    pub fn sends(&self) -> usize {
        let exits = self.requests_to("POST", "/v1/positions/exit");
        self.requests_to("POST", "/v1/orders").len() + exits.len()
    }

    /// The user has the account read from the broker.
    pub async fn refresh(&self, name: &str) {
        let token = Secret::new(self.world.newest_access());
        let cirrus = Cirrus::new(self.fake().url(), http_client(timeouts()).unwrap());
        cirrus.refresh(&token, &account(name)).await.unwrap();
    }

    /// Cirrus shows this account with another status or other updates.
    pub fn change_account(&self, name: &str, change: impl FnOnce(&mut FakeAccount)) {
        let mut account = FakeAccount::ready(name);
        change(&mut account);
        self.fake().add_account(USER, account);
    }
}

fn timeouts() -> Timeouts {
    Timeouts {
        connect: Duration::from_secs(2),
        total: Duration::from_secs(20),
    }
}

/// These waits are real.
fn feed_timings() -> FeedTimings {
    let soon = Duration::from_millis(20);
    FeedTimings {
        first_wait: soon,
        longest_wait: 5 * soon,
        login_wait: soon,
        renew_every: soon,
        ..FeedTimings::default()
    }
}

pub async fn in_time<T>(work: impl Future<Output = T>) -> T {
    let done = timeout(LONGEST_WAIT, work).await;
    done.expect("it takes too long")
}

/// The end of the first day in India.
pub fn midnight() -> DateTime<Utc> {
    "2027-01-15T18:30:00Z".parse().unwrap()
}

pub async fn in_charge(service: &Service) {
    in_time(async {
        while !service.runner.health().is_in_charge {
            sleep(Duration::from_millis(2)).await;
        }
    })
    .await;
}
