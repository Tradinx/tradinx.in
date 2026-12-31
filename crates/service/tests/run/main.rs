//! The whole service against the fake Cirrus and a real MongoDB. They need
//! Docker.

mod access;
mod access_back;
mod accounts;
mod any_hour;
mod beginning;
mod breaking;
#[allow(dead_code)]
#[path = "../login/browser.rs"]
mod browser;
mod changing;
mod closes;
mod combining;
mod conflicts;
mod converted;
mod copying;
mod cover;
mod daily_loss;
mod day;
mod deleted_days;
mod deleting;
mod differing;
mod done;
mod done_compared;
mod exit_now;
mod exit_seen;
mod failing;
mod feed;
mod holidays;
#[allow(dead_code)]
mod house;
mod kept_prices;
mod last_day;
mod lead_position;
mod lease;
mod leaving;
mod logs;
mod many_ended;
#[allow(dead_code)]
#[path = "../store/mongo.rs"]
mod mongo;
mod named_units;
mod not_off;
mod old_units;
mod own_units;
mod paper;
mod partly;
mod pausing;
mod reader;
mod record;
mod repeats;
mod shares;
mod stops;
mod taking_over;
mod told_twice;
mod turning;
mod unclear;
mod unreadable;
mod unreadable_day;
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
