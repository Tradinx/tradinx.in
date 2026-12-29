//! Everything around a running program: its settings, the fake Cirrus, a
//! database and a browser.

use std::collections::BTreeMap;
use std::fs;
use std::future::Future;
use std::io::{BufRead, BufReader, Read};
use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::task::spawn_blocking;
use tradinx_fake_cirrus::FakeCirrus;
use url::Url;

use crate::browser::Browser;
use crate::mongo::TestDb;

pub const USER: &str = "user-a";
const PUBLIC: &str = "https://copies.example/";
pub const CLIENT_SECRET: &str = "made-up-client-secret";
pub const KEY: &str = "0707070707070707070707070707070707070707070707070707070707070707";
/// A refused token is renewed once a minute at most.
const LONGEST_WAIT: Duration = Duration::from_secs(150);
static SITES: AtomicU32 = AtomicU32::new(0);

/// Looks again and again until this is so.
pub async fn until<F: Future<Output = bool>>(what: &str, is_so: impl Fn() -> F) {
    let began = Instant::now();
    while !is_so().await {
        assert!(began.elapsed() < LONGEST_WAIT, "{what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// None when nobody answers.
pub async fn health(listen: SocketAddr) -> Option<u16> {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let answer = http.get(format!("http://{listen}/health")).send().await;
    let answer = answer.ok()?;
    let status = answer.status().as_u16();
    assert_eq!(answer.text().await.unwrap(), "", "it says no more");
    Some(status)
}

pub async fn in_charge(listen: SocketAddr) {
    let is_healthy = || async { health(listen).await == Some(200) };
    until("it is not in charge", is_healthy).await;
}

pub struct Done {
    pub code: Option<i32>,
    /// What it wrote, errors included.
    pub output: String,
}

/// Only these settings are there, and none of the person who runs the tests.
fn program(args: &[&str], settings: &[(&str, &str)]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_tradinx"));
    command
        .args(args)
        .env_clear()
        .envs(settings.iter().copied());
    command.current_dir(std::env::temp_dir());
    command.stdin(Stdio::null()).stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    command
}

pub async fn run(args: &[&str], settings: &[(&str, &str)]) -> Done {
    let mut command = program(args, settings);
    let done = spawn_blocking(move || command.output().unwrap());
    let done = done.await.unwrap();
    let output = [done.stdout, done.stderr].concat();
    Done {
        code: done.status.code(),
        output: String::from_utf8(output).unwrap(),
    }
}

pub struct Site {
    pub listen: SocketAddr,
    pub fake: Arc<FakeCirrus>,
    db: Option<Arc<TestDb>>,
    settings: BTreeMap<&'static str, String>,
    folder: PathBuf,
}

impl Site {
    /// `name` must be different in each test.
    pub async fn new(name: &str) -> Site {
        let db = TestDb::new(name).await;
        let mut site = Site::without_a_database(db.uri()).await;
        site.set("TRADINX_MONGODB_DB", name);
        site.db = Some(Arc::new(db));
        site
    }

    pub async fn without_a_database(uri: &str) -> Site {
        let fake = Arc::new(FakeCirrus::start().await);
        let site = Site::with(uri, fake);
        let callback = site.url().join("auth/callback").unwrap();
        site.fake
            .add_app("client-1", CLIENT_SECRET, callback.as_str());
        site
    }

    /// Another copy of the service with the same database.
    pub async fn beside(&self) -> Site {
        let mut site = Site::with(self.get("TRADINX_MONGODB_URI"), self.fake.clone());
        site.set("TRADINX_MONGODB_DB", self.get("TRADINX_MONGODB_DB"));
        site.db.clone_from(&self.db);
        site
    }

    fn with(uri: &str, fake: Arc<FakeCirrus>) -> Site {
        let free = TcpListener::bind("127.0.0.1:0").unwrap();
        let listen = free.local_addr().unwrap();
        let number = SITES.fetch_add(1, Ordering::SeqCst);
        // Short, because the path of a socket is.
        let folder = format!("tdxp-{}-{number}", std::process::id());
        let folder = std::env::temp_dir().join(folder);
        let _ = fs::remove_dir_all(&folder);
        let url = format!("http://localhost:{}/", listen.port());
        let mut site = Site {
            listen,
            db: None,
            settings: BTreeMap::new(),
            folder,
            fake,
        };
        for (name, value) in [
            ("TRADINX_MONGODB_URI", uri),
            ("TRADINX_CIRRUS_API", site.fake.url().as_str()),
            ("TRADINX_CIRRUS_CLIENT_ID", "client-1"),
            ("TRADINX_CIRRUS_CLIENT_SECRET", CLIENT_SECRET),
            ("TRADINX_PUBLIC_URL", &url),
            ("TRADINX_SITE_URL", &url),
            ("TRADINX_TOKEN_KEY", KEY),
            ("TRADINX_LISTEN", &listen.to_string()),
        ] {
            site.set(name, value);
        }
        let socket = site.path("control/c");
        site.set("TRADINX_CONTROL_SOCKET", &socket);
        site
    }

    pub fn set(&mut self, name: &'static str, value: &str) {
        self.settings.insert(name, value.to_string());
    }

    /// Others reach it at `PUBLIC`, through a proxy that is not there in the test.
    pub fn open_to_others(&mut self) {
        self.set("TRADINX_PUBLIC_URL", PUBLIC);
        self.set("TRADINX_CLIENT_IP_HEADER", "x-real-ip");
        let callback = format!("{PUBLIC}auth/callback");
        self.fake.add_app("client-1", CLIENT_SECRET, &callback);
    }

    pub fn get(&self, name: &str) -> &str {
        &self.settings[name]
    }

    pub fn setting(&self, name: &str) -> Option<String> {
        self.settings.get(name).cloned()
    }

    /// Something in the folder of this test.
    pub fn path(&self, name: &str) -> String {
        self.folder.join(name).to_str().unwrap().to_string()
    }

    pub fn db(&self) -> &TestDb {
        self.db.as_ref().unwrap()
    }

    pub fn url(&self) -> Url {
        let url = format!("http://localhost:{}/", self.listen.port());
        Url::parse(&url).unwrap()
    }

    fn settings(&self) -> Vec<(&str, &str)> {
        let settings = self.settings.iter();
        settings
            .map(|(name, value)| (*name, value.as_str()))
            .collect()
    }

    pub async fn run(&self, args: &[&str]) -> Done {
        run(args, &self.settings()).await
    }

    pub fn start(&self) -> Running {
        self.start_with(&["serve"])
    }

    /// A command that goes on.
    pub fn start_with(&self, args: &[&str]) -> Running {
        let mut child = program(args, &self.settings()).spawn().unwrap();
        let log = Arc::<Mutex<String>>::default();
        let outputs: [Box<dyn Read + Send>; 2] = [
            Box::new(child.stdout.take().unwrap()),
            Box::new(child.stderr.take().unwrap()),
        ];
        for output in outputs {
            let log = log.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(output).lines() {
                    *log.lock().unwrap() += &(line.unwrap() + "\n");
                }
            });
        }
        Running { child, log }
    }

    /// The service is in charge.
    pub async fn started(&self) -> Running {
        let service = self.start();
        in_charge(self.listen).await;
        service
    }

    /// Whether it worked.
    pub async fn log_in_as(&self, user: &str) -> bool {
        let (_, page) = self.after_login(user).await;
        page == self.url()
    }

    pub async fn log_in(&self) -> Browser {
        let (browser, page) = self.after_login(USER).await;
        assert_eq!(page, self.url());
        browser
    }

    /// The browser, and where it is then.
    async fn after_login(&self, user: &str) -> (Browser, Url) {
        let mut browser = Browser::new(self.url());
        let login = browser.open("/auth/start").await.to();
        let back = self.fake.approve(user, &login);
        let back = back.as_str().replace(PUBLIC, self.url().as_str());
        let done = browser.open(&back).await;
        (browser, done.to())
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

pub struct Running {
    child: Child,
    log: Arc<Mutex<String>>,
}

impl Running {
    /// Everything that it wrote until now, errors included.
    pub fn log(&self) -> String {
        self.log.lock().unwrap().clone()
    }

    /// `TERM` is what Docker sends, and `INT` is Ctrl-C.
    pub fn signal(&self, name: &str) {
        let mut kill = Command::new("kill");
        kill.args([&format!("-{name}"), &self.child.id().to_string()]);
        assert!(kill.status().unwrap().success());
    }

    pub fn is_over(&mut self) -> bool {
        self.child.try_wait().unwrap().is_some()
    }

    /// The exit code. None when a signal has killed it.
    pub async fn ended(&mut self) -> Option<i32> {
        let began = Instant::now();
        loop {
            if let Some(status) = self.child.try_wait().unwrap() {
                return status.code();
            }
            assert!(began.elapsed() < LONGEST_WAIT, "it goes on: {}", self.log());
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub async fn stop(mut self) -> Option<i32> {
        self.signal("TERM");
        self.ended().await
    }

    pub async fn kill(mut self) {
        self.child.kill().unwrap();
        self.ended().await;
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}
