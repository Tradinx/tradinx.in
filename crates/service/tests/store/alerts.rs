use chrono::TimeDelta;
use mongodb::bson::{doc, Document};
use tradinx::alerts::{Alert, AlertChanges, AlertKind, Solved};
use tradinx::store::{CopyChange, StoreError};
use tradinx_core::{Copy, CopyState, ExitTry, Setup, SetupState};

use crate::copies::with_copies;
use crate::mongo::TestDb;
use crate::samples::*;

pub fn alert(kind: AlertKind) -> Alert {
    Alert {
        kind,
        setup_id: Some("S1".into()),
        account: Some(account("F")),
        key: Some(key("I1")),
        copy_id: Some("C1".into()),
        text: "The first text.".into(),
        units: None,
        is_sold: false,
        lead_holds: None,
        uncounted: 0,
        cause: None,
        unsaved: Vec::new(),
    }
}

fn solved(kinds: &[AlertKind]) -> Solved {
    Solved {
        kinds: kinds.to_vec(),
        account: Some(account("F")),
        key: Some(key("I1")),
        setup_id: None,
        copy_id: None,
    }
}

/// The alert of one copy.
fn of_copy(kind: AlertKind, copy_id: &str) -> Alert {
    Alert {
        copy_id: Some(copy_id.into()),
        text: format!("About {copy_id}."),
        ..alert(kind)
    }
}

async fn texts(db: &TestDb) -> Vec<String> {
    let open = db.store.open_alerts(USER).await.unwrap();
    open.into_iter().map(|row| row.alert.text).collect()
}

/// The text names all that is still open, and nothing that is over.
#[tokio::test]
async fn an_alert_is_open_until_all_its_copies_are_solved() {
    let db = TestDb::new("alert_copies").await;
    let (store, kind) = (&db.store, AlertKind::UnknownResult);
    for id in ["C1", "C2", "C1"] {
        store.raise_alert(USER, &of_copy(kind, id)).await.unwrap();
    }
    assert_eq!(texts(&db).await, ["About C2.\nAbout C1."]);
    let saved = store.open_alerts(USER).await.unwrap().remove(0);
    assert_eq!(
        (saved.count, saved.copy_ids),
        (3, vec!["C2".into(), "C1".into()])
    );

    let one = |id: &str| Solved {
        copy_id: Some(id.into()),
        ..solved(&[kind])
    };
    store.solve_alerts(USER, &one("C1")).await.unwrap();
    assert_eq!(texts(&db).await, ["About C2."]);
    let saved = store.open_alerts(USER).await.unwrap().remove(0);
    assert_eq!(saved.alert.copy_id.as_deref(), Some("C2"));
    store.solve_alerts(USER, &one("C2")).await.unwrap();
    assert!(texts(&db).await.is_empty());
}

/// They are of the same setup, and there is no sum of bought and sold units. An older
/// version has saved the side only in the text.
#[tokio::test]
async fn bought_and_sold_units_are_two_parts_of_an_alert() {
    let db = TestDb::new("alert_sides").await;
    let left = |units: i64, is_sold: bool| Alert {
        copy_id: None,
        units: Some(units),
        is_sold,
        text: match is_sold {
            true => format!("{units} units (sold, to be bought back)."),
            false => format!("{units} units."),
        },
        ..alert(AlertKind::LeftBehind)
    };
    for (units, is_sold) in [(50, true), (75, false)] {
        let alert = left(units, is_sold);
        db.store.raise_alert(USER, &alert).await.unwrap();
    }
    let open = || async { db.store.open_alerts(USER).await.unwrap().remove(0).alert };
    let both = "50 units (sold, to be bought back).\n75 units.";
    assert_eq!(
        (open().await.text.as_str(), open().await.units),
        (both, None)
    );

    let rows = db.raw.collection::<Document>("alerts");
    let older = doc! { "$unset": { "parts.0.is_sold": "", "parts.1.is_sold": "" } };
    rows.update_one(doc! {}, older).await.unwrap();
    let changed = left(25, true);
    db.store.raise_alert(USER, &changed).await.unwrap();
    let text = "75 units.\n25 units (sold, to be bought back).";
    assert_eq!(
        (open().await.text.as_str(), open().await.units),
        (text, None)
    );
    let ended = left(0, false);
    db.store.raise_alert(USER, &ended).await.unwrap();
    assert_eq!(open().await, changed);
}

/// Two setups can copy into the same account.
#[tokio::test]
async fn a_setup_solves_only_its_own_part_of_an_alert() {
    let db = TestDb::new("alert_setups").await;
    let (store, kind) = (&db.store, AlertKind::ExitNeeded);
    let other = Alert {
        setup_id: Some("S2".into()),
        ..of_copy(kind, "C2")
    };
    for one in [of_copy(kind, "C1"), other, of_copy(kind, "C3")] {
        store.raise_alert(USER, &one).await.unwrap();
    }
    assert_eq!(texts(&db).await, ["About C2.\nAbout C3."]);
    let of_setup = |id: &str| Solved {
        setup_id: Some(id.into()),
        ..solved(&[kind])
    };
    store.solve_alerts(USER, &of_setup("S1")).await.unwrap();
    assert_eq!(texts(&db).await, ["About C2."]);
    store.solve_alerts(USER, &of_setup("S2")).await.unwrap();
    assert!(texts(&db).await.is_empty());
}

#[tokio::test]
async fn the_same_open_problem_is_one_alert() {
    let db = TestDb::new("alert_once").await;
    let first = alert(AlertKind::ExitNeeded);
    db.store.raise_alert(USER, &first).await.unwrap();
    let began = db.clock.now();
    db.clock.advance(60);
    let again = Alert {
        copy_id: Some("C2".into()),
        text: "The second text.".into(),
        ..first
    };
    db.store.raise_alert(USER, &again).await.unwrap();

    let saved = db.store.open_alerts(USER).await.unwrap();

    assert_eq!(saved.len(), 1);
    assert_eq!((&saved[0].alert, saved[0].count), (&again, 2));
    let passed = saved[0].at - saved[0].first_at;
    assert_eq!(passed, TimeDelta::seconds(60));
    assert_eq!(saved[0].first_at.timestamp(), began.timestamp());
}

#[tokio::test]
async fn other_problems_are_alerts_of_their_own() {
    let db = TestDb::new("alert_apart").await;
    let first = alert(AlertKind::ExitNeeded);
    let others = [
        alert(AlertKind::PositionTurned),
        Alert {
            account: Some(account("G")),
            ..first.clone()
        },
        Alert {
            key: Some(key("I2")),
            ..first.clone()
        },
        Alert {
            key: None,
            ..first.clone()
        },
    ];
    for one in [&first].into_iter().chain(&others) {
        db.store.raise_alert(USER, one).await.unwrap();
    }
    db.store.raise_alert("U2", &first).await.unwrap();
    assert_eq!(db.store.open_alerts(USER).await.unwrap().len(), 5);
    assert_eq!(db.store.open_alerts("U2").await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_solved_problem_closes_and_can_come_back() {
    let db = TestDb::new("alert_solved").await;
    let (store, exit) = (&db.store, alert(AlertKind::ExitNeeded));
    store.raise_alert(USER, &exit).await.unwrap();
    store.raise_alert("U2", &exit).await.unwrap();
    let elsewhere = Solved {
        account: Some(account("G")),
        ..solved(&[AlertKind::ExitNeeded])
    };
    let another_copy = Solved {
        copy_id: Some("C9".into()),
        ..solved(&[AlertKind::ExitNeeded])
    };
    for other in [elsewhere, another_copy, solved(&[AlertKind::LoginNeeded])] {
        store.solve_alerts(USER, &other).await.unwrap();
        assert_eq!(store.open_alerts(USER).await.unwrap().len(), 1);
    }

    let own = solved(&[AlertKind::LoginNeeded, AlertKind::ExitNeeded]);
    store.solve_alerts(USER, &own).await.unwrap();
    assert_eq!(store.open_alerts(USER).await.unwrap(), []);
    assert_eq!(store.open_alerts("U2").await.unwrap().len(), 1);
    let row = db.raw.collection::<Document>("alerts");
    let row = row.find_one(doc! { "user": USER }).await.unwrap().unwrap();
    assert!(row.get_datetime("closed_at").is_ok());

    store.raise_alert(USER, &exit).await.unwrap();
    let saved = store.open_alerts(USER).await.unwrap();
    assert_eq!((saved.len(), saved[0].count), (1, 1));
    assert_eq!(db.count("alerts").await, 3);
}

/// Without a key it is about the whole account, for example a login.
#[tokio::test]
async fn a_whole_account_can_be_solved() {
    let db = TestDb::new("alert_account").await;
    for name in ["I1", "I2"] {
        let one = Alert {
            key: Some(key(name)),
            ..alert(AlertKind::LoginNeeded)
        };
        db.store.raise_alert(USER, &one).await.unwrap();
    }
    let all = Solved {
        key: None,
        ..solved(&[AlertKind::LoginNeeded])
    };
    db.store.solve_alerts(USER, &all).await.unwrap();
    assert_eq!(db.store.open_alerts(USER).await.unwrap(), []);
}

/// One about no account at all, and those about each.
#[tokio::test]
async fn a_kind_can_be_solved_for_every_account() {
    let db = TestDb::new("alert_everywhere").await;
    let kind = AlertKind::AccessRemoved;
    for account in [None, Some(account("F")), Some(account("G"))] {
        let one = Alert {
            account,
            key: None,
            ..alert(kind)
        };
        db.store.raise_alert(USER, &one).await.unwrap();
    }
    let all = Solved {
        account: None,
        key: None,
        ..solved(&[kind])
    };
    db.store.solve_alerts(USER, &all).await.unwrap();
    assert_eq!(db.store.open_alerts(USER).await.unwrap(), []);
}

#[tokio::test]
async fn closed_alerts_are_kept_for_90_days() {
    let db = TestDb::new("alert_kept").await;
    let mut indexes = db
        .raw
        .collection::<Document>("alerts")
        .list_indexes()
        .await
        .unwrap();
    let mut kept = None;
    while indexes.advance().await.unwrap() {
        let index = indexes.deserialize_current().unwrap();
        if index.keys == doc! { "closed_at": 1 } {
            kept = index.options.and_then(|options| options.expire_after);
        }
    }
    assert_eq!(kept.map(|time| time.as_secs()), Some(90 * 24 * 60 * 60));
}

#[tokio::test]
async fn two_raises_at_once_make_one_alert() {
    let db = TestDb::new("alert_race").await;
    let one = alert(AlertKind::ExitNeeded);
    let raises = (0..8).map(|_| db.store.raise_alert(USER, &one));
    for raised in futures_util::future::join_all(raises).await {
        raised.unwrap();
    }
    let saved = db.store.open_alerts(USER).await.unwrap();
    assert_eq!((saved.len(), saved[0].count), (1, 8));
}

/// A copy, its book, the next exit and the alerts: all of it or nothing.
#[tokio::test]
async fn alerts_are_saved_with_their_copy_or_not_at_all() {
    let (db, lease, book, copies) = with_copies("alert_with_copy").await;
    let store = &db.store;
    store
        .raise_alert(USER, &alert(AlertKind::LoginNeeded))
        .await
        .unwrap();
    let after = Copy {
        state: CopyState::Rejected,
        ..copies[0].clone()
    };
    let alerts = AlertChanges {
        raised: vec![alert(AlertKind::ExitNeeded)],
        solved: vec![solved(&[AlertKind::LoginNeeded])],
    };
    let off = Setup {
        state: SetupState::Off,
        ..running()
    };
    let next = full_copy("next");
    let running = running();
    let change = CopyChange {
        book: Some(&book),
        setup: Some(&off),
        exit: Some(&next),
        alerts: Some(&alerts),
        ..CopyChange::new(&copies[0], &after)
    };
    let kinds = || async {
        let open = store.open_alerts(USER).await.unwrap();
        open.iter().map(|row| row.alert.kind).collect::<Vec<_>>()
    };

    let refused = store.save_change(&lease, USER, &change).await;
    assert_eq!(refused, Err(StoreError::Conflict));
    assert_eq!(kinds().await, [AlertKind::LoginNeeded]);

    let change = CopyChange {
        setup: Some(&running),
        ..change
    };
    for _ in 0..2 {
        store.save_change(&lease, USER, &change).await.unwrap();
    }
    assert_eq!(kinds().await, [AlertKind::ExitNeeded]);
    assert_eq!(store.open_alerts(USER).await.unwrap()[0].count, 1);
    assert_eq!(store.copy(USER, &after.id).await, Ok(Some(after)));
    assert_eq!(store.copy(USER, "next").await, Ok(Some(next)));
}

#[tokio::test]
async fn exits_are_found_by_the_tags_and_ids_of_their_orders() {
    let (db, lease, _, copies) = with_copies("exit_by_order").await;
    let store = &db.store;
    let after = Copy {
        tries: vec![exit_try(&["T1", "T2"], &[]), exit_try(&["T3"], &["B4"])],
        ..copies[0].clone()
    };
    let change = CopyChange::new(&copies[0], &after);
    store.save_change(&lease, USER, &change).await.unwrap();
    let follower = &after.follower;
    for name in ["T1", "T2", "T3", "B4"] {
        let found = store
            .copies_by_order(USER, follower, &[name])
            .await
            .unwrap();
        assert_eq!(found, std::slice::from_ref(&after), "{name}");
    }
    let found = store.copies_by_order(USER, follower, &["T9", "B4"]).await;
    assert_eq!(found, Ok(vec![after.clone()]));
    assert_eq!(
        store.copies_by_order(USER, follower, &["T9"]).await,
        Ok(vec![])
    );
    assert_eq!(
        store.copies_by_order("U2", follower, &["T1"]).await,
        Ok(vec![])
    );
    let other = account("G");
    assert_eq!(
        store.copies_by_order(USER, &other, &["T1"]).await,
        Ok(vec![])
    );
}

fn exit_try(tags: &[&str], ids: &[&str]) -> ExitTry {
    let texts = |all: &[&str]| all.iter().map(|text| text.to_string()).collect();
    ExitTry {
        units: 75,
        placed_units: 75,
        sent_at: now(),
        is_answered: true,
        order_tags: texts(tags),
        order_ids: texts(ids),
        ..ExitTry::default()
    }
}
