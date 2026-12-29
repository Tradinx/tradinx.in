//! Exits against the fake Cirrus and a real MongoDB. They need Docker.
//!
//! The time stands still until the code waits. Each wait also brings the feed.

mod again;
mod as_told;
mod aside;
mod behind;
#[allow(dead_code)]
#[path = "../login/browser.rs"]
mod browser;
mod buy_backs;
mod by_hand;
mod converted;
#[allow(dead_code)]
#[path = "../entries/desk.rs"]
mod desk;
mod endings;
mod found;
mod found_gone;
mod gate;
#[path = "../entries/keeper.rs"]
mod keeper;
mod late;
mod live;
mod lost;
mod meanwhile;
mod midnight;
#[allow(dead_code)]
#[path = "../store/mongo.rs"]
mod mongo;
mod one_lot;
mod open;
mod open_after_all;
mod order;
mod owed;
mod positions;
mod proof;
mod refusals;
mod restart;
mod room;
mod settled;
mod still_open;
mod stops;
mod unclear;
mod unheard;
mod unseen;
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
