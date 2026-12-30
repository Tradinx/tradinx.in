//! The last prices of a user, which outlive the service.

use mongodb::bson::{doc, Document};
use rust_decimal_macros::dec;
use tradinx::prices::KeptPrice;
use tradinx_core::InstrumentId;

use crate::mongo::TestDb;

fn of(instrument: &str) -> KeptPrice {
    KeptPrice {
        instrument: InstrumentId(instrument.into()),
        day: "2027-01-15".parse().unwrap(),
        price: dec!(101.05),
        seen_on: "2027-01-18".parse().ok(),
        earlier: Some(dec!(99.5)),
        earlier_seen_on: "2027-01-14".parse().ok(),
    }
}

#[tokio::test]
async fn the_last_prices_of_a_user_replace_those_before() {
    let db = TestDb::new("prices").await;
    assert_eq!(db.store.prices("user-a").await, Ok(Vec::new()));
    let both = [of("I1"), of("I2")];
    db.store.save_prices("user-a", &both).await.unwrap();
    db.store.save_prices("user-b", &[of("I3")]).await.unwrap();
    assert_eq!(db.store.prices("user-a").await, Ok(both.to_vec()));

    db.store.save_prices("user-a", &[of("I2")]).await.unwrap();

    assert_eq!(db.store.prices("user-a").await, Ok(vec![of("I2")]));
    assert_eq!(db.store.prices("user-b").await, Ok(vec![of("I3")]));
}

/// They only say where a loss begins, so the service goes on without them.
#[tokio::test]
async fn prices_that_cannot_be_read_are_like_none() {
    let db = TestDb::new("prices_broken").await;
    db.store.save_prices("user-a", &[of("I1")]).await.unwrap();
    let rows = db.raw.collection::<Document>("prices");
    let broken = doc! { "$set": { "prices": 9 } };
    rows.update_one(doc! {}, broken).await.unwrap();
    assert_eq!(db.store.prices("user-a").await, Ok(Vec::new()));

    db.store.save_prices("user-a", &[of("I2")]).await.unwrap();

    assert_eq!(db.store.prices("user-a").await, Ok(vec![of("I2")]));
}

/// It did not know on which day a price was seen last.
#[tokio::test]
async fn prices_of_an_older_version_can_be_read() {
    let db = TestDb::new("prices_older").await;
    db.store.save_prices("user-a", &[of("I1")]).await.unwrap();
    let rows = db.raw.collection::<Document>("prices");
    let older = doc! { "$unset": { "prices.0.seen_on": "", "prices.0.earlier_seen_on": "" } };
    rows.update_one(doc! {}, older).await.unwrap();

    let wanted = KeptPrice {
        seen_on: None,
        earlier_seen_on: None,
        ..of("I1")
    };
    assert_eq!(db.store.prices("user-a").await, Ok(vec![wanted]));
}
