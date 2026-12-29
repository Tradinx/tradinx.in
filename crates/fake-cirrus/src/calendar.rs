//! The calendar of the markets. Like the real one it says which exchanges a day
//! is about, and no hours.

use std::collections::HashMap;

use serde::Serialize;
use serde_json::{json, Value};

use crate::reply::{failure, success, Reply};
use crate::world::World;
use crate::FakeCirrus;

#[derive(Default)]
pub struct Calendar {
    days: Vec<Day>,
    is_lost: bool,
}

#[derive(Clone, Serialize)]
struct Day {
    /// `YYYY-MM-DD`, so the order of the texts is the order of the days.
    date: String,
    #[serde(rename = "type")]
    kind: String,
    status: &'static str,
    detail: Value,
}

pub fn calendar(world: &World, query: &HashMap<String, String>) -> Result<Reply, Reply> {
    if world.calendar.is_lost {
        let text = "market data is off on this server";
        return Err(failure("research_unavailable", text, None));
    }
    let asked = |name: &str| query.get(name).map(String::as_str);
    let is_asked = |day: &&Day| {
        let kinds = asked("types").map(|kinds| kinds.split(',').any(|kind| kind == day.kind));
        kinds.unwrap_or(true)
            && asked("from").is_none_or(|from| day.date.as_str() >= from)
            && asked("to").is_none_or(|to| day.date.as_str() <= to)
    };
    let days: Vec<&Day> = world.calendar.days.iter().filter(is_asked).collect();
    Ok(success(json!({
        "events": days,
        "sources": ["fake"],
        "as_of": world.time_of_day(),
    })))
}

impl FakeCirrus {
    /// An event of the calendar for these exchanges, for example a `holiday`.
    pub fn add_market_day(&self, date: &str, kind: &str, exchanges: &[&str]) {
        self.world().calendar.days.push(Day {
            date: date.into(),
            kind: kind.into(),
            status: "upcoming",
            detail: json!({ "exchanges": exchanges }),
        });
    }

    /// The calendar cannot be read until this is taken back.
    pub fn lose_calendar(&self, is_lost: bool) {
        self.world().calendar.is_lost = is_lost;
    }
}
