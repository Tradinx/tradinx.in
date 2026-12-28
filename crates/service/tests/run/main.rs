//! The whole service against the fake Cirrus and a real MongoDB. They need
//! Docker.

mod access;
mod access_back;
mod accounts;
mod beginning;
mod breaking;
#[allow(dead_code)]
#[path = "../login/browser.rs"]
mod browser;
mod conflicts;
mod copying;
mod deleting;
mod failing;
mod feed;
#[allow(dead_code)]
mod house;
mod lease;
mod logs;
#[allow(dead_code)]
#[path = "../store/mongo.rs"]
mod mongo;
mod repeats;
mod turning;
mod unreadable;
mod waiting;
mod works;
#[allow(dead_code)]
#[path = "../login/world.rs"]
mod world;

/// What the shared `mongo` needs from the test program.
mod samples {
    use chrono::{DateTime, Utc};

    /// A Friday, 10:30 in India.
    pub fn now() -> DateTime<Utc> {
        "2027-01-15T05:00:00.123456789Z".parse().unwrap()
    }
}
