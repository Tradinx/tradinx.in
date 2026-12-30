//! What the user says with "Done" is saved with the alert that it is about, or not at
//! all.

use mongodb::bson::doc;
use tradinx::alerts::{Alert, AlertKind, SavedAlert};
use tradinx::store::{DoneChange, Lease, StoreError};
use tradinx_core::{Book, Copy};

use crate::alerts::alert;
use crate::copies::with_copies;
use crate::failures::not_confirmed;
use crate::mongo::TestDb;
use crate::samples::*;

async fn raise(db: &TestDb, alert: &Alert) -> SavedAlert {
    db.store.raise_alert(USER, alert).await.unwrap();
    db.store.open_alerts(USER).await.unwrap().remove(0)
}

/// An alert, the book, and an exit as it was and as it is after it.
async fn told(name: &str) -> (TestDb, Lease, SavedAlert, Book, (Copy, Copy)) {
    let (db, lease, book, copies) = with_copies(name).await;
    let seen = raise(&db, &alert(AlertKind::ExitedTooMuch)).await;
    let known = Copy {
        known_too_many: 5,
        ..copies[0].clone()
    };
    (db, lease, seen, book, (copies[0].clone(), known))
}

async fn exit_of(db: &TestDb, exit: &Copy) -> Copy {
    db.store.copy(USER, &exit.id).await.unwrap().unwrap()
}

#[tokio::test]
async fn nothing_is_done_when_something_has_changed_since_it_was_read() {
    let (db, lease, first, book, exit) = told("done_changed").await;
    let save = async |seen, book: &Book, exit| {
        let change = DoneChange {
            seen,
            books: &[(book.clone(), false)],
            exits: std::slice::from_ref(exit),
        };
        db.store.save_done(&lease, USER, &change).await
    };
    // The same is told once more, and then something else in the same moment.
    db.clock.advance(1);
    let again = raise(&db, &alert(AlertKind::ExitedTooMuch)).await;
    let done = save(&first, &book, &exit).await;
    assert_eq!(done, Err(StoreError::Conflict));
    let other = Alert {
        text: "The second text.".into(),
        ..alert(AlertKind::ExitedTooMuch)
    };
    let seen = raise(&db, &other).await;
    assert_ne!(first.at, again.at);
    assert_eq!(again.at, seen.at);
    let old = Book {
        version: book.version - 1,
        ..book.clone()
    };
    let changed = (exit.1.clone(), exit.0.clone());
    for (seen, book, exit) in [
        (&again, &book, &exit),
        (&seen, &old, &exit),
        (&seen, &book, &changed),
    ] {
        let done = save(seen, book, exit).await;
        assert_eq!(done, Err(StoreError::Conflict));
    }
    let open = db.store.open_alerts(USER).await.unwrap();
    assert_eq!(open, std::slice::from_ref(&seen));
    assert_eq!(saved_book(&db).await, book);
    assert_eq!(exit_of(&db, &exit.0).await, exit.0);

    let done = save(&seen, &book, &exit).await;

    assert_eq!(done, Ok(Vec::new()));
    assert_eq!(db.store.open_alerts(USER).await.unwrap(), []);
    assert_eq!(saved_book(&db).await.version, book.version + 1);
    assert_eq!(exit_of(&db, &exit.0).await, exit.1);
}

/// MongoDB has saved it, and the answer is lost.
#[tokio::test]
async fn it_is_done_once_when_the_answer_is_lost() {
    let (db, lease, seen, book, exit) = told("done_lost").await;
    let mut how = not_confirmed();
    how.insert("errorLabels", ["TransientTransactionError"]);
    let turn = db.fail(doc! { "times": 1 }, "commitTransaction", how).await;
    let change = DoneChange {
        seen: &seen,
        books: &[(book.clone(), false)],
        exits: std::slice::from_ref(&exit),
    };

    let done = db.store.save_done(&lease, USER, &change).await;

    db.stop_failing(turn).await;
    assert_eq!(done, Ok(Vec::new()));
    assert_eq!(saved_book(&db).await.version, book.version + 1);
    assert_eq!(db.store.open_alerts(USER).await.unwrap(), []);
}
