use chrono::TimeDelta;
use mongodb::bson::{doc, Document};
use rust_decimal_macros::dec;
use tradinx::store::{Saved, StoreError};
use tradinx_core::{Book, Copy, CopyState, Step};

use crate::mongo::TestDb;
use crate::samples::{
    copy, empty_book, full_book, full_copy, is_saved_once, is_untouched, key, save, step,
    turned_on, USER,
};

#[tokio::test]
async fn fill_copies_and_book_are_saved_together() {
    let (db, lease, book) = turned_on("saved_together").await;
    let step = step(&book, "f1", 15);
    let save = || db.store.save_step(&lease, USER, book.version, &step);

    // The copies are the last thing that is written.
    db.refuse_inserts("copies", true).await;
    let refused = save().await.unwrap_err();

    assert!(matches!(refused, StoreError::Database(_)), "{refused:?}");
    assert!(is_untouched(&db, &book).await);

    db.refuse_inserts("copies", false).await;
    assert_eq!(save().await, Ok(Saved::New));
    assert!(is_saved_once(&db, &book, &step).await);
}

#[tokio::test]
async fn the_same_fill_twice_is_a_repeat() {
    let (db, lease, book) = turned_on("repeat").await;
    let first = step(&book, "f1", 15);
    assert_eq!(save(&db, &lease, &first).await, Saved::New);

    assert_eq!(save(&db, &lease, &first).await, Saved::Repeat);
    assert!(is_saved_once(&db, &book, &first).await);

    // Also when the book has moved on, and when it is worked out again.
    let next = db.store.book(USER, "S1").await.unwrap().unwrap();
    let second = step(&next, "f2", 25);
    assert_eq!(save(&db, &lease, &second).await, Saved::New);
    let after = db.store.book(USER, "S1").await.unwrap().unwrap();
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
    assert_eq!(save(&db, &lease, &with_copies).await, Saved::New);
    assert_eq!(save(&db, &lease, &with_copies).await, Saved::Repeat);
    assert_eq!(db.count("copies").await, 2);

    let next = db.store.book(USER, "S1").await.unwrap().unwrap();
    let only_book = Step {
        fill: None,
        copies: Vec::new(),
        ..step(&next, "f2", 25)
    };
    assert_eq!(save(&db, &lease, &only_book).await, Saved::New);
    assert_eq!(save(&db, &lease, &only_book).await, Saved::Repeat);
    let saved = db.store.book(USER, "S1").await.unwrap().unwrap();
    assert_eq!(saved.version, book.version + 2);
}

#[tokio::test]
async fn an_old_book_version_is_refused() {
    let (db, lease, book) = turned_on("old_version").await;
    let first = step(&book, "f1", 15);
    save(&db, &lease, &first).await;

    for (version, id) in [(book.version, "f2"), (book.version + 2, "f3")] {
        let other = step(&book, id, 25);
        let refused = db.store.save_step(&lease, USER, version, &other).await;
        assert_eq!(refused, Err(StoreError::Conflict));
    }
    assert!(is_saved_once(&db, &book, &first).await);
}

#[tokio::test]
async fn a_step_needs_a_book() {
    let db = TestDb::new("no_book").await;
    let lease = db.lease().await;

    let refused = db
        .store
        .save_step(&lease, USER, 0, &step(&empty_book("S1"), "f1", 15))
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
            let version = one.book.version;
            tokio::join!(
                store.save_step(lease, USER, version, &one),
                store.save_step(lease, USER, version, &two)
            )
        }
    };
    for round in 0..10 {
        let same = step(&book, &format!("same{round}"), round);
        let results = saved_at_once(same.clone(), same).await;
        let is_once = matches!(
            results,
            (Ok(Saved::New), Ok(Saved::Repeat)) | (Ok(Saved::Repeat), Ok(Saved::New))
        );
        assert!(is_once, "{results:?}");

        book = db.store.book(USER, "S1").await.unwrap().unwrap();
        let one = step(&book, &format!("one{round}"), 100);
        let two = step(&book, &format!("two{round}"), 200);
        let results = saved_at_once(one, two).await;
        let is_one_refused = matches!(
            results,
            (Ok(Saved::New), Err(StoreError::Conflict))
                | (Err(StoreError::Conflict), Ok(Saved::New))
        );
        assert!(is_one_refused, "{results:?}");
        book = db.store.book(USER, "S1").await.unwrap().unwrap();
    }
    assert_eq!(db.count("fills").await, 20);
    assert_eq!(db.count("copies").await, 40);
}

#[tokio::test]
async fn a_fill_of_another_user_does_not_count() {
    let (db, lease, book) = turned_on("two_users").await;
    let first = empty_book("S1");
    db.store.create_book(&lease, "U2", &first).await.unwrap();
    let step = step(&book, "f1", 15);
    save(&db, &lease, &step).await;

    let other = db.store.save_step(&lease, "U2", 0, &step).await;

    assert_eq!(other, Ok(Saved::New));
    assert_eq!(db.count("fills").await, 2);
    let copies = db.store.open_copies("U2").await.unwrap();
    assert_eq!(copies, step.copies);
}

#[tokio::test]
async fn everything_in_a_book_and_a_copy_comes_back_equal() {
    let (db, lease, _) = turned_on("comes_back").await;
    let book = db
        .store
        .create_book(&lease, USER, &full_book("S1"))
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

    let saved = db.store.book(USER, "S1").await.unwrap().unwrap();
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
        async move { rows.find_one(doc! { "_id": id }).await.unwrap().unwrap() }
    };
    let copy = find("copies", "U1/f1:F:exit").await;
    let fill = find("fills", "U1/f1").await;
    let book = find("books", "U1/S1").await;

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
    let next = db.store.book(USER, "S1").await.unwrap().unwrap();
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
async fn a_copy_and_its_book_are_saved_together() {
    let (db, lease, book) = turned_on("save_copy").await;
    let first = step(&book, "f1", 15);
    save(&db, &lease, &first).await;
    let read = db.store.book(USER, "S1").await.unwrap().unwrap();
    let copied = Copy {
        state: CopyState::Copied,
        filled_units: 10,
        average_price: Some(dec!(100.10)),
        ..first.copies[0].clone()
    };
    let changed = Book {
        lead_net: vec![(key("I1"), 99)],
        ..read.clone()
    };
    let save_copy = |copy: Copy, book: Book| {
        let (store, lease) = (&db.store, &lease);
        async move { store.save_copy(lease, USER, &copy, Some(&book)).await }
    };

    let missing = save_copy(copy("nobody"), changed.clone()).await;
    assert_eq!(missing, Err(StoreError::NotFound));
    let old = Book {
        version: book.version,
        ..changed.clone()
    };
    let refused = save_copy(copied.clone(), old).await;
    assert_eq!(refused, Err(StoreError::Conflict));
    assert_eq!(db.store.book(USER, "S1").await, Ok(Some(read.clone())));
    assert_eq!(db.store.open_copies(USER).await, Ok(first.copies.clone()));

    // The second time finds it done already.
    for _ in 0..2 {
        assert_eq!(save_copy(copied.clone(), changed.clone()).await, Ok(()));
        let saved = db.store.book(USER, "S1").await.unwrap().unwrap();
        let wanted = Book {
            version: read.version + 1,
            ..changed.clone()
        };
        assert_eq!(saved, wanted);
        let open = db.store.open_copies(USER).await.unwrap();
        assert_eq!(open, first.copies[1..]);
    }
}

#[tokio::test]
async fn a_copy_can_be_saved_alone_but_never_created() {
    let (db, lease, book) = turned_on("save_copy_alone").await;
    let first = step(&book, "f1", 15);
    save(&db, &lease, &first).await;
    let sent = Copy {
        state: CopyState::Sent,
        order_ids: vec!["O1".to_string()],
        ..first.copies[1].clone()
    };

    let saved = db.store.save_copy(&lease, USER, &sent, None).await;
    let nobody = copy("nobody");
    let missing = db.store.save_copy(&lease, USER, &nobody, None);
    let of_another = db.store.save_copy(&lease, "U2", &sent, None);

    assert_eq!(saved, Ok(()));
    assert_eq!(missing.await, Err(StoreError::NotFound));
    assert_eq!(of_another.await, Err(StoreError::NotFound));
    let open = db.store.open_copies(USER).await.unwrap();
    assert_eq!(open, [first.copies[0].clone(), sent]);
    assert_eq!(db.count("copies").await, 2);
}

#[tokio::test]
async fn a_new_book_replaces_the_old_one_and_never_uses_its_versions_again() {
    let (db, lease, book) = turned_on("new_book").await;
    let old_step = step(&book, "f1", 15);

    let again = empty_book("S1");
    let again = db.store.create_book(&lease, USER, &again).await.unwrap();

    assert_eq!(db.store.book(USER, "S1").await, Ok(Some(again.clone())));
    assert!(again.version > book.version);
    let late = db.store.save_step(&lease, USER, book.version, &old_step);
    assert_eq!(late.await, Err(StoreError::Conflict));
}
