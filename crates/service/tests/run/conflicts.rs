//! Followers write into the same book while an order of the lead is saved.

use std::time::{Duration, Instant};

use mongodb::bson::{doc, Document};
use tokio::task::JoinHandle;
use tradinx_core::Side;

use crate::house::*;

/// Longer than 50 tries take that do not wait in between.
const BUSY: Duration = Duration::from_millis(1500);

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
    assert!(writing.await.unwrap() > 100);
    assert_eq!(service.told(), []);
}
