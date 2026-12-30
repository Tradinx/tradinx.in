use chrono::{DateTime, TimeDelta, Utc};
use mongodb::bson::{doc, Document};
use rust_decimal_macros::dec;
use tradinx::store::{CopyChange, Lease, StoreError};
use tradinx_core::{on_copy_filled, Book, Copy, CopyState, Setup, SetupState, Step};

use crate::mongo::TestDb;
use crate::samples::{
    account, copy, fill, full_copy, now, running, save, saved_book, step, turned_on, USER,
};

/// A step with two copies is saved. Gives the book after it and one copy.
pub async fn with_copies(name: &str) -> (TestDb, Lease, Book, Vec<Copy>) {
    let (db, lease, book) = turned_on(name).await;
    let first = step(&book, "f1", 15);
    save(&db, &lease, &first).await;
    let book = saved_book(&db).await;
    (db, lease, book, first.copies)
}

fn sent(copy: &Copy) -> Copy {
    Copy {
        state: CopyState::Sent,
        order_ids: vec!["O1".to_string()],
        ..copy.clone()
    }
}

pub fn filled(copy: &Copy, units: i64) -> Copy {
    Copy {
        state: CopyState::Copied,
        filled_units: units,
        average_price: Some(dec!(100.10)),
        ..sent(copy)
    }
}

/// The book after `units` of the copy filled.
pub fn counted(book: &Book, copy: &Copy, units: i64) -> Book {
    let day = now().date_naive();
    on_copy_filled(book, copy, units, dec!(100.10), dec!(1), day)
}

#[tokio::test]
async fn a_copy_and_its_book_are_saved_together() {
    let (db, lease, book, copies) = with_copies("save_copy").await;
    let after = filled(&copies[0], 10);
    let changed = counted(&book, &copies[0], 10);
    let old = Book {
        version: book.version - 1,
        ..changed.clone()
    };
    let store = &db.store;

    let refused = store.save_copy(&lease, USER, &copies[0], &after, Some(&old));
    assert_eq!(refused.await, Err(StoreError::Conflict));
    assert_eq!(saved_book(&db).await, book);
    assert_eq!(store.open_copies(USER).await, Ok(copies.clone()));

    let saved = store.save_copy(&lease, USER, &copies[0], &after, Some(&changed));
    saved.await.unwrap();
    let wanted = Book {
        version: book.version + 1,
        ..changed
    };
    assert_eq!(saved_book(&db).await, wanted);
    let open = store.open_copies(USER).await.unwrap();
    assert_eq!(open, copies[1..]);
}

#[tokio::test]
async fn a_copy_can_be_saved_alone_but_never_created() {
    let (db, lease, _, copies) = with_copies("save_copy_alone").await;
    let after = sent(&copies[1]);
    let nobody = copy("nobody");
    let store = &db.store;

    let saved = store.save_copy(&lease, USER, &copies[1], &after, None);
    assert_eq!(saved.await, Ok(vec![]));
    let nobody_sent = sent(&nobody);
    let missing = store.save_copy(&lease, USER, &nobody, &nobody_sent, None);
    assert_eq!(missing.await, Err(StoreError::NotFound));
    let of_another = store.save_copy(&lease, "U2", &copies[1], &after, None);
    assert_eq!(of_another.await, Err(StoreError::NotFound));

    let open = store.open_copies(USER).await.unwrap();
    assert_eq!(open, [copies[0].clone(), after]);
    assert_eq!(db.count("copies").await, 2);
}

/// The save of "sent" is slow and lands after the fill. If it won, the next
/// update would count the same 10 units again.
#[tokio::test]
async fn a_late_save_does_not_undo_a_fill() {
    let (db, lease, book, copies) = with_copies("late_save").await;
    let pending = &copies[0];
    let store = &db.store;
    let changed = counted(&book, pending, 10);
    let fill = filled(pending, 10);
    let saved = store.save_copy(&lease, USER, pending, &fill, Some(&changed));
    saved.await.unwrap();

    let sent = sent(pending);
    let late = store.save_copy(&lease, USER, pending, &sent, None);

    assert_eq!(late.await, Err(StoreError::Conflict));
    let same = store.save_copy(&lease, USER, &fill, &fill, None).await;
    assert_eq!(same, Ok(vec![]), "the copy is still filled");
}

/// Also after another step has changed the book.
#[tokio::test]
async fn a_copy_that_is_saved_already_is_not_a_conflict() {
    let (db, lease, book, copies) = with_copies("saved_already").await;
    let (before, after) = (&copies[0], filled(&copies[0], 10));
    let changed = counted(&book, before, 10);
    let save_it = || {
        let store = &db.store;
        store.save_copy(&lease, USER, before, &after, Some(&changed))
    };
    save_it().await.unwrap();
    let next = saved_book(&db).await;
    assert_eq!(save_it().await, Ok(vec![]));
    assert_eq!(saved_book(&db).await, next);

    save(&db, &lease, &step(&next, "f2", 25)).await;
    let moved = saved_book(&db).await;

    assert_eq!(save_it().await, Ok(vec![]));
    assert_eq!(saved_book(&db).await, moved);
}

#[tokio::test]
async fn two_saves_of_one_copy_at_the_same_moment_take_effect_once() {
    let (db, lease, mut book, copies) = with_copies("two_saves").await;
    let mut before = copies[0].clone();
    for round in 1..=15 {
        let changed = Copy {
            sent_at: Some(now() + TimeDelta::seconds(round)),
            ..filled(&before, before.filled_units + 1)
        };
        let new_book = counted(&book, &before, changed.filled_units);
        // One saves the fill, one an older state without it.
        let stale = Copy {
            attempt: before.attempt + 1,
            ..before.clone()
        };
        let store = &db.store;
        let (fill, other) = tokio::join!(
            store.save_copy(&lease, USER, &before, &changed, Some(&new_book)),
            store.save_copy(&lease, USER, &before, &stale, None)
        );

        let after = saved_book(&db).await;
        let kept = match (&fill, &other) {
            (Ok(_), Err(StoreError::Conflict)) => changed,
            (Err(StoreError::Conflict), Ok(_)) => stale,
            both => panic!("round {round}: {both:?}"),
        };
        assert_eq!(after.version, book.version + u64::from(fill.is_ok()));
        let units: i64 = after.held.iter().map(|row| row.units).sum();
        assert_eq!(units, kept.filled_units, "the book and the copy agree");
        (book, before) = (after, kept);
    }
}

fn tagged(copy: &Copy, state: CopyState) -> Copy {
    Copy {
        state,
        client_tag: Some(format!("tdx-{}", copy.id)),
        ..copy.clone()
    }
}

fn ids(copies: &[Copy]) -> Vec<&str> {
    copies.iter().map(|copy| copy.id.as_str()).collect()
}

/// In any state, because an order can fill after it was given up.
#[tokio::test]
async fn a_copy_is_found_by_its_id_and_by_its_client_tag() {
    let (db, lease, _, copies) = with_copies("by_tag").await;
    let store = &db.store;
    assert_eq!(
        store.copy(USER, &copies[0].id).await,
        Ok(Some(copies[0].clone()))
    );
    assert_eq!(store.copy("U2", &copies[0].id).await, Ok(None));

    for state in [CopyState::Sent, CopyState::Skipped, CopyState::Copied] {
        let before = store.copy(USER, &copies[0].id).await.unwrap().unwrap();
        let after = tagged(&before, state);
        let saved = store.save_copy(&lease, USER, &before, &after, None);
        saved.await.unwrap();
        let tag = after.client_tag.clone().unwrap();
        assert_eq!(store.copy_by_tag(USER, &tag).await, Ok(Some(after)));
        assert_eq!(store.copy_by_tag("U2", &tag).await, Ok(None));
    }
    assert_eq!(store.copy_by_tag(USER, "tdx-other").await, Ok(None));
}

#[tokio::test]
async fn the_entries_of_a_fill_keep_their_order() {
    let (db, lease, book) = turned_on("entries_of").await;
    let entry = |name: &str| Copy {
        fill_id: "f1".to_string(),
        ..copy(name)
    };
    let first = Step {
        copies: vec![
            Copy {
                fill_id: "f1".to_string(),
                ..full_copy("exit")
            },
            entry("z"),
            entry("a"),
        ],
        ..step(&book, "f1", 15)
    };
    save(&db, &lease, &first).await;
    let book = saved_book(&db).await;
    save(&db, &lease, &step(&book, "f2", 25)).await;
    // One that is given later for the same fill comes last.
    let book = saved_book(&db).await;
    let late = Step {
        fill: None,
        copies: vec![entry("0-end")],
        ..step(&book, "f3", 25)
    };
    save(&db, &lease, &late).await;

    let entries = db.store.entries_of(USER, "f1").await.unwrap();

    assert_eq!(ids(&entries), ["z", "a", "0-end"]);
    assert_eq!(db.store.entries_of("U2", "f1").await, Ok(vec![]));
}

#[tokio::test]
async fn unknown_copies_are_watched_until_the_end_of_the_day() {
    let (db, lease, _, copies) = with_copies("watched").await;
    let store = &db.store;
    let unknown = tagged(&copies[0], CopyState::Unknown);
    let done = tagged(&copies[1], CopyState::Copied);
    for (before, after) in [(&copies[0], &unknown), (&copies[1], &done)] {
        let saved = store.save_copy(&lease, USER, before, after, None);
        saved.await.unwrap();
    }
    assert_eq!(store.open_copies(USER).await, Ok(vec![]));
    let watched = store.watched_copies(USER, &account("F"), now()).await;
    assert_eq!(watched, Ok(vec![unknown]));
    let tomorrow = now() + TimeDelta::days(1);
    assert_eq!(
        store.watched_copies(USER, &account("F"), tomorrow).await,
        Ok(vec![])
    );

    // One that is still open is watched on any day.
    let book = saved_book(&db).await;
    save(&db, &lease, &step(&book, "f2", 25)).await;
    let watched = store
        .watched_copies(USER, &account("F"), tomorrow)
        .await
        .unwrap();
    assert_eq!(ids(&watched), ["f2:F:exit", "f2:F:entry"]);
    let other = store.watched_copies(USER, &account("G"), now()).await;
    assert_eq!(other, Ok(vec![]));
}

#[tokio::test]
async fn exits_that_were_taken_for_never_placed_are_found_until_the_end_of_the_day() {
    let (db, lease, _, copies) = with_copies("never_placed").await;
    let store = &db.store;
    let ended = |copy: &Copy, state, never_placed| Copy {
        state,
        never_placed,
        ..copy.clone()
    };
    let settled = ended(&copies[0], CopyState::Rejected, 75);
    let refused = ended(&copies[1], CopyState::Rejected, 0);
    for (before, after) in copies.iter().zip([&settled, &refused]) {
        let saved = store.save_copy(&lease, USER, before, after, None);
        saved.await.unwrap();
    }
    let found = async |user, follower, at| {
        let found = store.exits_never_placed(user, &account(follower), at).await;
        ids(&found.unwrap()).len()
    };
    assert_eq!(found(USER, "F", now()).await, 1);
    assert_eq!(found("U2", "F", now()).await, 0);
    assert_eq!(found(USER, "G", now()).await, 0);
    assert_eq!(found(USER, "F", now() + TimeDelta::days(1)).await, 0);

    let unknown = ended(&settled, CopyState::Unknown, 75);
    let saved = store.save_copy(&lease, USER, &settled, &unknown, None);
    saved.await.unwrap();
    assert_eq!(
        found(USER, "F", now()).await,
        0,
        "it is looked for elsewhere"
    );
}

/// They were saved before the field was there.
#[tokio::test]
async fn a_copy_and_a_book_without_the_newer_lists_are_read() {
    let (db, _, book, copies) = with_copies("older_rows").await;
    for (collection, field) in [("copies", "copy.refused"), ("books", "book.still_held")] {
        let rows = db.raw.collection::<Document>(collection);
        let unset = doc! { "$unset": { field: "" } };
        let changed = rows.update_many(doc! {}, unset).await.unwrap();
        assert!(changed.modified_count > 0, "{field}");
    }
    assert_eq!(db.store.open_copies(USER).await, Ok(copies));
    let without = Book {
        still_held: vec![],
        ..book
    };
    assert_eq!(saved_book(&db).await, without);
}

#[tokio::test]
async fn a_fill_and_a_setup_can_be_read_alone() {
    let (db, _, _, _) = with_copies("fill_alone").await;
    let store = &db.store;
    assert_eq!(store.fill(USER, "f1").await, Ok(Some(fill("f1"))));
    assert_eq!(store.fill("U2", "f1").await, Ok(None));
    assert_eq!(store.setup(USER, "S1").await, Ok(Some(running())));
    assert_eq!(store.setup(USER, "S9").await, Ok(None));
}

/// The fill of an entry that had ended, its book and the exit for it.
#[tokio::test]
async fn a_late_fill_is_saved_with_its_exit_or_not_at_all() {
    let (db, lease, book, copies) = with_copies("late_exit").await;
    let store = &db.store;
    let (entry, exit) = (&copies[1], full_copy("late"));
    let exit = Copy {
        state: CopyState::Pending,
        ..exit
    };
    let after = filled(entry, 10);
    let changed = counted(&book, entry, 10);
    let stopped = Setup {
        state: SetupState::Off,
        ..running()
    };
    let save_it = |setup: Setup| {
        let (changed, exit, after, lease) = (&changed, &exit, &after, &lease);
        async move {
            let change = CopyChange {
                book: Some(changed),
                setup: Some(&setup),
                exit: Some(exit),
                ..CopyChange::new(entry, after)
            };
            store.save_change(lease, USER, &change).await
        }
    };

    // The user turned the setup off meanwhile, so there should be no exit.
    assert_eq!(save_it(stopped).await, Err(StoreError::Conflict));
    assert_eq!(saved_book(&db).await, book);
    assert_eq!(store.copy(USER, "late").await, Ok(None));

    save_it(running()).await.unwrap();
    assert_eq!(save_it(running()).await, Ok(vec![]), "it is saved already");

    assert_eq!(store.copy(USER, &entry.id).await, Ok(Some(after.clone())));
    let saved = saved_book(&db).await;
    assert_eq!(
        (&saved.held, saved.version),
        (&changed.held, book.version + 1)
    );
    let open = store.open_copies(USER).await.unwrap();
    assert_eq!(open, [copies[0].clone(), exit.clone()]);
}

/// Every second this is asked for each account, and copies are kept for years.
#[tokio::test]
async fn exits_that_are_written_off_are_found_without_reading_old_copies() {
    let (db, _, _, copies) = with_copies("written_off_plan").await;
    let rows = db.raw.collection::<Document>("copies");
    let row = rows.find_one(doc! {}).await.unwrap().unwrap();
    let bson_date = |at: DateTime<Utc>| mongodb::bson::DateTime::from_millis(at.timestamp_millis());
    let day = |days: i64| bson_date(now() - TimeDelta::days(days));
    let old = (0..3000).map(|number| {
        let mut old = row.clone();
        old.insert("_id", doc! { "user": USER, "id": format!("old{number}") });
        old.insert("created_at", day(2 + number % 300));
        let copy = old.get_document_mut("copy").unwrap();
        copy.insert("is_written_off", true);
        if number == 7 {
            let open = doc! { "order_tag": "T1", "filled_units": 0_i64, "open_units": 75_i64 };
            copy.insert("still_open", [open].to_vec());
        }
        old
    });
    rows.insert_many(old).await.unwrap();
    db.raw.run_command(doc! { "profile": 2 }).await.unwrap();

    let found = db
        .store
        .exits_with_old_orders(USER, &copies[0].follower, now());

    assert_eq!(found.await.unwrap().len(), 1);
    db.raw.run_command(doc! { "profile": 0 }).await.unwrap();
    let looks = db.raw.collection::<Document>("system.profile");
    let filter = doc! { "op": "query", "command.find": "copies" };
    let look = looks.find_one(filter).await.unwrap().unwrap();
    let plan = look.get_str("planSummary").unwrap();
    assert!(!plan.contains("COLLSCAN"), "{plan}");
    let read = look.get_i32("docsExamined").unwrap();
    assert!(read <= 1 + copies.len() as i32, "{read} read: {plan}");
}

/// Whether the account can show all fills of our own when the last copy, an exit, leaves.
#[tokio::test]
async fn a_fill_that_was_counted_just_now_is_found() {
    let (db, lease, book, copies) = with_copies("may_have_filled").await;
    let (store, minute) = (&db.store, TimeDelta::seconds(60));
    let exit = Copy {
        id: "X1".into(),
        ..copies[0].clone()
    };
    let may_have = || async {
        let since = db.clock.now() - minute;
        store.may_have_filled(USER, &exit, since).await.unwrap()
    };
    // Those that wait have placed nothing.
    assert!(!may_have().await);
    let on_its_way = sent(&copies[0]);
    let saved = store.save_copy(&lease, USER, &copies[0], &on_its_way, None);
    saved.await.unwrap();
    assert!(may_have().await);
    let after = filled(&copies[0], 10);
    let changed = counted(&book, &copies[0], 10);
    let saved = store.save_copy(&lease, USER, &on_its_way, &after, Some(&changed));
    saved.await.unwrap();
    assert!(may_have().await);
    // A change without a fill is none.
    db.clock.advance(5);
    let told = Copy {
        message: Some("late".into()),
        ..after.clone()
    };
    let saved = store.save_copy(&lease, USER, &after, &told, None);
    saved.await.unwrap();
    db.clock.advance(55);
    assert!(may_have().await);

    db.clock.advance(1);

    assert!(!may_have().await);
    let other = Copy {
        follower: account("G"),
        ..exit.clone()
    };
    let since = db.clock.now() - TimeDelta::days(1);
    assert_eq!(store.may_have_filled(USER, &exit, since).await, Ok(true));
    assert_eq!(store.may_have_filled(USER, &other, since).await, Ok(false));
}
