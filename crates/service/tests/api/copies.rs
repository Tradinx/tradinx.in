//! What was copied on a day.

use std::collections::BTreeSet;

use chrono::{DateTime, TimeDelta, Utc};
use mongodb::bson::{doc, Bson, DateTime as BsonDate, Document};
use rust_decimal_macros::dec;
use serde_json::{json, Value};
use tradinx_core::Side;
use tradinx_fake_cirrus::Behaviour;

use crate::house::House;
use crate::site::{holding, open, Site};
use crate::world::USER;

/// Midnight in India before the day of the test, which is 15 January.
fn midnight() -> DateTime<Utc> {
    "2027-01-14T18:30:00Z".parse().unwrap()
}

async fn page(site: &Site, query: &str) -> (Vec<Value>, Option<String>) {
    let page = site.get(&format!("/v1/copies?{query}")).await.done();
    let next = page["next"].as_str().map(String::from);
    (page["rows"].as_array().unwrap().clone(), next)
}

/// All pages, and how many rows each has.
async fn pages(site: &Site, query: &str) -> (Vec<Value>, Vec<usize>) {
    let (mut all, mut sizes, mut next) = (Vec::new(), Vec::new(), None::<String>);
    loop {
        let before = next.map_or(String::new(), |next| format!("&before={next}"));
        let (rows, more) = page(site, &format!("{query}{before}")).await;
        sizes.push(rows.len());
        all.extend(rows);
        next = more;
        if next.is_none() || sizes.len() > 20 {
            return (all, sizes);
        }
    }
}

/// More copies like the one that is there: the setup, the time, and the place among
/// those of this time.
async fn save(house: &House, rows: impl Iterator<Item = (&'static str, DateTime<Utc>, i64)>) {
    let copies = house.world.db.raw.collection::<Document>("copies");
    let like = copies.find_one(doc! {}).await.unwrap().unwrap();
    let rows = rows.enumerate().map(|(number, (setup, at, position))| {
        let (mut row, id) = (like.clone(), format!("made-up-{setup}-{at}-{number}"));
        row.insert("_id", doc! { "user": USER, "id": &id });
        row.insert("setup_id", setup);
        row.insert("created_at", BsonDate::from_millis(at.timestamp_millis()));
        row.insert("position", position);
        let copy = row.get_document_mut("copy").unwrap();
        copy.insert("id", id);
        copy.insert("setup_id", setup);
        copy.insert("created_at", at.to_rfc3339());
        row
    });
    let rows: Vec<_> = rows.collect();
    copies.insert_many(rows).await.unwrap();
}

#[tokio::test]
async fn copies_of_a_day_come_in_pages_without_gaps_or_repeats() {
    let (house, _service, site) = holding("api_pages", &["F1"], 75).await;
    let (own, _) = page(&site, "").await;
    assert_eq!(own.len(), 1);
    let own = own[0]["id"].clone();
    // Three of each moment, two of them in the same place of different setups.
    let of_the_day = (0..240).map(|n| {
        let at = midnight() + TimeDelta::milliseconds(n / 3);
        (
            if n % 3 == 0 { "S2" } else { "S1" },
            at,
            i64::from(n % 3 == 2),
        )
    });
    let before = [1, 1, 5].map(|ms| ("S1", midnight() - TimeDelta::milliseconds(ms), 0));
    let after = midnight() + TimeDelta::days(1);
    save(&house, of_the_day.chain(before).chain([("S1", after, 0)])).await;

    let (rows, sizes) = pages(&site, "day=2027-01-15").await;
    assert_eq!(sizes, [100, 100, 41]);
    let ids: BTreeSet<_> = rows.iter().map(|row| row["id"].as_str().unwrap()).collect();
    assert_eq!(ids.len(), 241, "none comes twice");
    let times: Vec<_> = rows.iter().map(|row| row["at"].as_str().unwrap()).collect();
    let times: Vec<DateTime<Utc>> = times.iter().map(|at| at.parse().unwrap()).collect();
    assert!(
        times.is_sorted_by(|one, next| one >= next),
        "the newest first"
    );
    assert_eq!(
        times.last(),
        Some(&midnight()),
        "midnight in India belongs to the day"
    );
    assert_eq!(rows[0]["id"], own);
    assert_eq!(pages(&site, "").await.0, rows, "without a day it is today");

    let (earlier, sizes) = pages(&site, "day=2027-01-14").await;
    assert_eq!((earlier.len(), sizes.len()), (3, 1));
    assert_eq!(pages(&site, "day=2027-01-16").await.0.len(), 1);

    // One that comes meanwhile moves nothing.
    let (first, next) = page(&site, "").await;
    let now = house.world.db.clock.now() + TimeDelta::seconds(1);
    save(&house, [("S1", now, 0)].into_iter()).await;
    let (second, _) = page(&site, &format!("before={}", next.unwrap())).await;
    assert_eq!(
        (first, second),
        (rows[..100].to_vec(), rows[100..200].to_vec())
    );

    let (of_s2, sizes) = pages(&site, "setup=S2").await;
    assert_eq!((of_s2.len(), sizes.len()), (80, 1));
    assert!(of_s2.iter().all(|row| row["setup"] == "S2"));
}

#[tokio::test]
async fn copies_are_found_by_account_and_state() {
    let (house, service) = House::on("api_filter", &["F1", "F2"]).await;
    house.fake().script(Behaviour::RefuseSlice {
        reason: "broker_rejected",
    });
    house.lead(Side::Buy, 75);
    let is_over =
        || async { house.open_copies().await.is_empty() && house.copies("F2").await.len() == 1 };
    house.pass_until("nothing was copied", is_over).await;
    let site = open(&house, &service).await;
    let (f1, f2) = (site.account("F1").await, site.account("F2").await);
    let (refused, _) = page(&site, "state=rejected").await;
    let (copied, _) = page(&site, "state=copied").await;
    assert_eq!((refused.len(), copied.len()), (1, 1));
    assert!(refused[0]["text"].is_string(), "what the broker says");
    for (account, row) in [(&f1, &refused[0]), (&f2, &copied[0])] {
        let (own, _) = page(&site, &format!("account={account}")).await;
        assert_eq!(own.len(), 1);
        assert_eq!(own[0]["account"], json!(account));
        assert!([&refused[0], &copied[0]].contains(&&own[0]), "{row}");
    }
    assert_eq!(page(&site, "account=nobody").await.0, [] as [Value; 0]);
    for (query, field) in [
        ("day=15.1.2027", "day"),
        ("day=2027-02-30", "day"),
        ("state=done", "state"),
        ("before=nonsense", "before"),
    ] {
        let answer = site.get(&format!("/v1/copies?{query}")).await;
        assert_eq!(
            (answer.status, answer.reason().as_str()),
            (400, "badQuestion"),
            "{query}"
        );
        assert_eq!(answer.body()["error"]["field"], json!(field));
    }
}

#[tokio::test]
async fn a_copy_says_what_the_lead_has_paid_and_how_late_it_was() {
    let (house, _service, site) = holding("api_copy", &["F1"], 75).await;
    let (rows, _) = page(&site, "").await;
    let row = &rows[0];
    assert_eq!(
        (&row["isEntry"], &row["side"]),
        (&json!(true), &json!("buy"))
    );
    assert_eq!(
        (&row["units"], &row["filledUnits"], &row["lots"]),
        (&json!(75), &json!(75), &json!("1"))
    );
    assert_eq!(
        (&row["state"], &row["reason"], &row["text"]),
        (&json!("copied"), &Value::Null, &Value::Null)
    );
    assert_eq!(
        (&row["leadUnits"], &row["leadLots"]),
        (&json!(75), &json!("1"))
    );
    assert_eq!(
        (&row["price"], &row["leadPrice"]),
        (&json!("101"), &json!("100"))
    );
    assert!(
        row["delayMs"].as_i64().is_some_and(|delay| delay >= 0),
        "{row}"
    );
    assert_eq!((&row["setup"], &row["name"]), (&json!("S1"), &json!("I1")));
    assert_eq!(site.setup("S1").await["copies"], json!(rows));

    house.price(dec!(110));
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
    let (rows, _) = page(&site, "").await;
    assert_eq!(
        (rows.len(), &rows[0]["isEntry"], &rows[0]["side"]),
        (2, &json!(false), &json!("sell"))
    );
    assert_ne!(rows[0]["leadFill"], rows[1]["leadFill"]);

    // The price came after the fill was saved, so only the book has it.
    let fills = house.world.db.raw.collection::<Document>("fills");
    let unknown = doc! { "$set": {
        "fill.price": Bson::Null, "fill.at": Bson::Null, "fill.units": 150_i64,
    } };
    fills.update_many(doc! {}, unknown).await.unwrap();
    let (rows, _) = page(&site, "").await;
    assert_eq!(
        (
            &rows[0]["units"],
            &rows[0]["leadUnits"],
            &rows[0]["leadLots"]
        ),
        (&json!(75), &json!(150), &json!("2")),
        "the lead's own units"
    );
    assert_eq!(
        (&rows[0]["leadPrice"], &rows[0]["delayMs"]),
        (&json!("100"), &Value::Null)
    );
    // Nobody knows the fill any more.
    fills.delete_many(doc! {}).await.unwrap();
    let (rows, _) = page(&site, "").await;
    assert_eq!((rows.len(), &rows[1]["leadPrice"]), (2, &Value::Null));
    assert_eq!(
        (&rows[1]["leadUnits"], &rows[1]["leadLots"]),
        (&Value::Null, &Value::Null)
    );
}
