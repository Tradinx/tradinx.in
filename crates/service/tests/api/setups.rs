//! Setups are made, changed and deleted.

use mongodb::bson::{doc, Document};
use serde_json::{json, Value};
use tradinx_core::{FollowerState, Size};
use tradinx_fake_cirrus::FakeAccount;

use crate::house::{setup, House};
use crate::site::{input, off, started, Site};
use crate::world::USER;

/// The accounts L2 and F2 as the page knows them, and a setup of them.
async fn linked(house: &House, site: &Site) -> (String, String) {
    for name in ["L2", "F2", "F3"] {
        house.fake().add_account(USER, FakeAccount::ready(name));
    }
    (site.account("L2").await, site.account("F2").await)
}

#[tokio::test]
async fn a_setup_is_made_changed_and_kept_with_its_name() {
    let (house, service, site) = off("api_setups", &["F1"]).await;
    let (lead, follower) = linked(&house, &site).await;
    let wanted = input("  Options, half size ", &lead, &[&follower]);
    let made = site.ask("POST", "/v1/setups", Some(wanted)).await;
    assert_eq!(made.status, 201, "{made:?}");
    let made = made.body();
    let id = made["id"].as_str().unwrap().to_string();
    assert_eq!(made["name"], "Options, half size");
    assert_eq!(
        (&made["state"], &made["lead"]),
        (&json!("off"), &json!(lead))
    );
    assert_eq!(made["start"], Value::Null);
    let row = &made["followers"][0];
    assert_eq!(row["account"], json!(follower));
    assert_eq!(row["size"], json!({ "multiplier": "1" }));
    assert_eq!(row["dailyLoss"], "10000");
    assert_eq!(row["segments"], json!(["stocks", "futures", "options"]));
    assert_eq!(row["products"], json!(["intraday", "carryForward"]));
    assert_eq!((&row["state"], &row["open"]), (&json!("on"), &json!([])));

    // A command changes it and knows no name.
    let saved = house.store().setup(USER, &id).await.unwrap().unwrap();
    let mut other = saved.clone();
    other.followers[0].max_lots = Some(7);
    service.runner.apply(USER, &other).await.unwrap();
    let path = format!("/v1/setups/{id}");
    let shown = site.get(&path).await.done();
    assert_eq!(shown["name"], "Options, half size");
    assert_eq!(shown["followers"][0]["maxLots"], 7);
    let store = house.store();

    let mut wanted = input("Half", &lead, &[&follower]);
    wanted["followers"][0]["size"] = json!({ "fixedLots": 2 });
    wanted["followers"][0]["maxLots"] = json!(7);
    let changed = site.change(&id, &wanted).await.done();
    assert_eq!(changed["name"], "Half");
    assert_eq!(changed["followers"][0]["size"], json!({ "fixedLots": 2 }));
    let saved = store.setup(USER, &id).await.unwrap().unwrap();
    assert_eq!(saved.followers[0].size, Size::FixedLots(2));
    // Only the name.
    wanted["name"] = json!("Two lots");
    let renamed = site.change(&id, &wanted).await.done();
    assert_eq!(renamed["name"], "Two lots");
    assert_eq!(store.setup(USER, &id).await.unwrap().unwrap(), saved);

    let deleted = site.ask("DELETE", &path, None).await.done();
    assert_eq!(deleted, json!({ "lossNotKept": [] }));
    assert_eq!(site.get(&path).await.status, 404);
    assert_eq!(site.ask("DELETE", &path, None).await.status, 404);
}

#[tokio::test]
async fn a_setup_from_before_there_were_names_is_shown_with_its_id() {
    let (house, _service, site) = off("api_nameless", &["F1"]).await;
    let rows = house.world.db.raw.collection::<Document>("setups");
    let no_name = doc! { "$unset": { "name": "" } };
    rows.update_many(doc! {}, no_name).await.unwrap();
    assert_eq!(site.setup("S1").await["name"], "S1");
    assert_eq!(site.get("/v1/setups").await.done()[0]["name"], "S1");
}

#[tokio::test]
async fn every_limit_can_be_left_open_but_none_can_be_forgotten() {
    let (house, _service, site) = off("api_no_limits", &["F1"]).await;
    let (lead, follower) = linked(&house, &site).await;
    let names = ["maxLots", "dailyLoss", "maxDelaySecs", "maxGapPct"];
    let mut wanted = input("Mine", &lead, &[&follower]);
    for name in names {
        let mut without = wanted.clone();
        let row = without["followers"][0].as_object_mut().unwrap();
        row.remove(name).unwrap();
        let answer = site.ask("POST", "/v1/setups", Some(without)).await;
        assert_eq!(answer.status, 400, "{name}");
        wanted["followers"][0][name] = Value::Null;
    }
    let answer = site.ask("POST", "/v1/setups", Some(wanted)).await;
    let id = answer.done()["id"].as_str().unwrap().to_string();
    let setup = site.setup(&id).await;
    for name in names {
        assert_eq!(setup["followers"][0][name], Value::Null, "{name}");
    }
}

#[tokio::test]
async fn combining_orders_is_saved_shown_and_changed() {
    let (house, _service, site) = off("api_combine", &["F1"]).await;
    let (lead, follower) = linked(&house, &site).await;
    let with = |value: Value| {
        let mut wanted = input("Mine", &lead, &[&follower]);
        wanted["combineMs"] = value;
        wanted
    };
    let answer = site.ask("POST", "/v1/setups", Some(with(json!(500)))).await;
    let id = answer.done()["id"].as_str().unwrap().to_string();
    let saved = site.setup(&id).await;
    assert_eq!(saved["combineMs"], 500);
    let mut change = with(Value::Null);
    change["version"] = saved["version"].clone();
    let path = format!("/v1/setups/{id}");
    site.ask("PUT", &path, Some(change)).await.done();
    let changed = site.setup(&id).await;
    assert_eq!(changed["combineMs"], Value::Null);
    assert_ne!(changed["version"], saved["version"]);
}

/// A page that was opened before orders could be combined says nothing about it.
#[tokio::test]
async fn an_old_page_can_save_and_leaves_combining_as_it_is() {
    let (house, _service, site) = off("api_old_page", &["F1"]).await;
    let (lead, follower) = linked(&house, &site).await;
    let mut old = input("Mine", &lead, &[&follower]);
    old.as_object_mut().unwrap().remove("combineMs");
    let answer = site.ask("POST", "/v1/setups", Some(old.clone())).await;
    let id = answer.done()["id"].as_str().unwrap().to_string();
    let made = site.setup(&id).await;
    assert_eq!(made["combineMs"], Value::Null);

    let path = format!("/v1/setups/{id}");
    let mut change = input("Mine", &lead, &[&follower]);
    (change["combineMs"], change["version"]) = (json!(500), made["version"].clone());
    site.ask("PUT", &path, Some(change)).await.done();
    old["version"] = site.setup(&id).await["version"].clone();
    old["name"] = json!("Renamed");
    site.ask("PUT", &path, Some(old)).await.done();
    let after = site.setup(&id).await;
    assert_eq!(
        (&after["name"], &after["combineMs"]),
        (&json!("Renamed"), &json!(500))
    );
}

#[tokio::test]
async fn a_mistake_names_its_field_and_saves_nothing() {
    let (house, _service, site) = off("api_mistakes", &["F1"]).await;
    let (lead, follower) = linked(&house, &site).await;
    let f3 = site.account("F3").await;
    let used = site.account("F1").await;
    let good = input("Mine", &lead, &[&follower, &f3]);
    let with = |path: &str, value: Value| {
        let mut wanted = good.clone();
        *wanted.pointer_mut(path).unwrap() = value;
        wanted
    };
    for (path, value, field) in [
        ("/name", json!(""), "name"),
        ("/name", json!("   "), "name"),
        ("/name", json!("x".repeat(41)), "name"),
        ("/name", json!("a\nb"), "name"),
        ("/name", json!(null), "name"),
        ("/lead", json!("nobody"), "lead"),
        ("/combineMs", json!(5_001), "combineMs"),
        ("/combineMs", json!("soon"), "combineMs"),
        ("/lead", json!(used), "lead"),
        ("/lead", json!(follower), "followers[0].account"),
        ("/followers", json!([]), "followers"),
        (
            "/followers/1/account",
            json!("nobody"),
            "followers[1].account",
        ),
        ("/followers/1/account", json!(used), "followers[1].account"),
        (
            "/followers/1/account",
            json!(follower),
            "followers[1].account",
        ),
        (
            "/followers/0/size",
            json!({ "multiplier": "0" }),
            "followers[0].size.multiplier",
        ),
        (
            "/followers/0/size",
            json!({ "fixedLots": 0 }),
            "followers[0].size.fixedLots",
        ),
        ("/followers/0/size", json!({}), "followers[0].size"),
        ("/followers/0/maxLots", json!(0), "followers[0].maxLots"),
        (
            "/followers/0/dailyLoss",
            json!("-1"),
            "followers[0].dailyLoss",
        ),
        (
            "/followers/0/dailyLoss",
            json!("much"),
            "followers[0].dailyLoss",
        ),
        (
            "/followers/0/maxDelaySecs",
            json!(0),
            "followers[0].maxDelaySecs",
        ),
        (
            "/followers/0/maxGapPct",
            json!("11"),
            "followers[0].maxGapPct",
        ),
        ("/followers/0/segments", json!([]), "followers[0].segments"),
        ("/followers/0/products", json!([]), "followers[0].products"),
        (
            "/followers/0/products",
            json!(["delivery"]),
            "followers[0].products[0]",
        ),
    ] {
        let wanted = with(path, value.clone());
        let answer = site.ask("POST", "/v1/setups", Some(wanted)).await;
        assert_eq!(answer.status, 400, "{path} {value}: {answer:?}");
        assert_eq!(answer.reason(), "badSetup", "{path} {value}");
        assert_eq!(
            answer.body()["error"]["field"],
            json!(field),
            "{path} {value}"
        );
    }
    let none = site.ask("POST", "/v1/setups", None).await;
    assert_eq!(none.status, 400);
    assert_eq!(house.world.db.count("setups").await, 1);
}

/// Everything saved for a setup is about one lead, and an ID that is not there is not
/// made.
#[tokio::test]
async fn a_change_makes_no_setup_and_never_moves_one_to_another_lead() {
    let (house, _service, site) = off("api_put", &["F1"]).await;
    let (lead, follower) = linked(&house, &site).await;
    let wanted = input("Mine", &lead, &[&follower]);
    let other_lead = site.change("S1", &wanted).await;
    assert_eq!(
        (other_lead.status, other_lead.reason().as_str()),
        (409, "otherLead")
    );
    let nowhere = site.change_on("S9", &wanted, json!("made up")).await;
    assert_eq!(
        (nowhere.status, nowhere.reason().as_str()),
        (404, "notFound")
    );
    assert_eq!(house.world.db.count("setups").await, 1);
}

/// Somebody has changed it since the page was read, here or with a command.
#[tokio::test]
async fn a_change_of_an_older_version_changes_nothing() {
    let (house, service, site) = off("api_versions", &["F1"]).await;
    let (lead, follower) = (site.account("L1").await, site.account("F1").await);
    let wanted = |name: &str, lots: u32| {
        let mut wanted = input(name, &lead, &[&follower]);
        wanted["followers"][0]["maxLots"] = json!(lots);
        wanted
    };
    let first = site.setup("S1").await["version"].clone();
    let listed = site.get("/v1/setups").await.done()[0]["version"].clone();
    assert!(first.is_string() && first == listed);

    let missing = site.ask("PUT", "/v1/setups/S1", Some(wanted("A", 3))).await;
    assert_eq!(
        (missing.status, missing.body()["error"]["field"].clone()),
        (400, json!("version"))
    );
    let changed = site.change_on("S1", &wanted("A", 3), first.clone()).await;
    let second = changed.done()["version"].clone();
    assert_ne!(first, second);
    let old = site.change_on("S1", &wanted("B", 9), first).await;
    assert_eq!((old.status, old.reason().as_str()), (409, "changed"));
    assert_eq!(site.setup("S1").await["name"], "A");
    assert_eq!(house.setup().await.followers[0].max_lots, Some(3));

    // Only the name is a change too.
    let renamed = site.change_on("S1", &wanted("C", 3), second.clone()).await;
    let third = renamed.done()["version"].clone();
    assert_ne!(second, third);
    // What the service does by itself is none: the user may go on writing.
    house
        .change_setup(|setup| setup.followers[0].state = FollowerState::Stopped)
        .await;
    assert_eq!(site.setup("S1").await["version"], third);
    let mut other = house.setup().await;
    other.followers[0].max_lots = Some(7);
    service.runner.apply(USER, &other).await.unwrap();
    let old = site.change_on("S1", &wanted("D", 5), third).await;
    assert_eq!((old.status, old.reason().as_str()), (409, "changed"));

    // Two pages at the same time.
    let now = site.setup("S1").await["version"].clone();
    let (one, other) = (wanted("E", 11), wanted("F", 12));
    let (one, other) = tokio::join!(
        site.change_on("S1", &one, now.clone()),
        site.change_on("S1", &other, now),
    );
    let mut statuses = [one.status, other.status];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 409], "{one:?} {other:?}");
}

/// The answer to the first click was lost.
#[tokio::test]
async fn a_setup_that_is_made_twice_is_there_once() {
    let (house, _service, site) = off("api_twice", &["F1"]).await;
    let (lead, follower) = linked(&house, &site).await;
    let wanted = || Some(input("Mine", &lead, &[&follower]));
    let (first, second) = tokio::join!(
        site.ask("POST", "/v1/setups", wanted()),
        site.ask("POST", "/v1/setups", wanted()),
    );
    let mut statuses = [first.status, second.status];
    statuses.sort_unstable();
    assert_eq!(statuses, [201, 400], "{first:?} {second:?}");
    assert_eq!(house.world.db.count("setups").await, 2);
}

#[tokio::test]
async fn a_follower_that_is_paused_or_stopped_stays_so_when_limits_change() {
    let house = House::new("api_states", &["F1", "F2", "F3", "F4"]).await;
    let until = house.day().succ_opt();
    house
        .change_setup(|setup| {
            setup.followers[0].state = FollowerState::Paused { until: None };
            setup.followers[1].state = FollowerState::Stopped;
            setup.followers[2].state = FollowerState::Paused { until };
        })
        .await;
    let (_service, site) = started(&house).await;
    let states = ["paused", "stopped", "lossStop", "on"];
    let shown = |setup: &Value| -> Vec<Value> {
        let rows = setup["followers"].as_array().unwrap().iter();
        rows.map(|row| row["state"].clone()).collect()
    };
    assert_eq!(shown(&site.setup("S1").await), states);
    let mut accounts = Vec::new();
    for name in ["L1", "F1", "F2", "F3", "F4"] {
        accounts.push(site.account(name).await);
    }
    let followers: Vec<&str> = accounts[1..].iter().map(String::as_str).collect();
    let mut wanted = input("Limits", &accounts[0], &followers);
    for row in wanted["followers"].as_array_mut().unwrap() {
        row["maxLots"] = json!(3);
    }
    let changed = site.change("S1", &wanted).await.done();
    assert_eq!(shown(&changed), states);
    let saved = house.setup().await.followers;
    assert!(saved.iter().all(|row| row.max_lots == Some(3)));
    assert_eq!(saved[1].state, FollowerState::Stopped);
    assert_eq!(saved[2].state, FollowerState::Paused { until });
}

#[tokio::test]
async fn the_accounts_say_what_they_can_be() {
    let house = House::new("api_accounts", &["F1"]).await;
    house.fake().add_account(
        USER,
        FakeAccount {
            broker: Some("zerodha".into()),
            updates: Some("polling"),
            ..FakeAccount::ready("REAL9001")
        },
    );
    house.fake().add_account(
        USER,
        FakeAccount {
            broker: Some("paper".into()),
            status: "login_required",
            ..FakeAccount::ready("AWAY9002")
        },
    );
    house
        .store()
        .create_setup(USER, &setup("S5", "L5", &["F5"]))
        .await
        .unwrap();
    let (_service, site) = started(&house).await;
    let rows = site.get("/v1/accounts").await.done();
    let row = |tail: &str| {
        let mut rows = rows.as_array().unwrap().iter();
        rows.find(|row| row["tail"] == tail).unwrap().clone()
    };
    let lead = row("L1");
    assert_eq!(
        (&lead["canLead"], &lead["inSetup"]),
        (&json!(true), &json!("S1"))
    );
    // The page says in its own words that it is used.
    assert_eq!(
        (&lead["notALead"], &lead["notAFollower"]),
        (&Value::Null, &Value::Null)
    );
    let real = row("9001");
    assert_eq!(
        (&real["broker"], &real["isPaper"]),
        (&json!("zerodha"), &json!(false))
    );
    assert_eq!(
        (&real["canLead"], &real["isLoggedIn"]),
        (&json!(false), &json!(true))
    );
    assert!(real["notALead"].is_string());
    assert_eq!(
        (&real["notAFollower"], &real["inSetup"]),
        (&Value::Null, &Value::Null)
    );
    let away = row("9002");
    assert_eq!(
        (&away["isPaper"], &away["isLoggedIn"]),
        (&json!(true), &json!(false))
    );
    // It can lead again after a login.
    assert_eq!(away["canLead"], json!(true));
    assert!(away["notALead"].is_string() && away["notAFollower"].is_string());
    assert!(rows
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["id"] != row["tail"]));
}
