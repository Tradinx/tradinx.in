//! `tradinx serve`: the login page, the API of the site, the health check, the socket
//! of the commands and the copying, from the start to the stop.

mod connections;
mod database;
mod pages;
mod web;

use std::net::{SocketAddr, TcpListener};
use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use std::{fmt, io};

use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver};
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tradinx_cirrus::{http_client, Budget, Cirrus, FeedTimings, OAuth, Timeouts};
use tradinx_core::Secret;

use crate::clock::Clock;
use crate::config::Config;
use crate::control::{self, Desk, Limits, SocketError};
use crate::crypto::Sealer;
use crate::login::{start_of, Login, LoginParts};
use crate::names::Names;
use crate::random::hash;
use crate::record::Recorder;
use crate::run::{Notice, Runner, RunnerParts, Timings};
use crate::store::Store;
use crate::tokens::Tokens;
use crate::web::{Api, ApiParts};
use pages::Pages;

/// The parts that can break off.
const WEB: &str = "the web server";
const COPYING: &str = "the copying";
/// For the web requests that have begun. The end of a login asks Cirrus twice, for
/// at most 10 seconds each, and once for 3.
const WEB_STOP: Duration = Duration::from_secs(25);
/// For the answers that there is no database yet.
const AWAY_STOP: Duration = Duration::from_secs(1);
/// For the answers to commands, once the copying has stopped.
const CONTROL_STOP: Duration = Duration::from_secs(5);

/// Why the service did not start.
#[derive(Debug)]
pub enum ServeError {
    Socket(SocketError),
    /// The folder of the built site.
    Site(PathBuf, io::Error),
    Listen(SocketAddr, io::Error),
    DatabaseAddress,
    Key,
    Https,
    /// A part of it ended by itself, so all of it ends. Docker starts it again.
    Broken(&'static str),
}

impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServeError::Socket(error) => error.fmt(f),
            ServeError::Site(folder, error) => {
                let folder = folder.display();
                write!(f, "TRADINX_SITE_DIR: {folder} is no built site: {error}.")
            }
            ServeError::Listen(address, error) => write!(
                f,
                "The address {address} cannot be used: {error}. Is another program using it? See \
                 TRADINX_LISTEN."
            ),
            ServeError::DatabaseAddress => {
                write!(f, "TRADINX_MONGODB_URI is no address of a MongoDB.")
            }
            ServeError::Key => write!(f, "TRADINX_TOKEN_KEY is not valid."),
            ServeError::Broken(part) => write!(f, "The service has ended: {part} broke off."),
            ServeError::Https => write!(
                f,
                "The certificates of this computer cannot be read, so Cirrus cannot be reached."
            ),
        }
    }
}

impl std::error::Error for ServeError {}

/// Runs until `stop`. The program gives it the clock of the computer, and only a
/// test another one.
///
/// Then it takes no new request, lets those that have begun come to their end, and
/// gives up the lease last. All limits of the stop together are 55 seconds:
/// `WEB_STOP`, about 25 for the copying, and `CONTROL_STOP`.
pub async fn serve(
    config: Config,
    clock: Clock,
    stop: CancellationToken,
) -> Result<(), ServeError> {
    let read = |folder: &PathBuf| {
        Pages::read(folder).map_err(|error| ServeError::Site(folder.clone(), error))
    };
    let pages = config.site_dir.as_ref().map(read).transpose()?;
    let socket = control::open(&config.control_socket).map_err(ServeError::Socket)?;
    let listen = |error| ServeError::Listen(config.listen, error);
    let listener = TcpListener::bind(config.listen).map_err(listen)?;
    listener.set_nonblocking(true).map_err(listen)?;
    say_what_is_on(&config);

    let (desk, control_stop) = (Arc::new(OnceLock::new()), CancellationToken::new());
    let limits = Limits::default();
    let commands = control::serve(socket, desk.clone(), limits, control_stop.clone());
    let commands = tokio::spawn(commands);
    let store = {
        let ready = CancellationToken::new();
        let away = listener.try_clone().map_err(listen)?;
        let away = web::while_away(away, config.site_url.clone(), ready.clone());
        let away = tokio::spawn(away);
        let store = database::connect(&config, &stop).await?;
        ready.cancel();
        // An open connection that asks nothing must not hold the start up.
        let _ = timeout(AWAY_STOP, away).await;
        store
    };
    if let Some(store) = store {
        let service = Service::new(&config, store, clock)?;
        // Nobody else sets it.
        let _ = desk.set(service.desk(&config));
        let api = service.api(&config);
        service
            .run((listener, api, pages), &stop, control_stop.clone())
            .await?;
    }
    control_stop.cancel();
    if timeout(CONTROL_STOP, commands).await.is_err() {
        tracing::warn!("the stop did not wait for the answer to a command");
    }
    tracing::info!("the service has stopped");
    Ok(())
}

fn say_what_is_on(config: &Config) {
    let address = config.listen;
    tracing::info!(version = env!("CARGO_PKG_VERSION"), %address, "the service has started");
    match config.paper_only {
        true => tracing::info!("paper only: entries go to paper accounts and to no others"),
        false => tracing::warn!("REAL ACCOUNTS ARE ALLOWED: entries go to them with real money"),
    }
    if let Some(folder) = &config.record_dir {
        let folder = folder.display();
        tracing::info!(%folder, "the messages of the live feed are recorded");
    }
}

/// Everything that needs the database.
struct Service {
    parts: RunnerParts,
    runner: Arc<Runner>,
    login: Login,
    notices: UnboundedReceiver<Notice>,
}

impl Service {
    fn new(config: &Config, store: Store, clock: Clock) -> Result<Service, ServeError> {
        let timeouts = Timeouts::default();
        let of_store = clock.clone();
        let store = store.with_clock(move || of_store.now());
        let sealer = Sealer::from_hex(config.token_key.expose()).map_err(|_| ServeError::Key)?;
        let sealer = Arc::new(sealer);
        let http = http_client(timeouts).map_err(|_| ServeError::Https)?;
        let (timings, feed_timings) = (Timings::default(), FeedTimings::default());
        let budget = Budget::new(timings.login_wait.min(feed_timings.login_wait));
        let cirrus = Cirrus::new(config.cirrus_api.clone(), http).with_budget(budget.clone());
        let (id, secret) = (&config.cirrus_client_id, &config.cirrus_client_secret);
        let oauth = OAuth::new(
            config.cirrus_api.clone(),
            id.clone(),
            secret.clone(),
            timeouts,
        );
        let oauth = oauth.map_err(|_| ServeError::Https)?.with_budget(budget);
        let oauth = Arc::new(oauth);
        let tokens = Tokens::new(store.clone(), sealer.clone(), oauth.clone(), clock.clone());
        let login = Login::new(LoginParts {
            public_url: config.public_url.clone(),
            site_url: config.site_url.clone(),
            store: store.clone(),
            sealer,
            oauth,
            cirrus: cirrus.clone(),
            tokens: tokens.clone(),
            clock: clock.clone(),
            client_ip_header: config.client_ip_header.clone(),
        });
        let record = |folder| Recorder::start(folder, Names::new(config), clock.clone());
        let recorder = config.record_dir.clone().map(record);
        let (notices, notified) = unbounded_channel();
        let parts = RunnerParts {
            store,
            cirrus,
            feed_url: config.cirrus_api.clone(),
            feed_timings,
            tokens,
            clock,
            own_app: id.clone(),
            timings,
            paper_only: config.paper_only,
            recorder,
            notices,
        };
        Ok(Service {
            runner: Arc::new(Runner::new(parts.clone())),
            parts,
            login,
            notices: notified,
        })
    }

    fn desk(&self, config: &Config) -> Desk {
        let parts = self.parts.clone();
        Desk {
            runner: self.runner.clone(),
            store: parts.store,
            cirrus: parts.cirrus,
            tokens: parts.tokens,
            clock: parts.clock,
            paper_only: parts.paper_only,
            login_page: start_of(&config.public_url),
        }
    }

    fn api(&self, config: &Config) -> Api {
        Api::new(ApiParts {
            desk: self.desk(config),
            login: self.login.clone(),
            site_url: config.site_url.clone(),
            brokers_url: config.brokers_url.clone(),
            key: Secret::new(hash(&format!(
                "the IDs of accounts: {}",
                config.token_key.expose()
            ))),
        })
    }

    /// Returns when the lease is given up. No command is taken any more once
    /// `stop` is there.
    async fn run(
        self,
        (listener, api, pages): (TcpListener, Api, Option<Pages>),
        stop: &CancellationToken,
        control_stop: CancellationToken,
    ) -> Result<(), ServeError> {
        let runner_stop = CancellationToken::new();
        let (runner, copying_stop) = (self.runner.clone(), runner_stop.clone());
        let mut copying = tokio::spawn(async move { runner.run_all(copying_stop).await });
        let telling = tokio::spawn(log_notices(self.notices));
        let parts = (self.login, api, pages);
        let web = web::serve(listener, parts, self.runner, stop.clone());
        let mut web = tokio::spawn(web);
        // The web server ends at a stop too, so the stop is looked at first.
        let broken = tokio::select! {
            biased;
            () = stop.cancelled() => None,
            _ = &mut web => Some(WEB),
            _ = &mut copying => Some(COPYING),
        };
        if broken.is_none() {
            tracing::info!("the service is asked to stop");
        }
        control_stop.cancel();
        // One that has ended must not be waited for again.
        if broken.is_none() && timeout(WEB_STOP, web).await.is_err() {
            tracing::warn!("the stop did not wait for all web requests");
        }
        runner_stop.cancel();
        // Whatever broke, the lease is given up when that is still possible.
        let is_whole = broken == Some(COPYING) || copying.await.is_ok();
        telling.abort();
        if let Some(recorder) = self.parts.recorder {
            recorder.stop();
        }
        match broken {
            Some(part) => Err(ServeError::Broken(part)),
            None if !is_whole => Err(ServeError::Broken(COPYING)),
            None => Ok(()),
        }
    }
}

/// Until something else brings them to the user, the log of an own copy is where
/// they are seen at once. They are saved too.
async fn log_notices(mut notices: UnboundedReceiver<Notice>) {
    while let Some(Notice { user, alert }) = notices.recv().await {
        let account = alert.account.map(|account| account.0);
        let (kind, setup_id, text) = (alert.kind, alert.setup_id, alert.text);
        tracing::warn!(user, ?kind, setup_id, account, text, "an alert");
    }
}
