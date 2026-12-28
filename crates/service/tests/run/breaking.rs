//! A task breaks off in the middle of its work, as a fault in the program would
//! make it. It starts again, and nothing waits for it for ever.

use tradinx::alerts::AlertKind;
use tradinx_core::Side;

use crate::house::*;
use crate::world::USER;

const FEED: &str = "tradinx_cirrus::stream";

async fn broke_off(house: &House, function: &'static str) {
    house.world.time.break_off(function);
    let what = format!("{function} did not break off");
    house
        .pass_until(&what, || async { !house.world.time.is_to_break(function) })
        .await;
}

/// Exits that wait for their account are only followed by its own loop.
#[tokio::test]
async fn the_loop_of_the_exits_starts_again() {
    let (house, _service) = House::holding("break_exits", &["F1"], 75).await;
    broke_off(&house, "exits::follow::follow_exits").await;
    // It breaks off again, so it was started again.
    broke_off(&house, "exits::follow::follow_exits").await;
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
}

#[tokio::test]
async fn the_loop_of_the_entries_starts_again() {
    let (house, _service) = House::on("break_entries", &["F1"]).await;
    broke_off(&house, "entries::follow::follow_entries").await;
    broke_off(&house, "entries::follow::follow_entries").await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
}

#[tokio::test]
async fn the_task_of_the_user_starts_again() {
    let (house, _service) = House::holding("break_user", &["F1"], 75).await;
    broke_off(&house, "UserLoop>::tick").await;
    house.lead(Side::Sell, 75);
    house
        .pass_until("the exit is forgotten", || async {
            house.held("F1").await == 0
        })
        .await;
}

/// The accounts are asked for beside the loop, one time after the other.
#[tokio::test]
async fn a_read_beside_the_loop_that_breaks_off_is_made_again() {
    let (house, _service) = House::on("break_aside", &["F1"]).await;
    house.looked_at().await;
    broke_off(&house, "look_at_accounts_when_due::{closure#1}").await;
    house.looked_at().await;
}

/// The same for a setup that waits for a look at its lead.
#[tokio::test]
async fn turning_on_goes_on_after_a_read_that_breaks_off() {
    let house = House::new("break_turning", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.world.time.break_off("user::begin::read_lead");
    house.turn_on(&service, "S1").await;
    assert!(!house.world.time.is_to_break("user::begin::read_lead"));
}

/// It breaks off while it is open, and each new one before it says anything. So
/// nobody says that the feed is lost.
#[tokio::test]
async fn a_feed_that_breaks_off_counts_as_lost() {
    let (house, _service) = House::holding("break_feed", &["F1"], 75).await;
    house.world.time.break_off_always(FEED);
    let mark = "x".repeat(logs::BREAKING_BYTES);
    logs::break_off_at_the_mark();
    house.fake().send_raw(USER, &mark);

    house
        .pass_until("the user is not told", || async {
            house.alert(AlertKind::FeedLost).await.is_some()
        })
        .await;

    house.world.time.break_nothing_off();
    house
        .pass_until("the feed does not come back", || async {
            house.alert(AlertKind::FeedLost).await.is_none()
        })
        .await;
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
}

/// A log that breaks off whoever writes a certain line.
mod logs {
    use std::io::{self, Write};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Once;

    /// How long the message is that no other test sends.
    pub const BREAKING_BYTES: usize = 4_321;
    static START: Once = Once::new();
    static IS_SET: AtomicBool = AtomicBool::new(false);

    struct Writer;

    impl Write for Writer {
        fn write(&mut self, line: &[u8]) -> io::Result<usize> {
            let mark = format!("bytes={BREAKING_BYTES}");
            let is_marked = String::from_utf8_lossy(line).contains(&mark);
            // Only once: the thread keeps the line, and writes it with the next.
            if is_marked && IS_SET.swap(false, Ordering::SeqCst) {
                panic!("a test breaks off the feed");
            }
            Ok(line.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    pub fn break_off_at_the_mark() {
        IS_SET.store(true, Ordering::SeqCst);
        START.call_once(|| {
            let logs = tracing_subscriber::fmt().with_max_level(tracing::Level::WARN);
            logs.with_ansi(false).with_writer(|| Writer).init();
        });
    }
}
