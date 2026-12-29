//! Going back to a backup, as the guide says it.

use mongodb::bson::{doc, Document};
use mongodb::Database;
use tradinx::control::print::answer;
use tradinx::control::wire::Ask;
use tradinx_core::Side;

use crate::house::{House, INSTRUMENT};
use crate::{turn_off, Office};

const GUIDE: &str = include_str!("../../../../docs/run-your-own.md");

type Rows = Vec<(String, Vec<Document>)>;

async fn rows_of(db: &Database, name: &str) -> Vec<Document> {
    let mut found = db.collection(name).find(doc! {}).await.unwrap();
    let mut rows = Vec::new();
    while found.advance().await.unwrap() {
        rows.push(found.deserialize_current().unwrap());
    }
    rows
}

async fn back_up(db: &Database) -> Rows {
    let mut all = Vec::new();
    for name in db.list_collection_names().await.unwrap() {
        let rows = rows_of(db, &name).await;
        all.push((name, rows));
    }
    all
}

async fn restore(db: &Database, backup: &Rows) {
    for (name, rows) in backup {
        let collection = db.collection::<Document>(name);
        collection.delete_many(doc! {}).await.unwrap();
        if !rows.is_empty() {
            collection.insert_many(rows).await.unwrap();
        }
    }
}

/// The change of the command in the guide that turns all setups off.
fn change_in_the_guide() -> Document {
    let begin = "db.setups.updateMany({}, ";
    let (_, rest) = GUIDE.split_once(begin).expect("the guide turns them off");
    let (change, _) = rest.split_once(")'").unwrap();
    serde_json::from_str(change).unwrap()
}

/// The backup counts units as open that were exited long ago, and the lead has none
/// of them any more. With the setup on, TradinX would exit as many again.
#[tokio::test]
async fn going_back_to_a_backup_leaves_the_users_own_units_alone() {
    for (name, open, close) in [
        ("ctl_backup_long", Side::Buy, Side::Sell),
        ("ctl_backup_short", Side::Sell, Side::Buy),
    ] {
        let (house, service) = House::on(name, &["F1"]).await;
        let db = &house.world.db.raw;
        house.lead(open, 75);
        house.until_held("F1", 75 * open.sign()).await;
        house.lead_of("F1", INSTRUMENT, open, 75);
        house.looked_at().await;
        service.stop().await;
        let backup = back_up(db).await;

        let service = house.start().await;
        crate::house::in_charge(&service).await;
        let office = Office::open(&house, &service);
        office.ask(turn_off(true)).await;
        house.lead_of("F1", INSTRUMENT, close, 75);
        house.lead(close, 75);
        house.looked_at().await;
        drop(office);
        service.stop().await;
        restore(db, &backup).await;
        let setups = db.collection::<Document>("setups");
        let done = setups.update_many(doc! {}, change_in_the_guide()).await;
        assert_eq!(done.unwrap().modified_count, 1);

        let service = house.start().await;
        crate::house::in_charge(&service).await;
        house.looked_at().await;
        house.pass(60).await;

        assert_eq!(house.position("F1"), 75 * open.sign());
        let office = Office::open(&house, &service);
        let shown = answer(&office.ask(Ask::Setups).await);
        assert!(shown.contains("Setup S1: off"), "{shown}");
    }
}
