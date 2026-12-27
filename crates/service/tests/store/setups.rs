use mongodb::bson::{doc, Document};
use tradinx::store::StoreError;
use tradinx_core::{FollowerState, Setup, SetupError, SetupState};

use crate::mongo::TestDb;
use crate::samples::{account, empty_book, full_setup, setup, USER};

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
    db.store.create_setup(USER, &first).await.unwrap();

    // Another user may link the same accounts.
    db.store.create_setup("U2", &of_another).await.unwrap();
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
    db.store.create_setup(USER, &on).await.unwrap();
    for (busy, next) in [(&on, &paused), (&paused, &off)] {
        let refused = db.store.delete_setup(USER, busy).await;
        assert_eq!(refused, Err(StoreError::NotOff));
        assert_eq!(db.store.setups(USER).await, Ok(vec![busy.clone()]));
        db.store.change_setup(USER, busy, next).await.unwrap();
    }
    db.store.delete_setup("U2", &off).await.unwrap();
    assert_eq!(db.store.setups(USER).await, Ok(vec![off.clone()]));

    // The second time it is gone already.
    for _ in 0..2 {
        assert_eq!(db.store.delete_setup(USER, &off).await, Ok(()));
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
    form.followers[0].max_lots = 7;

    let changed = db.store.change_setup(USER, &seen, &form).await;
    let deleted = db.store.delete_setup(USER, &seen).await;
    let created = db.store.create_setup(USER, &seen).await;

    assert_eq!(changed, Err(StoreError::Conflict));
    assert_eq!(deleted, Err(StoreError::Conflict));
    assert_eq!(created, Err(StoreError::Exists));
    assert_eq!(db.store.setups(USER).await, Ok(vec![stopped]));
}

#[tokio::test]
async fn a_deleted_setup_does_not_come_back() {
    let db = TestDb::new("comes_back_not").await;
    let seen = setup("S1", "L", &["F"]);
    let changed = setup("S1", "L", &["G"]);
    db.store.create_setup(USER, &seen).await.unwrap();
    db.store.delete_setup(USER, &seen).await.unwrap();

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
            changed.followers[0].max_lots = lots;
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
