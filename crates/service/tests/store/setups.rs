use mongodb::bson::{doc, Document};
use tradinx::store::StoreError;
use tradinx_core::{FollowerState, Setup, SetupError, SetupState};

use crate::mongo::TestDb;
use crate::samples::{
    account, empty_book, full_setup, now, running, save, saved_book, setup, step, turned_on,
    with_order, USER,
};

#[tokio::test]
async fn an_account_follows_one_lead_even_when_two_requests_race() {
    let db = TestDb::new("follow_race").await;
    for round in 0..10 {
        let follower = format!("F{round}");
        let one = setup(&format!("A{round}"), &format!("LA{round}"), &[&follower]);
        let two = setup(&format!("B{round}"), &format!("LB{round}"), &[&follower]);

        let (one, two) = tokio::join!(
            db.store.create_setup(USER, &one),
            db.store.create_setup(USER, &two)
        );

        let already = SetupError::AlreadyFollows(account(&follower));
        let refused = [
            Err(StoreError::Invalid(already)),
            Err(StoreError::AccountInUse),
        ];
        let is_one_saved = one.is_ok() != two.is_ok();
        let is_clear = refused.contains(&one) || refused.contains(&two);
        assert!(is_one_saved && is_clear, "{one:?} {two:?}");
    }
    assert_eq!(db.store.setups(USER).await.unwrap().len(), 10);
}

#[tokio::test]
async fn the_index_stops_an_account_that_the_checks_missed() {
    let db = TestDb::new("account_index").await;
    db.store
        .create_setup(USER, &setup("S1", "L", &["F"]))
        .await
        .unwrap();
    // Without the setup the checks see nothing. The rows of its accounts stay.
    let setups = db.raw.collection::<Document>("setups");
    setups.delete_many(doc! {}).await.unwrap();

    let refused = db.store.create_setup(USER, &setup("S2", "M", &["F"])).await;

    assert_eq!(refused, Err(StoreError::AccountInUse));
    assert_eq!(db.store.setups(USER).await, Ok(Vec::new()));
    assert_eq!(db.count("setup_accounts").await, 2);
}

#[tokio::test]
async fn setups_come_back_equal_and_belong_to_one_user() {
    let db = TestDb::new("setups").await;
    let first = full_setup();
    let second = setup("S2", "M", &["N"]);
    let of_another = Setup {
        user: "U2".to_string(),
        ..first.clone()
    };
    db.store.create_setup(USER, &second).await.unwrap();
    db.add_setup(&first).await;

    // Another user may link the same accounts.
    db.add_setup(&of_another).await;
    let mixed_up = db.store.create_setup("U2", &first).await;

    assert_eq!(mixed_up, Err(StoreError::OtherUser));
    assert_eq!(db.store.setups(USER).await, Ok(vec![first, second]));
    assert_eq!(db.store.setups("U2").await, Ok(vec![of_another]));
}

#[tokio::test]
async fn a_setup_is_checked_against_the_others() {
    let db = TestDb::new("checked").await;
    let first = setup("S1", "L", &["F"]);
    db.store.create_setup(USER, &first).await.unwrap();

    let refused = db.store.create_setup(USER, &setup("S2", "F", &["G"])).await;

    let error = SetupError::LeadIsFollower(account("F"));
    assert_eq!(refused, Err(StoreError::Invalid(error)));
    assert_eq!(db.store.setups(USER).await, Ok(vec![first]));
}

#[tokio::test]
async fn a_changed_setup_frees_the_accounts_it_no_longer_uses() {
    let db = TestDb::new("changed").await;
    let before = setup("S1", "L", &["F", "G"]);
    let after = setup("S1", "L", &["G", "H"]);
    let create = |setup: Setup| {
        let store = &db.store;
        async move { store.create_setup(USER, &setup).await }
    };
    create(before.clone()).await.unwrap();

    let changed = db.store.change_setup(USER, &before, &after).await;

    assert_eq!(changed, Ok(()));
    assert_eq!(create(setup("S2", "F", &["M"])).await, Ok(()));
    let error = SetupError::AlreadyFollows(account("H"));
    let refused = create(setup("S3", "N", &["H"])).await;
    assert_eq!(refused, Err(StoreError::Invalid(error)));
    // The change itself is checked against the others too.
    let taken = setup("S1", "L", &["M"]);
    let error = SetupError::AlreadyFollows(account("M"));
    let refused = db.store.change_setup(USER, &after, &taken).await;
    assert_eq!(refused, Err(StoreError::Invalid(error)));
}

#[tokio::test]
async fn deleting_a_setup_frees_its_accounts() {
    let db = TestDb::new("deleted").await;
    let on = Setup {
        state: SetupState::On,
        ..setup("S1", "L", &["F"])
    };
    let paused = Setup {
        state: SetupState::Paused,
        ..on.clone()
    };
    let off = setup("S1", "L", &["F"]);
    db.add_setup(&on).await;
    for (busy, next) in [(&on, &paused), (&paused, &off)] {
        let refused = db.delete_setup(USER, busy, true).await;
        assert_eq!(refused, Err(StoreError::NotOff));
        assert_eq!(db.store.setups(USER).await, Ok(vec![busy.clone()]));
        db.store.change_setup(USER, busy, next).await.unwrap();
    }
    db.delete_setup("U2", &off, true).await.unwrap();
    assert_eq!(db.store.setups(USER).await, Ok(vec![off.clone()]));

    // The second time it is gone already.
    for _ in 0..2 {
        assert_eq!(db.delete_setup(USER, &off, true).await, Ok(Vec::new()));
    }

    assert_eq!(db.store.setups(USER).await, Ok(Vec::new()));
    let swapped = setup("S2", "F", &["L"]);
    assert_eq!(db.store.create_setup(USER, &swapped).await, Ok(()));
}

#[tokio::test]
async fn a_form_from_an_old_view_changes_nothing() {
    let db = TestDb::new("old_view").await;
    let seen = setup("S1", "L", &["F"]);
    db.store.create_setup(USER, &seen).await.unwrap();
    // The loss limit stops the follower while the form is open.
    let mut stopped = seen.clone();
    stopped.followers[0].state = FollowerState::Stopped;
    let stop = db.store.change_setup(USER, &seen, &stopped).await;
    assert_eq!(stop, Ok(()));
    let mut form = seen.clone();
    form.followers[0].max_lots = Some(7);

    let changed = db.store.change_setup(USER, &seen, &form).await;
    let deleted = db.delete_setup(USER, &seen, true).await;
    let created = db.store.create_setup(USER, &seen).await;

    assert_eq!(changed, Err(StoreError::Conflict));
    assert_eq!(deleted, Err(StoreError::Conflict));
    assert_eq!(created, Err(StoreError::Exists));
    assert_eq!(db.store.setups(USER).await, Ok(vec![stopped]));
}

/// Also when it is the same as before again: whoever has read the first version has not
/// seen what happened in between.
#[tokio::test]
async fn every_save_of_a_setup_gives_it_another_version() {
    let db = TestDb::new("setup_version").await;
    let read = async || db.store.setup_with_version(USER, "S1").await.unwrap();
    assert_eq!(read().await, None);
    let first = setup("S1", "L", &["F"]);
    let mut changed = first.clone();
    changed.followers[0].max_lots = Some(7);
    db.store.create_setup(USER, &first).await.unwrap();
    let (saved, created) = read().await.unwrap();
    assert_eq!(
        (saved, read().await.unwrap().1),
        (first.clone(), created.clone())
    );

    let mut versions = vec![created];
    for (before, after) in [(&first, &changed), (&changed, &first), (&first, &first)] {
        let change = db.store.change_setup(USER, before, after).await;
        assert_eq!(change, Ok(()));
        let (saved, version) = read().await.unwrap();
        assert_eq!(saved, *after);
        assert!(!versions.contains(&version), "{version}");
        versions.push(version);
    }
}

#[tokio::test]
async fn a_deleted_setup_does_not_come_back() {
    let db = TestDb::new("comes_back_not").await;
    let seen = setup("S1", "L", &["F"]);
    let changed = setup("S1", "L", &["G"]);
    db.store.create_setup(USER, &seen).await.unwrap();
    db.delete_setup(USER, &seen, true).await.unwrap();

    let late = db.store.change_setup(USER, &seen, &changed).await;

    assert_eq!(late, Err(StoreError::NotFound));
    assert_eq!(db.count("setups").await, 0);
    assert_eq!(db.count("setup_accounts").await, 0);
}

#[tokio::test]
async fn two_changes_from_the_same_view_never_both_win() {
    let db = TestDb::new("same_view").await;
    let mut seen = setup("S1", "L", &["F"]);
    db.store.create_setup(USER, &seen).await.unwrap();
    for round in 1..=10 {
        let with_lots = |lots| {
            let mut changed = seen.clone();
            changed.followers[0].max_lots = Some(lots);
            changed
        };
        let (one, two) = (with_lots(100 + round), with_lots(200 + round));
        let results = tokio::join!(
            db.store.change_setup(USER, &seen, &one),
            db.store.change_setup(USER, &seen, &two)
        );
        seen = match results {
            (Ok(()), Err(StoreError::Conflict)) => one,
            (Err(StoreError::Conflict), Ok(())) => two,
            both => panic!("round {round}: {both:?}"),
        };
        assert_eq!(db.store.setups(USER).await, Ok(vec![seen.clone()]));
    }
}

#[tokio::test]
async fn a_new_setup_is_off() {
    let db = TestDb::new("new_is_off").await;
    let on = db.store.create_setup(USER, &running()).await;
    assert_eq!(on, Err(StoreError::NotOff));
    assert_eq!(db.count("setups").await, 0);
    assert_eq!(db.count("setup_accounts").await, 0);
}

/// Its book is about the orders of the first one.
#[tokio::test]
async fn only_a_setup_that_is_off_gets_another_lead() {
    let db = TestDb::new("another_lead").await;
    let off = setup("S1", "L", &["F"]);
    let with = |lead: &str, state: SetupState| Setup {
        state,
        ..setup("S1", lead, &["F"])
    };
    db.add_setup(&with("L", SetupState::On)).await;
    let mut before = with("L", SetupState::On);
    for (state, next) in [
        (SetupState::On, SetupState::On),
        (SetupState::On, SetupState::Off),
        (SetupState::Paused, SetupState::Paused),
    ] {
        let now = with("L", state);
        if now != before {
            db.store.change_setup(USER, &before, &now).await.unwrap();
        }
        let refused = db.store.change_setup(USER, &now, &with("M", next)).await;
        assert_eq!(refused, Err(StoreError::NotOff));
        before = now;
    }
    db.store.change_setup(USER, &before, &off).await.unwrap();
    let both = with("M", SetupState::On);
    let refused = db.store.change_setup(USER, &off, &both).await;
    assert_eq!(refused, Err(StoreError::NotOff));

    let other = with("M", SetupState::Off);
    assert_eq!(db.store.change_setup(USER, &off, &other).await, Ok(()));
}

/// The book from before does not know what the lead has done since.
#[tokio::test]
async fn a_setup_is_only_turned_on_with_a_new_book_of_its_lead() {
    let db = TestDb::new("not_begun").await;
    let lease = db.lease().await;
    let store = &db.store;
    let (off, on) = (setup("S1", "L", &["F"]), running());
    store.create_setup(USER, &off).await.unwrap();
    let begin = |setup: Setup, version: Option<u64>| {
        let (store, lease) = (&db.store, &lease);
        async move {
            // It knows the order that is counted below.
            let book = with_order(&empty_book("S1"), 10);
            let begun = store.create_book(lease, USER, &setup, version, &book).await;
            begun.unwrap().book
        }
    };
    let refused = Err(StoreError::NotBegun);
    assert_eq!(store.change_setup(USER, &off, &on).await, refused);

    let book = begin(off.clone(), None).await;
    assert_eq!(store.change_setup(USER, &off, &on).await, Ok(()));
    save(&db, &lease, &step(&book, "f1", 15)).await;
    store.change_setup(USER, &on, &off).await.unwrap();
    for state in [SetupState::On, SetupState::Paused] {
        let next = Setup {
            state,
            ..off.clone()
        };
        assert_eq!(store.change_setup(USER, &off, &next).await, refused);
    }

    let version = saved_book(&db).await.version;
    begin(off.clone(), Some(version)).await;
    let other = setup("S1", "M", &["F"]);
    let other_on = Setup {
        state: SetupState::On,
        ..other.clone()
    };
    store.change_setup(USER, &off, &other).await.unwrap();
    assert_eq!(store.change_setup(USER, &other, &other_on).await, refused);
    begin(other.clone(), Some(version + 1)).await;
    assert_eq!(store.change_setup(USER, &other, &other_on).await, Ok(()));
}

#[tokio::test]
async fn all_users_with_a_setup_are_listed_once() {
    let db = TestDb::new("users").await;
    for (user, id, lead, follower) in [
        ("U2", "S1", "L", "F"),
        (USER, "S1", "L", "F"),
        (USER, "S2", "M", "G"),
    ] {
        let setup = Setup {
            user: user.to_string(),
            ..setup(id, lead, &[follower])
        };
        db.store.create_setup(user, &setup).await.unwrap();
    }
    assert_eq!(db.store.users().await, Ok(vec![USER.into(), "U2".into()]));
}

/// Their orders and alerts still need somebody.
#[tokio::test]
async fn users_with_something_open_are_known_without_a_setup() {
    let (db, lease, book) = turned_on("open_users").await;
    save(&db, &lease, &step(&book, "f1", 15)).await;
    let copies = db.raw.collection::<Document>("copies");
    let mut settled = copies.find_one(doc! {}).await.unwrap().unwrap();
    settled.insert("_id", doc! { "user": "U3", "id": "settled" });
    settled.insert("user", "U3");
    settled.insert("state", "Rejected");
    settled
        .get_document_mut("copy")
        .unwrap()
        .insert("never_placed", 75_i64);
    copies.insert_one(settled).await.unwrap();
    let alert = tradinx::alerts::Alert {
        kind: tradinx::alerts::AlertKind::LoginNeeded,
        setup_id: None,
        account: Some(account("F")),
        key: None,
        copy_id: None,
        text: "x".to_string(),
        units: None,
        is_sold: false,
        lead_holds: None,
        uncounted: 0,
        cause: None,
        unsaved: Vec::new(),
    };
    db.store.raise_alert("U2", &alert).await.unwrap();
    let setups = db.raw.collection::<Document>("setups");
    setups.delete_many(doc! {}).await.unwrap();

    assert_eq!(db.store.users().await, Ok(Vec::new()));
    let open = db.store.users_with_something_open(now()).await;
    assert_eq!(open, Ok(vec![USER.into(), "U2".into(), "U3".into()]));
}

/// With one text as the key, both of these would be `a/b/c`.
#[tokio::test]
async fn users_and_setups_with_a_slash_stay_apart() {
    let db = TestDb::new("slash").await;
    let lease = db.lease().await;
    let of = |user: &str, id: &str| Setup {
        user: user.to_string(),
        ..setup(id, "L", &["F"])
    };
    let (one, two) = (of("a", "b/c"), of("a/b", "c"));
    for (user, setup) in [("a", &one), ("a/b", &two)] {
        db.store.create_setup(user, setup).await.unwrap();
        let book = empty_book(&setup.id);
        let created = db.store.create_book(&lease, user, setup, None, &book);
        assert_eq!(created.await.map(|begun| begun.book), Ok(book));
    }

    assert_eq!(db.store.setups("a").await, Ok(vec![one]));
    assert_eq!(db.store.setups("a/b").await, Ok(vec![two]));
    let book = db.store.book("a", "b/c").await.unwrap();
    assert_eq!(book, Some(empty_book("b/c")));
    assert_eq!(db.count("books").await, 2);
}

#[tokio::test]
async fn connecting_again_keeps_the_indexes() {
    let db = TestDb::new("indexes").await;
    db.connect_again().await;

    for collection in ["fills", "copies"] {
        let command = doc! { "listIndexes": collection };
        let reply = db.raw.run_command(command).await.unwrap();
        let cursor = reply.get_document("cursor").unwrap();
        let mut indexes = cursor.get_array("firstBatch").unwrap().iter();
        let two_years = 2 * 365 * 24 * 60 * 60;
        let is_expiring = indexes.any(|index| {
            let index = index.as_document().unwrap();
            let is_created_at = index.get_document("key").unwrap() == &doc! { "created_at": 1 };
            let seconds = index.get("expireAfterSeconds");
            let seconds =
                seconds.and_then(|value| value.as_i32().map(i64::from).or(value.as_i64()));
            is_created_at && seconds == Some(two_years)
        });
        assert!(is_expiring, "{collection}");
    }
}
