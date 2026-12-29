//! One MongoDB for the whole test program, and a database per test.

use std::os::unix::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use chrono::{DateTime, TimeDelta, Utc};
use mongodb::bson::{doc, serialize_to_bson, Document};
use mongodb::{Client, Database};
use testcontainers::core::{IntoContainerPort, Mount, WaitFor};
use testcontainers::runners::AsyncRunner;
use testcontainers::{GenericImage, ImageExt};
use tokio::sync::{Mutex as AsyncMutex, MutexGuard, OnceCell};
use tradinx::alerts::Alert;
use tradinx::store::{LastDays, Lease, Store, StoreError};
use tradinx_core::{Secret, Setup, SetupState};

use crate::samples::now;

const PORT: u16 = 27017;

struct Server {
    port: u16,
    /// Removes the container when its input closes, so it must live as long as
    /// the test program.
    _remover: Child,
}

static SERVER: OnceCell<Server> = OnceCell::const_new();

/// MongoDB has one place for forced failures, so these tests take turns. Holds
/// how many failures there were before this turn.
static FAILURES: AsyncMutex<i64> = AsyncMutex::const_new(0);

/// Removes the container once this program is gone. Its input closes however
/// the program ends: normally, after a failed test, or killed. It has its own
/// process group, so Ctrl-C does not reach it.
fn remove_at_the_end(name: &str) -> Child {
    let script = format!("cat; docker rm --force --volumes {name}");
    let mut command = Command::new("sh");
    command.args(["-c", &script]).process_group(0);
    command.stdin(Stdio::piped());
    command.stdout(Stdio::null()).stderr(Stdio::null());
    command.spawn().expect("sh starts")
}

async fn start() -> Server {
    let name = format!("tradinx-store-test-{}", std::process::id());
    let remover = remove_at_the_end(&name);
    let container = GenericImage::new("mongo", "7.0.48")
        .with_exposed_port(PORT.tcp())
        .with_wait_for(WaitFor::message_on_stdout("Waiting for connections"))
        .with_container_name(&name)
        .with_mount(Mount::tmpfs_mount("/data/db"))
        // MongoDB keeps files open for every collection of every test.
        .with_ulimit("nofile", 64_000, Some(64_000))
        // The time of the tests is not the time of MongoDB, which would delete
        // rows that expire while a test runs.
        .with_cmd([
            "--replSet",
            "rs",
            "--setParameter",
            "enableTestCommands=1",
            "--setParameter",
            "ttlMonitorEnabled=false",
            // A write that nobody ends, because the service has died, keeps the
            // book locked for so long. No write of the service takes longer than
            // 3 seconds.
            "--setParameter",
            "transactionLifetimeLimitSeconds=5",
        ])
        .start()
        .await
        .expect("Docker runs MongoDB");
    let port = container.get_host_port_ipv4(PORT).await.unwrap();
    // The remover takes care of it from here.
    std::mem::forget(container);
    let admin = client(port, "start").await.database("admin");
    let member = doc! { "_id": 0, "host": format!("localhost:{PORT}") };
    let config = doc! { "_id": "rs", "members": [member] };
    let initiate = doc! { "replSetInitiate": config };
    admin.run_command(initiate).await.unwrap();
    while !is_primary(&admin).await {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Server {
        port,
        _remover: remover,
    }
}

async fn is_primary(admin: &Database) -> bool {
    let hello = admin.run_command(doc! { "hello": 1 }).await.unwrap();
    hello.get_bool("isWritablePrimary").unwrap()
}

fn uri(port: u16, app: &str) -> String {
    format!("mongodb://127.0.0.1:{port}/?directConnection=true&appName={app}")
}

async fn client(port: u16, app: &str) -> Client {
    Client::with_uri_str(uri(port, app)).await.unwrap()
}

/// A clock that stands still until a test moves it.
#[derive(Clone)]
pub struct Clock(Arc<Mutex<DateTime<Utc>>>);

impl Clock {
    pub fn now(&self) -> DateTime<Utc> {
        *self.0.lock().unwrap()
    }

    pub fn advance(&self, seconds: i64) {
        self.advance_by(TimeDelta::seconds(seconds));
    }

    pub fn advance_by(&self, time: TimeDelta) {
        *self.0.lock().unwrap() += time;
    }
}

pub struct TestDb {
    pub store: Store,
    pub clock: Clock,
    /// The same database without the store, to look at it and to break it.
    pub raw: Database,
    uri: Secret,
}

impl TestDb {
    /// `name` must be different in each test.
    pub async fn new(name: &str) -> TestDb {
        let port = SERVER.get_or_init(start).await.port;
        let uri = Secret::new(uri(port, name));
        let clock = Clock(Arc::new(Mutex::new(now())));
        let read = clock.clone();
        let store = Store::connect(&uri, name).await.unwrap();
        TestDb {
            store: store.with_clock(move || read.now()),
            clock,
            raw: client(port, "raw").await.database(name),
            uri,
        }
    }

    /// For a program of its own.
    #[allow(dead_code)]
    pub fn uri(&self) -> &str {
        self.uri.expose()
    }

    /// Another store on the same database, like a second copy of the service.
    pub async fn connect_again(&self) -> Store {
        Store::connect(&self.uri, self.raw.name()).await.unwrap()
    }

    /// Like `connect_again`, but `fail` does not reach it.
    pub async fn connect_apart(&self) -> Store {
        let uri = Secret::new(self.uri.expose().replace("appName=", "appName=apart_"));
        let store = Store::connect(&uri, self.raw.name()).await;
        store.unwrap()
    }

    pub async fn lease(&self) -> Lease {
        let taken = self.store.take_lease("A", self.clock.now()).await;
        taken.unwrap().expect("the lease is free")
    }

    /// Saves a new setup in whatever state it is. The store lets none begin as
    /// on, so the state is written past it.
    #[allow(dead_code)]
    pub async fn add_setup(&self, setup: &Setup) {
        let off = Setup {
            state: SetupState::Off,
            ..setup.clone()
        };
        self.store.create_setup(&setup.user, &off).await.unwrap();
        let filter = doc! { "user": &setup.user, "setup_id": &setup.id };
        let state = serialize_to_bson(&setup.state).unwrap();
        let change = doc! { "$set": { "setup.state": state } };
        let rows = self.raw.collection::<Document>("setups");
        let changed = rows.update_one(filter, change).await.unwrap();
        assert_eq!(changed.matched_count, 1);
    }

    /// Deletes a setup in which nobody has made anything today.
    #[allow(dead_code)]
    pub async fn delete_setup(
        &self,
        user: &str,
        setup: &Setup,
        user_knows: bool,
    ) -> Result<Vec<Alert>, StoreError> {
        let book = self.store.book(user, &setup.id).await?;
        let last = LastDays {
            book_version: book.map(|book| book.version),
            date: self.clock.now().date_naive(),
            days: &[],
        };
        let (store, lease) = (&self.store, self.lease().await);
        let delete = store.delete_setup(&lease, user, setup, user_knows, &last);
        delete.await
    }

    pub async fn count(&self, collection: &str) -> u64 {
        let rows = self.raw.collection::<Document>(collection);
        rows.count_documents(doc! {}).await.unwrap()
    }

    /// Makes MongoDB refuse every new document of a collection, or none.
    pub async fn refuse_inserts(&self, collection: &str, is_refused: bool) {
        let validator = if is_refused {
            doc! { "never": { "$exists": true } }
        } else {
            doc! {}
        };
        let command = doc! { "collMod": collection, "validator": validator };
        self.raw.run_command(command).await.unwrap();
    }

    /// Makes MongoDB refuse every write to the rows of one setup, or none.
    #[allow(dead_code)]
    pub async fn refuse_setup(&self, collection: &str, setup_id: Option<&str>) {
        let validator = setup_id.map_or(doc! {}, |id| doc! { "setup_id": { "$ne": id } });
        let command = doc! { "collMod": collection, "validator": validator };
        self.raw.run_command(command).await.unwrap();
    }

    /// Makes commands of this test's store fail inside MongoDB until the
    /// returned value is given to `stop_failing`. `mode` is "alwaysOn" or
    /// `{ times: n }`.
    pub async fn fail(
        &self,
        mode: impl Into<mongodb::bson::Bson>,
        command: &str,
        how: Document,
    ) -> MutexGuard<'static, i64> {
        let mut turn = self.turn_to_fail().await;
        self.fail_now(&mut turn, mode, command, how).await;
        turn
    }

    /// For a test that must not wait for its turn in the middle of its work: a
    /// request whose answer is held ends after some seconds.
    pub async fn turn_to_fail(&self) -> MutexGuard<'static, i64> {
        FAILURES.lock().await
    }

    pub async fn fail_now(
        &self,
        turn: &mut MutexGuard<'static, i64>,
        mode: impl Into<mongodb::bson::Bson>,
        command: &str,
        how: Document,
    ) {
        let mut data = doc! { "failCommands": [command], "appName": self.raw.name() };
        data.extend(how);
        **turn = self
            .fail_point(doc! { "mode": mode.into(), "data": data })
            .await;
    }

    /// Waits for the first failure of this turn. Only the login tests use it.
    #[allow(dead_code)]
    pub async fn until_failed(&self, turn: &MutexGuard<'static, i64>) {
        let mut command = doc! { "waitForFailPoint": "failCommand" };
        command.extend(doc! { "timesEntered": **turn + 1, "maxTimeMS": 10_000 });
        let admin = self.raw.client().database("admin");
        admin.run_command(command).await.unwrap();
    }

    pub async fn stop_failing(&self, turn: MutexGuard<'static, i64>) {
        self.fail_point(doc! { "mode": "off" }).await;
        drop(turn);
    }

    /// Returns how many failures there were so far.
    async fn fail_point(&self, settings: Document) -> i64 {
        let mut command = doc! { "configureFailPoint": "failCommand" };
        command.extend(settings);
        let admin = self.raw.client().database("admin");
        let answer = admin.run_command(command).await.unwrap();
        answer
            .get_i32("count")
            .map_or_else(|_| answer.get_i64("count").unwrap(), i64::from)
    }
}
