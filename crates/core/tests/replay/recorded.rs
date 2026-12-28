//! Every line of every recording, with one to four followers, with and without
//! breaks of the feed, and with copies that fill at once or badly.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::checks::Failure;
use crate::history::History;
use crate::measures::{unlucky, Unlucky};
use crate::player::Given;
use crate::recording::Line;
use crate::shrink::smallest;
use crate::ways::{play_way, ways, Way};

const FOLDER: &str = "TRADINX_RECORDINGS";

/// One line of a file.
struct Day {
    file: String,
    name: String,
    history: History,
    seed: u64,
}

fn read(folder: &str) -> Vec<Day> {
    let entries = std::fs::read_dir(folder).expect("the folder of the recordings can be read");
    let paths = entries.map(|entry| entry.unwrap().path());
    let is_recording = |path: &PathBuf| path.extension().is_some_and(|end| end == "jsonl");
    let mut paths: Vec<PathBuf> = paths.filter(is_recording).collect();
    paths.sort();
    let mut days = Vec::new();
    for path in paths {
        let file = path.file_stem().unwrap().to_string_lossy().into_owned();
        let text = std::fs::read_to_string(&path).unwrap();
        days.extend(text.lines().map(|line| day(&file, line)));
    }
    days
}

fn day(file: &str, line: &str) -> Day {
    let line: Line = serde_json::from_str(line).unwrap_or_else(|error| panic!("{file}: {error}"));
    let name = format!("{file}, account {}, day {}", line.account, line.day);
    let history = line.history();
    Day {
        file: file.to_string(),
        history: history.unwrap_or_else(|error| panic!("{name}: {error}")),
        name,
        seed: u64::from(line.account) << 32 | u64::from(line.day),
    }
}

#[derive(Default)]
struct Total {
    days: usize,
    updates: usize,
    /// Copies of the plain way, by what they are.
    copies: BTreeMap<String, usize>,
    unlucky: Unlucky,
    time: Duration,
    slowest: Duration,
}

impl Total {
    fn add(&mut self, history: &History, given: &[Given], time: Duration) {
        self.days += 1;
        self.updates += history.updates.len();
        for copy in given {
            let name = match copy.reason {
                None if copy.is_entry => "entries".to_string(),
                None => "exits".to_string(),
                Some(reason) => format!("{reason:?}"),
            };
            *self.copies.entry(name).or_default() += 1;
        }
        let unlucky = unlucky(history, given, "same");
        self.unlucky.entered += unlucky.entered;
        self.unlucky.turned += unlucky.turned;
        self.unlucky.taken_back += unlucky.taken_back;
        self.time += time;
        self.slowest = self.slowest.max(time);
    }
}

/// Which day failed, how it was played, and why.
type Failed = (usize, Way, Failure);

/// Plays the days on all processors.
fn play_all(days: &[Day]) -> (BTreeMap<String, Total>, Vec<Failed>) {
    let (totals, failures) = (Mutex::new(BTreeMap::new()), Mutex::new(Vec::new()));
    let next = AtomicUsize::new(0);
    let play_next = || {
        let place = next.fetch_add(1, Ordering::Relaxed);
        let day = days.get(place)?;
        let (began, mut plain) = (Instant::now(), Vec::new());
        for (number, way) in ways(day.seed).into_iter().enumerate() {
            match play_way(&day.history, way) {
                Ok(outcome) if number == 0 => plain = outcome.given,
                Ok(_) => {}
                Err(failure) => failures.lock().unwrap().push((place, way, failure)),
            }
        }
        let time = began.elapsed();
        let mut totals = totals.lock().unwrap();
        let total: &mut Total = totals.entry(day.file.clone()).or_default();
        total.add(&day.history, &plain, time);
        Some(())
    };
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| while play_next().is_some() {});
        }
    });
    (totals.into_inner().unwrap(), failures.into_inner().unwrap())
}

/// Not hidden by the test runner, unlike `eprintln`.
fn say(text: &str) {
    let line = format!("{text}\n");
    std::io::stderr().write_all(line.as_bytes()).unwrap();
}

/// Each kind of failure once, with the smallest history that shows it.
fn say_failures(days: &[Day], failures: &[Failed]) {
    let mut kinds: BTreeMap<&str, Vec<&Failed>> = BTreeMap::new();
    for failed in failures {
        kinds.entry(failed.2.check).or_default().push(failed);
    }
    for (check, cases) in kinds {
        let size = |failed: &&&Failed| days[failed.0].history.updates.len();
        let (place, way, _) = cases.iter().min_by_key(size).unwrap();
        let day = &days[*place];
        let kind = |history: &History| play_way(history, *way).err().map(|f| f.check);
        let small = smallest(&day.history, kind);
        let detail = play_way(&small, *way).unwrap_err().detail;
        let count = cases.len();
        say(&format!("FAILED {count} times: {check}"));
        say(&format!("  {}, {way:?}: {detail}\n{small}", day.name));
    }
}

#[test]
fn recorded_histories_are_copied_right() {
    let Some(folder) = std::env::var_os(FOLDER) else {
        say(&format!(
            "LEFT OUT: recorded histories, because {FOLDER} is not set"
        ));
        return;
    };
    let days = read(&folder.to_string_lossy());
    assert!(!days.is_empty(), "no recordings in {FOLDER}");
    let began = Instant::now();
    let (totals, failures) = play_all(&days);
    for (file, total) in &totals {
        say(&format!(
            "{file}: {} days, {} updates, {:?}, {:?}, {:.1?} a day, slowest {:.1?}",
            total.days,
            total.updates,
            total.copies,
            total.unlucky,
            total.time / total.days as u32,
            total.slowest,
        ));
    }
    say(&format!("{} days in {:.1?}", days.len(), began.elapsed()));
    say_failures(&days, &failures);
    assert!(failures.is_empty(), "{} failures", failures.len());
}
