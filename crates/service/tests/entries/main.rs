//! Entries against the fake Cirrus and a real MongoDB. They need Docker.
//!
//! The time stands still until a test moves it, or until the code waits.

mod accounts;
mod average;
#[allow(dead_code)]
#[path = "../login/browser.rs"]
mod browser;
mod checks;
mod clock;
mod cover;
mod desk;
mod feed;
mod gate;
mod keeper;
mod late;
mod live;
mod lookups;
mod markets;
#[allow(dead_code)]
#[path = "../store/mongo.rs"]
mod mongo;
mod paper;
mod parts;
mod pricing;
mod refusals;
mod sending;
mod unfilled;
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
