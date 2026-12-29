//! What is read to be shown.

use mongodb::bson::{doc, Document};

use crate::copies::with_copies;
use crate::mongo::TestDb;
use crate::samples::{save, saved_book, step, USER};

#[tokio::test]
async fn the_newest_copies_come_in_their_order() {
    let (db, lease, book, first) = with_copies("watch_newest").await;
    let second = step(&book, "f2", 30);
    save(&db, &lease, &second).await;
    assert!(saved_book(&db).await.version > book.version);
    let all: Vec<_> = first.iter().chain(&second.copies).cloned().collect();
    assert!(first.len() > 1 && second.copies.len() > 1);

    let newest = |most| db.store.newest_copies(USER, most);
    assert_eq!(newest(100).await.unwrap(), all);
    assert_eq!(newest(3).await.unwrap(), all[all.len() - 3..]);
    let of_another = db.store.newest_copies("U2", 100).await.unwrap();
    assert!(of_another.is_empty());
}

/// Somebody whose access was removed is still named, or nobody would see what
/// is open.
#[tokio::test]
async fn everybody_who_has_logged_in_is_named() {
    let db = TestDb::new("watch_connected").await;
    assert!(db.store.connected_users().await.unwrap().is_empty());
    let rows = db.raw.collection::<Document>("connections");
    for user in ["U2", "U1"] {
        let row = doc! { "_id": user, "tokens": null };
        rows.insert_one(row).await.unwrap();
    }
    let users = db.store.connected_users().await.unwrap();
    assert_eq!(users, ["U1", "U2"]);
}
