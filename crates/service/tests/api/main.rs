//! The API of the site against the whole service. They need Docker.

mod acts;
mod alerts;
#[allow(dead_code)]
#[path = "../login/browser.rs"]
mod browser;
mod copies;
mod cover;
mod disconnect;
mod guard;
#[allow(dead_code)]
#[path = "../run/house.rs"]
mod house;
#[allow(dead_code)]
#[path = "../store/mongo.rs"]
mod mongo;
mod open_units;
mod others;
mod secrets;
mod setups;
mod shown;
mod site;
mod starts;
mod states;
mod unreadable;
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
