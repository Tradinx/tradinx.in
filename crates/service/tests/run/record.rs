//! Writing the live feed down while it is copied.

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::Value;
use tradinx::names::Names;
use tradinx::record::Recorder;
use tradinx_core::Side;

use crate::house::*;
use crate::logs;
use crate::world::USER;

const LONGEST_HANG: Duration = Duration::from_secs(40);

fn folder(name: &str) -> PathBuf {
    let name = format!("tradinx-feed-{}-{name}", std::process::id());
    let folder = std::env::temp_dir().join(name);
    let _ = fs::remove_dir_all(&folder);
    folder
}

async fn recorded(house: &mut House, folder: &std::path::Path) -> (Service, Arc<Recorder>) {
    let recorder = Recorder::start(
        folder.to_path_buf(),
        Names::open(),
        house.world.time.still(),
    );
    house.recorder = Some(recorder.clone());
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    (service, recorder)
}

#[tokio::test]
async fn every_message_is_written_down_without_the_token() {
    let folder = folder("all");
    let mut house = House::new("record_all", &["F1"]).await;
    let (service, recorder) = recorded(&mut house, &folder).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    let token = house.world.newest_access();
    let note = format!(r#"{{"type":"note","text":"{token}"}}"#);
    house.fake().send_message(USER, &note);
    house.caught_up().await;
    service.stop().await;
    recorder.stop();

    let file = folder.join(format!("{}-2027-01-15.jsonl", USER.replace('-', "%2D")));
    let text = fs::read_to_string(file).unwrap();
    assert!(!text.contains(&token));
    let rows = text.lines().map(|line| serde_json::from_str(line).unwrap());
    let messages = rows.map(|row: Value| {
        assert!(row["at"].as_str().unwrap().starts_with("2027-01-15T05:"));
        serde_json::from_str(row["message"].as_str().unwrap()).unwrap()
    });
    let messages: Vec<Value> = messages.collect();
    let has = |kind: &str| messages.iter().any(|message| message["type"] == kind);
    for kind in ["hello", "snapshot", "snapshot_done", "order_update", "note"] {
        assert!(has(kind), "{kind} is missing");
    }
    assert_eq!(recorder.dropped(), 0);
    fs::remove_dir_all(folder).unwrap();
}

/// The name of the folder is one of a file.
#[tokio::test]
async fn copying_goes_on_when_nothing_can_be_written() {
    logs::begin();
    let folder = folder("no_folder");
    fs::write(&folder, "a file").unwrap();
    let mut house = House::new("record_none", &["F1"]).await;
    let (service, recorder) = recorded(&mut house, &folder).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    service.stop().await;
    recorder.stop();
    let dropped = recorder.dropped();
    assert!(dropped > 3, "{dropped}");
    // Another test has a slow disk.
    let mut said = logs::with("are not recorded; copying goes on");
    said.retain(|line| !line.contains("too slow"));
    assert_eq!(said.len(), 1, "{said:?}");
    let count = format!("were not recorded dropped={dropped}\n");
    assert_eq!(logs::with(&count).len(), 1);
    fs::remove_file(folder).unwrap();
}

/// Nobody reads the other end of the pipe that is in place of the file, so the
/// first write never ends.
#[tokio::test]
async fn copying_does_not_wait_for_a_disk_that_hangs() {
    let folder = folder("hangs");
    fs::create_dir_all(&folder).unwrap();
    let file = folder.join(format!("{}-2027-01-15.jsonl", USER.replace('-', "%2D")));
    let made = Command::new("mkfifo").arg(&file).status().unwrap();
    assert!(made.success());
    // If somebody waits for the disk after all, this ends it, and the test fails.
    let (pipe, began) = (file.clone(), Instant::now());
    std::thread::spawn(move || {
        std::thread::sleep(LONGEST_HANG);
        let _ = fs::read(pipe);
    });
    let mut house = House::new("record_hangs", &["F1"]).await;
    let (service, recorder) = recorded(&mut house, &folder).await;
    for _ in 0..5000 {
        house.fake().send_message(USER, r#"{"type":"note"}"#);
    }
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    assert!(recorder.dropped() > 0);
    service.stop().await;
    let stopped = Instant::now();
    recorder.stop();
    assert!(stopped.elapsed().as_secs() < 5);
    assert!(began.elapsed() < LONGEST_HANG, "the copying has waited");
    fs::remove_dir_all(folder).unwrap();
}
