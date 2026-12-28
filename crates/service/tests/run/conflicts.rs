//! Followers write into the same book while an order of the lead is saved.

use std::time::{Duration, Instant};

use mongodb::bson::{doc, Document};
use tokio::task::JoinHandle;
use tradinx_core::Side;

use crate::failing::{holds, two_setups, until_told};
use crate::house::*;

/// Longer than the tries take when they do not wait in between, and shorter than
/// their waits.
const BUSY: Duration = Duration::from_millis(700);

/// Others save the book of S1 again and again. Gives how often they did.
fn others_write(house: &House) -> JoinHandle<u32> {
    let rows = house.world.db.raw.collection::<Document>("books");
    let change = doc! { "$inc": { "version": 1, "book.version": 1 } };
    let began = Instant::now();
    tokio::spawn(async move {
        let mut writes = 0;
        while began.elapsed() < BUSY {
            let write = rows.update_one(doc! { "setup_id": "S1" }, change.clone());
            write.await.unwrap();
            writes += 1;
        }
        writes
    })
}

#[tokio::test]
async fn an_order_outlasts_many_changes_of_its_book() {
    let (house, mut service) = House::on("busy_book", &["F1"]).await;
    service.told();
    let writing = others_write(&house);
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    assert!(writing.await.unwrap() > 50);
    assert_eq!(service.told(), []);
}

/// The accounts of S1 are not listed any more, so nothing of it can be saved.
/// That never ends by itself.
#[tokio::test]
async fn a_conflict_that_never_ends_leaves_the_others_alone() {
    let (house, _service) = two_setups("lasting_conflict").await;
    let rows = house.world.db.raw.collection::<Document>("setup_accounts");
    let of_s1 = rows.delete_many(doc! { "setup_id": "S1" }).await.unwrap();
    assert!(of_s1.deleted_count > 0);

    house.lead(Side::Sell, 75);
    house.lead_of("L2", INSTRUMENT, Side::Sell, 75);

    holds(&house, "F2", 0).await;
    until_told(&house, true).await;
    assert_eq!(house.position("F1"), 75);
}
