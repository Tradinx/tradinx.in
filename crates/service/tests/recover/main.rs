//! The service is killed at any point and starts again. They need Docker.

#[allow(dead_code)]
#[path = "../login/browser.rs"]
mod browser;
#[allow(dead_code)]
#[path = "../run/house.rs"]
mod house;
#[allow(dead_code)]
#[path = "../store/mongo.rs"]
mod mongo;
mod open_write;
mod stops;
mod taken_up;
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
