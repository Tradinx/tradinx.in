//! The commands against the whole service, over the real socket. They need
//! Docker.

mod backup;
#[allow(dead_code)]
#[path = "../login/browser.rs"]
mod browser;
mod commands;
#[allow(dead_code)]
#[path = "../run/house.rs"]
mod house;
mod left_open;
#[allow(dead_code)]
#[path = "../store/mongo.rs"]
mod mongo;
mod turning_on;
mod who;
#[allow(dead_code)]
#[path = "../login/world.rs"]
mod world;

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;
use tradinx::control::client::ask;
use tradinx::control::wire::{Answer, Ask, Question, Refusal};
use tradinx::control::{open, serve, Desk, Limits};
use tradinx_cirrus::{http_client, Cirrus, Timeouts};
use url::Url;

use house::{House, Service};

/// What the shared `mongo` needs from the test program.
mod samples {
    use chrono::{DateTime, Utc};

    /// A Friday, 10:30 in India.
    pub fn now() -> DateTime<Utc> {
        "2027-01-15T05:00:00.123456789Z".parse().unwrap()
    }
}

/// The socket of a running service.
struct Office {
    path: PathBuf,
    stop: CancellationToken,
    serving: JoinHandle<()>,
}

impl Office {
    fn open(house: &House, service: &Service) -> Office {
        Office::with(house, service, Limits::default())
    }

    fn with(house: &House, service: &Service, limits: Limits) -> Office {
        let name = house.world.db.raw.name();
        let name = format!("tdx-{}-{name}/c", std::process::id());
        let path = std::env::temp_dir().join(name);
        let (world, http) = (&house.world, http_client(Timeouts::default()));
        let desk = OnceLock::from(Desk {
            runner: service.runner.clone(),
            store: house.store().clone(),
            cirrus: Cirrus::new(world.fake.url(), http.unwrap()),
            tokens: world.tokens.clone(),
            clock: world.time.still(),
            paper_only: house.paper_only,
            login_page: Url::parse("http://localhost:8080/auth/start").unwrap(),
        });
        let (socket, stop) = (open(&path).unwrap(), CancellationToken::new());
        let serving = serve(socket, Arc::new(desk), limits, stop.clone());
        Office {
            path,
            stop,
            serving: tokio::spawn(serving),
        }
    }

    /// Goes on without the test, so that time can pass meanwhile.
    fn begin(&self, what: Ask) -> JoinHandle<Answer> {
        let path = self.path.clone();
        tokio::spawn(async move { ask_as(&path, None, what).await })
    }

    async fn ask(&self, what: Ask) -> Answer {
        ask_as(&self.path, None, what).await
    }

    async fn refusal(&self, what: Ask) -> Refusal {
        refused(self.ask(what).await)
    }
}

impl Drop for Office {
    fn drop(&mut self) {
        self.stop.cancel();
        let _ = std::fs::remove_dir_all(self.path.parent().unwrap());
    }
}

async fn ask_as(path: &Path, user: Option<&str>, ask_for: Ask) -> Answer {
    let question = Question {
        user: user.map(String::from),
        ask: ask_for,
    };
    ask(path, &question, || {}).await.unwrap()
}

fn refused(answer: Answer) -> Refusal {
    match answer {
        Answer::Refused(refusal) => refusal,
        other => panic!("it was done: {other:?}"),
    }
}

fn turn_on() -> Ask {
    Ask::TurnOn {
        setup_id: "S1".into(),
        leave_open: false,
    }
}

fn turn_off(leave_open: bool) -> Ask {
    Ask::TurnOff {
        setup_id: "S1".into(),
        leave_open,
    }
}
