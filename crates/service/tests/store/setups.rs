use mongodb::bson::{doc, Document};
use tradinx::store::StoreError;
use tradinx_core::{Setup, SetupError, SetupState};

use crate::mongo::TestDb;
use crate::samples::{account, full_setup, setup, USER};

#[tokio::test]
async fn an_account_follows_one_lead_even_when_two_requests_race() {
    let db = TestDb::new("follow_race").await;
    for round in 0..10 {
        let follower = format!("F{round}");
        let one = setup(&format!("A{round}"), &format!("LA{round}"), &[&follower]);
        let two = setup(&format!("B{round}"), &format!("LB{round}"), &[&follower]);

        let (one, two) = tokio::join!(
            db.store.save_setup(USER, &one),
            db.store.save_setup(USER, &two)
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
        .save_setup(USER, &setup("S1", "L", &["F"]))
        .await
        .unwrap();
    // Without the setup the checks see nothing. The rows of its accounts stay.
    let setups = db.raw.collection::<Document>("setups");
    setups.delete_many(doc! {}).await.unwrap();

    let refused = db.store.save_setup(USER, &setup("S2", "M", &["F"])).await;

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
    db.store.save_setup(USER, &second).await.unwrap();
    db.store.save_setup(USER, &first).await.unwrap();

    // Another user may link the same accounts.
    db.store.save_setup("U2", &of_another).await.unwrap();
    let mixed_up = db.store.save_setup("U2", &first).await;

    assert_eq!(mixed_up, Err(StoreError::OtherUser));
    assert_eq!(db.store.setups(USER).await, Ok(vec![first, second]));
    assert_eq!(db.store.setups("U2").await, Ok(vec![of_another]));
}

#[tokio::test]
async fn a_setup_is_checked_against_the_others() {
    let db = TestDb::new("checked").await;
    let first = setup("S1", "L", &["F"]);
    db.store.save_setup(USER, &first).await.unwrap();

    let refused = db.store.save_setup(USER, &setup("S2", "F", &["G"])).await;

    let error = SetupError::LeadIsFollower(account("F"));
    assert_eq!(refused, Err(StoreError::Invalid(error)));
    assert_eq!(db.store.setups(USER).await, Ok(vec![first]));
}

#[tokio::test]
async fn a_changed_setup_frees_the_accounts_it_no_longer_uses() {
    let db = TestDb::new("changed").await;
    let save = |setup: Setup| {
        let store = &db.store;
        async move { store.save_setup(USER, &setup).await }
    };
    save(setup("S1", "L", &["F", "G"])).await.unwrap();

    save(setup("S1", "L", &["G", "H"])).await.unwrap();

    assert_eq!(save(setup("S2", "F", &["M"])).await, Ok(()));
    let error = SetupError::AlreadyFollows(account("H"));
    let refused = save(setup("S3", "N", &["H"])).await;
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
    for busy in [on, paused] {
        db.store.save_setup(USER, &busy).await.unwrap();
        let refused = db.store.delete_setup(USER, "S1").await;
        assert_eq!(refused, Err(StoreError::NotOff));
        assert_eq!(db.store.setups(USER).await, Ok(vec![busy]));
    }
    let off = setup("S1", "L", &["F"]);
    db.store.save_setup(USER, &off).await.unwrap();
    db.store.delete_setup("U2", "S1").await.unwrap();
    assert_eq!(db.store.setups(USER).await, Ok(vec![off]));

    db.store.delete_setup(USER, "S1").await.unwrap();

    assert_eq!(db.store.setups(USER).await, Ok(Vec::new()));
    let swapped = setup("S2", "F", &["L"]);
    assert_eq!(db.store.save_setup(USER, &swapped).await, Ok(()));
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
