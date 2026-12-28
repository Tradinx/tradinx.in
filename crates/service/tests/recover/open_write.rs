//! The service dies in the middle of a write. Nobody ends that transaction, and
//! until MongoDB does, nobody else can write into the same book.

use std::time::{Duration, Instant};

use mongodb::bson::doc;
use tokio::time::sleep;
use tradinx_core::Side;

use crate::house::*;

/// From the crash to the exit, when the service starts again at once. The lease
/// lasts for 15 seconds, and MongoDB ends the write before that. It takes about 16,
/// and the rest is for a computer that is busy.
const LONGEST: Duration = Duration::from_secs(25);
/// Only so that a wait of any length ends.
const GIVEN_UP: Duration = Duration::from_secs(200);

/// A write into the book of S1 has begun and has not ended.
async fn is_book_locked(house: &House) -> bool {
    let update = doc! {
        "update": "books",
        "updates": [{ "q": { "setup_id": "S1" }, "u": { "$inc": { "tried": 1 } } }],
        "maxTimeMS": 200,
    };
    house.world.db.raw.run_command(update).await.is_err()
}

async fn second_by_second(house: &House, seconds: u64) {
    for _ in 0..seconds {
        sleep(Duration::from_secs(1)).await;
        house.world.time.pass(1);
    }
}

/// Here the time of the service passes as fast as that of MongoDB.
#[tokio::test]
async fn an_exit_does_not_wait_long_for_a_write_that_nobody_ends() {
    let (house, service) = House::holding("open_write", &["F1"], 75).await;
    // The fill is saved after the book, in the same transaction.
    let slow = doc! { "blockConnection": true, "blockTimeMS": 1000 };
    let turn = house.world.db.fail("alwaysOn", "insert", slow).await;
    house.lead(Side::Buy, 75);
    house.world.db.until_failed(&turn).await;
    let died = Instant::now();
    service.kill();
    house.world.db.stop_failing(turn).await;
    house.lead(Side::Sell, 150);
    let sent = house.sends();
    let _service = house.start().await;
    // Longer than the insert is held up.
    second_by_second(&house, 2).await;
    assert!(is_book_locked(&house).await);

    while house.sends() == sent && died.elapsed() < GIVEN_UP {
        second_by_second(&house, 1).await;
    }

    let waited = died.elapsed();
    println!("the exit was sent {waited:?} after the crash");
    house.until_held("F1", 0).await;
    assert_eq!(house.position("F1"), 0);
    assert!(waited < LONGEST, "{waited:?}");
}
