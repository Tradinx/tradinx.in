//! Alerts about open units are saved with every save that changes them, and are
//! given back to be told.

use mongodb::bson::doc;
use tradinx::alerts::{Alert, AlertKind};
use tradinx::store::{CopyChange, Lease, Saved, Store};
use tradinx_core::{Book, Copy, CopyState, Step};

use crate::copies::{counted, filled, with_copies};
use crate::mongo::TestDb;
use crate::samples::*;

/// What one kind of save gives back.
enum Save {
    Step(Box<Step>),
    Copy(Box<(Copy, Copy, Book)>),
    NewBook(Box<Book>),
}

impl Save {
    /// `version` is the one of the saved book.
    async fn run(&self, store: &Store, lease: &Lease, version: u64) -> Vec<Alert> {
        let setup = running();
        match self {
            Save::Step(step) => match store.save_step(lease, USER, &setup, version, step).await {
                Ok(Saved::New(raised)) => raised,
                other => panic!("{other:?}"),
            },
            Save::Copy(change) => {
                let (before, after, book) = &**change;
                let change = CopyChange {
                    book: Some(book),
                    ..CopyChange::new(before, after)
                };
                store.save_change(lease, USER, &change).await.unwrap()
            }
            Save::NewBook(book) => {
                let begun = store.create_book(lease, USER, &setup, Some(version), book);
                begun.await.unwrap().raised
            }
        }
    }
}

/// F holds 10 units, and the lead has none any more.
async fn with_open_units(name: &str) -> (TestDb, Lease, Book, Vec<Copy>) {
    let (db, lease, book, copies) = with_copies(name).await;
    let after = filled(&copies[1], 10);
    let held = Book {
        lead_net: Vec::new(),
        ..counted(&book, &copies[1], 10)
    };
    let save = db
        .store
        .save_copy(&lease, USER, &copies[1], &after, Some(&held));
    let raised = save.await.unwrap();
    assert_eq!(summary(&raised), [(AlertKind::ExitNeeded, Some(10))]);
    let book = saved_book(&db).await;
    (db, lease, book, vec![copies[0].clone(), after])
}

fn summary(alerts: &[Alert]) -> Vec<(AlertKind, Option<i64>)> {
    alerts.iter().map(|one| (one.kind, one.units)).collect()
}

async fn open(db: &TestDb) -> Vec<Alert> {
    let open = db.store.open_alerts(USER).await.unwrap();
    open.into_iter().map(|row| row.alert).collect()
}

/// Also when MongoDB never confirms the commit, and the save is looked up.
#[tokio::test]
async fn every_save_gives_back_what_it_has_raised() {
    for is_confirmed in [true, false] {
        for case in ["step", "copy", "book"] {
            let name = format!("open_{case}_{is_confirmed}");
            let (db, lease, book, copies) = with_open_units(&name).await;
            let more = counted(&book, &copies[0], 5);
            let save = match case {
                "step" => Save::Step(Box::new(Step {
                    book: more,
                    fill: None,
                    copies: Vec::new(),
                    late_price: None,
                })),
                "copy" => {
                    let after = filled(&copies[0], 5);
                    Save::Copy(Box::new((copies[0].clone(), after, more)))
                }
                _ => Save::NewBook(Box::new(with_order(&empty_book("S1"), 10))),
            };
            let turn = match is_confirmed {
                true => None,
                false => {
                    let how = doc! {
                        "writeConcernError": { "code": 64, "errmsg": "waiting timed out" }
                    };
                    Some(db.fail("alwaysOn", "commitTransaction", how).await)
                }
            };

            let raised = save.run(&db.store, &lease, book.version).await;

            if let Some(turn) = turn {
                db.stop_failing(turn).await;
            }
            let wanted = match case {
                "book" => (AlertKind::LeftBehind, Some(10)),
                _ => (AlertKind::ExitNeeded, Some(15)),
            };
            assert_eq!(summary(&raised), [wanted], "{name}");
            assert_eq!(open(&db).await, raised, "{name}");
        }
    }
}

/// Nothing is written, so the user is not told again.
#[tokio::test]
async fn an_alert_with_the_same_number_is_left_alone() {
    let (db, lease, book, _) = with_open_units("open_same").await;
    let count = || async { db.store.open_alerts(USER).await.unwrap()[0].count };
    let before = count().await;
    let same = Save::Step(Box::new(Step {
        fill: None,
        copies: Vec::new(),
        ..step(&with_order(&book, 10), "f2", 0)
    }));
    assert_eq!(same.run(&db.store, &lease, book.version).await, []);
    assert_eq!(count().await, before);
}

/// Two saves of the same change: only one of them tells the user.
#[tokio::test]
async fn a_change_that_was_saved_before_raises_nothing() {
    let (db, lease, book, copies) = with_copies("open_repeat").await;
    let after = filled(&copies[1], 10);
    let held = Book {
        lead_net: Vec::new(),
        ..counted(&book, &copies[1], 10)
    };
    let save_it = || {
        let store = &db.store;
        store.save_copy(&lease, USER, &copies[1], &after, Some(&held))
    };
    assert_eq!(save_it().await.unwrap().len(), 1);
    assert_eq!(save_it().await, Ok(vec![]));
}

#[tokio::test]
async fn lost_exits_are_written_off_with_the_book_or_not_at_all() {
    let (db, lease, book, copies) = with_copies("open_written_off").await;
    let store = &db.store;
    let after = Copy {
        state: CopyState::Skipped,
        ..copies[1].clone()
    };
    let lost = [copies[0].id.clone()];
    let old = Book {
        version: book.version - 1,
        ..book.clone()
    };
    for (book, is_saved) in [(&old, false), (&book, true)] {
        let change = CopyChange {
            book: Some(book),
            written_off: &lost,
            ..CopyChange::new(&copies[1], &after)
        };
        let saved = store.save_change(&lease, USER, &change).await;
        assert_eq!(saved.is_ok(), is_saved);
        let lost = store.copy(USER, &lost[0]).await.unwrap().unwrap();
        let wanted = Copy {
            is_written_off: is_saved,
            ..copies[0].clone()
        };
        assert_eq!(lost, wanted);
    }
}
