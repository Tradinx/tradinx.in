//! Login, sessions and token refresh, against the fake Cirrus and a real
//! MongoDB. They need Docker.

mod browser;
mod callback;
mod crash;
mod ended_sessions;
mod keys;
mod late;
mod life;
mod logs;
mod made_up;
mod many_ended;
#[allow(dead_code)]
#[path = "../store/mongo.rs"]
mod mongo;
mod outage;
mod process;
mod refresh;
mod renew;
mod sealed;
mod secrets;
mod session;
mod start;
mod world;

/// What the shared `mongo` needs from the test program.
mod samples {
    use chrono::{DateTime, Utc};

    pub fn now() -> DateTime<Utc> {
        "2027-01-15T05:00:00.123456789Z".parse().unwrap()
    }
}
