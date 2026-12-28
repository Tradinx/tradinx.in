use chrono::TimeDelta;
use mongodb::bson::{doc, Document};
use tradinx::store::{Saved, StoreError};
use tradinx_core::{Book, Copy, CopyState, FollowerState, Setup, SetupState, Step};

use crate::mongo::TestDb;
use crate::samples::{
    account, begin_again, copy, empty_book, full_book, full_copy, is_saved_once, is_untouched,
    running, save, saved_book, step, turned_on, ORDER, USER,
};

#[tokio::test]
async fn fill_copies_and_book_are_saved_together() {
    let (db, lease, book) = turned_on("saved_together").await;
    let (setup, step) = (running(), step(&book, "f1", 15));
    let save = || {
        db.store
            .save_step(&lease, USER, &setup, book.version, &step)
    };

    // The copies are the last thing that is written.
    db.refuse_inserts("copies", true).await;
    let refused = save().await.unwrap_err();

    assert!(matches!(refused, StoreError::Database(_)), "{refused:?}");
    assert!(is_untouched(&db, &book).await);

    db.refuse_inserts("copies", false).await;
    assert_eq!(save().await, Ok(Saved::New(vec![])));
    assert!(is_saved_once(&db, &book, &step).await);
}

#[tokio::test]
async fn the_same_fill_twice_is_a_repeat() {
    let (db, lease, book) = turned_on("repeat").await;
    let first = step(&book, "f1", 15);
    assert_eq!(save(&db, &lease, &first).await, Saved::New(vec![]));

    assert_eq!(save(&db, &lease, &first).await, Saved::Repeat);
    assert!(is_saved_once(&db, &book, &first).await);

    // Also when the book has moved on, and when it is worked out again.
    let next = saved_book(&db).await;
    let second = step(&next, "f2", 25);
    assert_eq!(save(&db, &lease, &second).await, Saved::New(vec![]));
    let after = saved_book(&db).await;
    let again = step(&after, "f1", 35);
    assert_eq!(save(&db, &lease, &first).await, Saved::Repeat);
    assert_eq!(save(&db, &lease, &again).await, Saved::Repeat);
    assert_eq!(db.store.book(USER, "S1").await, Ok(Some(after)));
    assert_eq!(db.count("copies").await, 4);
}

#[tokio::test]
async fn a_step_without_a_fill_can_be_repeated_too() {
    let (db, lease, book) = turned_on("repeat_no_fill").await;
    let with_copies = Step {
        fill: None,
        ..step(&book, "f1", 15)
    };
    assert_eq!(save(&db, &lease, &with_copies).await, Saved::New(vec![]));
    assert_eq!(save(&db, &lease, &with_copies).await, Saved::Repeat);
    assert_eq!(db.count("copies").await, 2);

    let next = saved_book(&db).await;
    let only_book = Step {
        fill: None,
        copies: Vec::new(),
        ..step(&next, "f2", 25)
    };
    assert_eq!(save(&db, &lease, &only_book).await, Saved::New(vec![]));
    assert_eq!(save(&db, &lease, &only_book).await, Saved::Repeat);
    let saved = saved_book(&db).await;
    assert_eq!(saved.version, book.version + 2);
}

#[tokio::test]
async fn an_old_book_version_is_refused() {
    let (db, lease, book) = turned_on("old_version").await;
    let first = step(&book, "f1", 15);
    save(&db, &lease, &first).await;

    for (version, id) in [(book.version, "f2"), (book.version + 2, "f3")] {
        let other = step(&book, id, 25);
        let refused = db
            .store
            .save_step(&lease, USER, &running(), version, &other)
            .await;
        assert_eq!(refused, Err(StoreError::Conflict));
    }
    assert!(is_saved_once(&db, &book, &first).await);
}

#[tokio::test]
async fn a_step_needs_a_book() {
    let db = TestDb::new("no_book").await;
    let lease = db.lease().await;
    db.store.create_setup(USER, &running()).await.unwrap();

    let refused = db
        .store
        .save_step(
            &lease,
            USER,
            &running(),
            0,
            &step(&empty_book("S1"), "f1", 15),
        )
        .await;

    assert_eq!(refused, Err(StoreError::NotFound));
    assert_eq!(db.count("fills").await + db.count("copies").await, 0);
}

#[tokio::test]
async fn steps_saved_at_the_same_moment_take_effect_once() {
    let (db, lease, mut book) = turned_on("same_moment").await;
    let saved_at_once = |one: Step, two: Step| {
        let (store, lease) = (&db.store, &lease);
        async move {
            let (setup, version) = (running(), one.book.version);
            tokio::join!(
                store.save_step(lease, USER, &setup, version, &one),
                store.save_step(lease, USER, &setup, version, &two)
            )
        }
    };
    for round in 0..10 {
        let same = step(&book, &format!("same{round}"), round);
        let results = saved_at_once(same.clone(), same).await;
        let is_once = matches!(
            results,
            (Ok(Saved::New(_)), Ok(Saved::Repeat)) | (Ok(Saved::Repeat), Ok(Saved::New(_)))
        );
        assert!(is_once, "{results:?}");

        book = saved_book(&db).await;
        let one = step(&book, &format!("one{round}"), 100);
        let two = step(&book, &format!("two{round}"), 200);
        let results = saved_at_once(one, two).await;
        let is_one_refused = matches!(
            results,
            (Ok(Saved::New(_)), Err(StoreError::Conflict))
                | (Err(StoreError::Conflict), Ok(Saved::New(_)))
        );
        assert!(is_one_refused, "{results:?}");
        book = saved_book(&db).await;
    }
    assert_eq!(db.count("fills").await, 20);
    assert_eq!(db.count("copies").await, 40);
}

#[tokio::test]
async fn a_fill_of_another_user_does_not_count() {
    let (db, lease, book) = turned_on("two_users").await;
    let first = empty_book("S1");
    let setup = Setup {
        user: "U2".to_string(),
        ..running()
    };
    db.store.create_setup("U2", &setup).await.unwrap();
    let begun = db.store.create_book(&lease, "U2", &setup, None, &first);
    begun.await.unwrap();
    let step = step(&book, "f1", 15);
    save(&db, &lease, &step).await;

    let other = db.store.save_step(&lease, "U2", &setup, 0, &step).await;

    assert_eq!(other, Ok(Saved::New(vec![])));
    assert_eq!(db.count("fills").await, 2);
    let copies = db.store.open_copies("U2").await.unwrap();
    assert_eq!(copies, step.copies);
}

#[tokio::test]
async fn everything_in_a_book_and_a_copy_comes_back_equal() {
    let (db, lease, _) = turned_on("comes_back").await;
    let book = begin_again(&db, &lease, Some(0), &full_book("S1"))
        .await
        .unwrap();
    assert_eq!(db.store.book(USER, "S1").await, Ok(Some(book.clone())));
    let copies = vec![
        Copy {
            state: CopyState::Sent,
            ..full_copy("c1")
        },
        copy("c2"),
    ];
    let step = Step {
        copies: copies.clone(),
        ..step(&book, "f1", -1)
    };
    save(&db, &lease, &step).await;

    let saved = saved_book(&db).await;
    let wanted = Book {
        version: book.version + 1,
        ..step.book.clone()
    };
    assert_eq!(saved, wanted);
    // Equal decimals can still differ in their zeros.
    assert_eq!(format!("{saved:?}"), format!("{wanted:?}"));
    let open = db.store.open_copies(USER).await.unwrap();
    assert_eq!(format!("{open:?}"), format!("{copies:?}"));
}

#[tokio::test]
async fn stored_documents_can_be_searched() {
    let (db, lease, book) = turned_on("searched").await;
    save(&db, &lease, &step(&book, "f1", 15)).await;

    let find = |collection: &'static str, id: &'static str| {
        let rows = db.raw.collection::<Document>(collection);
        let id = doc! { "_id": { "user": USER, "id": id } };
        async move { rows.find_one(id).await.unwrap().unwrap() }
    };
    let copy = find("copies", "f1:F:exit").await;
    let fill = find("fills", "f1").await;
    let book = find("books", "S1").await;

    assert_eq!(copy.get_str("state").unwrap(), "Pending");
    for row in [&copy, &fill] {
        assert_eq!(row.get_str("user").unwrap(), USER);
        assert_eq!(row.get_str("setup_id").unwrap(), "S1");
        let created_at = row.get_datetime("created_at").unwrap();
        let millis = db.clock.now().timestamp_millis();
        assert_eq!(created_at.timestamp_millis(), millis);
    }
    let price = fill.get_document("fill").unwrap().get_str("price");
    assert_eq!(price.unwrap(), "100.00");
    assert_eq!(fill.get_str("lead").unwrap(), "L");
    assert_eq!(fill.get_str("order_id").unwrap(), ORDER);
    assert_eq!(fill.get_i64("filled_units").unwrap(), 10);
    assert_eq!(book.get_str("user").unwrap(), USER);
}

#[tokio::test]
async fn open_copies_are_pending_or_sent_and_oldest_first() {
    let (db, lease, book) = turned_on("open_copies").await;
    let at = |id: &str, state, seconds| Copy {
        state,
        created_at: db.clock.now() + TimeDelta::seconds(seconds),
        ..copy(id)
    };
    let later = Step {
        copies: vec![
            at("z", CopyState::Pending, 1),
            at("y", CopyState::Sent, 1),
            at("skipped", CopyState::Skipped, 1),
            at("a", CopyState::Pending, 1),
        ],
        ..step(&book, "f1", 15)
    };
    save(&db, &lease, &later).await;
    let next = saved_book(&db).await;
    let earlier = Step {
        copies: vec![
            at("m", CopyState::Pending, 0),
            at("unknown", CopyState::Unknown, 0),
            at("copied", CopyState::Copied, 0),
        ],
        ..step(&next, "f2", 25)
    };
    save(&db, &lease, &earlier).await;

    let open = db.store.open_copies(USER).await.unwrap();

    let ids: Vec<&str> = open.iter().map(|copy| copy.id.as_str()).collect();
    assert_eq!(ids, ["m", "z", "y", "a"]);
    assert_eq!(db.store.open_copies("U2").await, Ok(Vec::new()));
}

#[tokio::test]
async fn a_step_made_from_an_old_setup_is_refused() {
    let (db, lease, book) = turned_on("old_setup").await;
    let step = step(&book, "f1", 15);
    let mut stopped = running();
    stopped.followers[0].state = FollowerState::Stopped;
    let off = Setup {
        state: SetupState::Off,
        ..stopped.clone()
    };
    let save_with = |setup: Setup| {
        let (store, lease, step) = (&db.store, &lease, &step);
        async move { store.save_step(lease, USER, &setup, 0, step).await }
    };

    // Its loss limit stops the follower while the step is worked out.
    let store = &db.store;
    let stop = store.change_setup(USER, &running(), &stopped).await;
    assert_eq!(stop, Ok(()));
    assert_eq!(save_with(running()).await, Err(StoreError::Conflict));

    store.change_setup(USER, &stopped, &off).await.unwrap();
    store.delete_setup(USER, &off, false).await.unwrap();
    assert_eq!(save_with(running()).await, Err(StoreError::NotFound));
    assert_eq!(save_with(off).await, Err(StoreError::NotFound));
    assert!(is_untouched(&db, &book).await);
}

/// Whichever comes first, no step made from the old setup is saved after the
/// change.
#[tokio::test]
async fn a_step_and_a_change_of_the_setup_at_the_same_moment_take_turns() {
    let (db, lease, mut book) = turned_on("step_and_change").await;
    let mut setup = running();
    for round in 0..15_i64 {
        let mut changed = setup.clone();
        changed.followers[0].max_lots = 100 + round as u32;
        let step = step(&book, &format!("f{round}"), round);
        let (saved, change) = tokio::join!(
            db.store
                .save_step(&lease, USER, &setup, book.version, &step),
            db.store.change_setup(USER, &setup, &changed)
        );
        assert_eq!(change, Ok(()));
        let is_saved = saved == Ok(Saved::New(vec![]));
        assert!(is_saved || saved == Err(StoreError::Conflict), "{saved:?}");
        let after = saved_book(&db).await;
        assert_eq!(after.version, book.version + u64::from(is_saved));
        (book, setup) = (after, changed);
    }
}

#[tokio::test]
async fn a_book_of_another_setup_is_refused() {
    let (db, lease, book) = turned_on("other_book").await;
    let mut other = step(&book, "f1", 15);
    other.book.setup_id = "S2".to_string();

    let saved = db
        .store
        .save_step(&lease, USER, &running(), book.version, &other)
        .await;

    assert_eq!(saved, Err(StoreError::Conflict));
    assert!(is_untouched(&db, &book).await);
}

/// The check before a change of the setup cannot be the only one.
#[tokio::test]
async fn a_step_for_another_lead_than_that_of_the_book_is_refused() {
    let (db, lease, book) = turned_on("other_lead").await;
    let other = Setup {
        lead: account("M"),
        ..running()
    };
    // Around the rules for changes.
    let setups = db.raw.collection::<Document>("setups");
    let change = doc! { "$set": { "setup.lead": "M" } };
    setups.update_one(doc! {}, change).await.unwrap();
    let accounts = db.raw.collection::<Document>("setup_accounts");
    let change = doc! { "$set": { "account": "M" } };
    let lead = accounts.update_one(doc! { "account": "L" }, change).await;
    lead.unwrap();

    let step = step(&book, "f1", 15);
    let saved = db.store.save_step(&lease, USER, &other, 0, &step).await;

    assert_eq!(saved, Err(StoreError::OtherLead));
    assert!(is_untouched(&db, &book).await);
}
