//! Alerts about open units are saved with every save that changes them, and are
//! given back to be told.

use mongodb::bson::doc;
use tradinx::alerts::{Alert, AlertKind};
use tradinx::store::{CopyChange, Lease, Saved, Store, StoreError};
use tradinx_core::{Book, Copy, CopyKind, CopyState, Share, Step};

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

fn as_exit(copy: &Copy) -> Copy {
    let share = Share {
        parts: Vec::new(),
        is_flat: true,
    };
    Copy {
        kind: CopyKind::Exit { share },
        ..copy.clone()
    }
}

/// The first copy of the step as an exit in this state.
async fn in_state(db: &TestDb, lease: &Lease, exit: &Copy, state: CopyState) -> Copy {
    let after = Copy {
        state,
        ..as_exit(exit)
    };
    let saved = db.store.save_copy(lease, USER, exit, &after, None).await;
    saved.unwrap();
    after
}

async fn saved(db: &TestDb, copy: &Copy) -> Copy {
    db.store.copy(USER, &copy.id).await.unwrap().unwrap()
}

/// Also those that ended long ago: their orders can fill all the same. One that
/// is not worked out yet can be for units that are copied later.
#[tokio::test]
async fn exits_are_written_off_with_the_book_or_not_at_all() {
    let states = [
        (CopyState::Unknown, true),
        (CopyState::Rejected, true),
        (CopyState::PartlyCopied, true),
        (CopyState::Pending, false),
        (CopyState::Sent, false),
    ];
    for (state, is_over) in states {
        let (db, lease, book, copies) = with_copies(&format!("open_off_{state:?}")).await;
        let exit = in_state(&db, &lease, &copies[0], state).await;
        let after = Copy {
            state: CopyState::Skipped,
            ..copies[1].clone()
        };
        let old = Book {
            version: book.version - 1,
            ..book.clone()
        };
        for (book, is_saved) in [(&old, false), (&book, true)] {
            let change = CopyChange {
                book: Some(book),
                is_write_off: true,
                ..CopyChange::new(&copies[1], &after)
            };
            let result = db.store.save_change(&lease, USER, &change).await;
            assert_eq!(result.is_ok(), is_saved);
            let wanted = Copy {
                is_written_off: is_saved && is_over,
                ..exit.clone()
            };
            assert_eq!(saved(&db, &exit).await, wanted);
        }
    }
}

/// What it does later is told and changes no book, also after units were found gone.
#[tokio::test]
async fn an_exit_that_the_user_has_said_is_done_is_not_written_off() {
    let (db, lease, book, copies) = with_copies("open_off_done").await;
    let lost = in_state(&db, &lease, &copies[0], CopyState::Unknown).await;
    let done = Copy {
        is_left_behind: true,
        ..lost.clone()
    };
    let change = db.store.save_copy(&lease, USER, &lost, &done, None);
    change.await.unwrap();
    let after = Copy {
        state: CopyState::Skipped,
        ..copies[1].clone()
    };
    let change = CopyChange {
        book: Some(&book),
        is_write_off: true,
        ..CopyChange::new(&copies[1], &after)
    };
    db.store.save_change(&lease, USER, &change).await.unwrap();
    assert_eq!(saved(&db, &done).await, done);
}

/// The alerts about an exit of an earlier book need to know what it was for.
#[tokio::test]
async fn an_exit_of_an_earlier_book_is_not_written_off_with_this_one() {
    let (db, lease, book, copies) = with_copies("open_off_earlier").await;
    let lost = in_state(&db, &lease, &copies[0], CopyState::Unknown).await;
    let (setup, new) = (running(), with_order(&empty_book("S1"), 10));
    let begun = db
        .store
        .create_book(&lease, USER, &setup, Some(book.version), &new);
    let book = begun.await.unwrap().book;
    let after = Copy {
        state: CopyState::Skipped,
        ..copies[1].clone()
    };
    let change = CopyChange {
        book: Some(&book),
        is_write_off: true,
        ..CopyChange::new(&copies[1], &after)
    };
    db.store.save_change(&lease, USER, &change).await.unwrap();
    assert_eq!(saved(&db, &lost).await, lost);
}

/// What a late order has closed is saved with the exit that had the units.
#[tokio::test]
async fn others_change_with_an_exit_or_nothing_does() {
    let (db, lease, _, copies) = with_copies("open_others").await;
    let (exit, late) = (&copies[1], filled(&copies[1], 10));
    let closed = |closed_late| Copy {
        closed_late,
        ..copies[0].clone()
    };
    for (known, is_saved) in [(closed(5), false), (closed(0), true)] {
        let change = CopyChange {
            others: &[(known, closed(10))],
            beyond: 3,
            ..CopyChange::new(exit, &late)
        };
        let result = db.store.save_change(&lease, USER, &change).await;
        let raised = result.map(|raised| raised[0].kind);
        let wanted = match is_saved {
            true => Ok(AlertKind::ExitedTooMuch),
            false => Err(StoreError::Conflict),
        };
        assert_eq!(raised, wanted);
        let other = saved(&db, &copies[0]).await;
        assert_eq!(other, closed(if is_saved { 10 } else { 0 }));
        assert_eq!(saved(&db, exit).await == late, is_saved);
    }
}

/// Those that found units gone, those that the user has said are done, and those of an
/// earlier book.
#[tokio::test]
async fn exits_whose_units_are_in_no_book_are_found() {
    let (db, lease, book, copies) = with_copies("open_bookless").await;
    let store = &db.store;
    let of = |id: &str| Copy {
        id: id.into(),
        ..copies[0].clone()
    };
    let found = async |of: Copy, at| {
        let found = store.exits_without_book(USER, &of, at).await.unwrap();
        found.into_iter().map(|copy| copy.id).collect::<Vec<_>>()
    };
    let (this, none) = (copies[0].id.clone(), Vec::<String>::new());
    assert_eq!(found(of("X"), now()).await, none, "the book has them");

    let usual = as_exit(&copies[0]);
    let gone = Copy {
        found_gone: 5,
        ..usual.clone()
    };
    let done = Copy {
        is_left_behind: true,
        ..usual.clone()
    };
    let mut before = copies[0].clone();
    for bookless in [gone, done] {
        for (after, is_found) in [(&bookless, true), (&usual, false)] {
            let saved = store.save_copy(&lease, USER, &before, after, None);
            saved.await.unwrap();
            assert_eq!(found(of("X"), now()).await.len() == 1, is_found);
            before = after.clone();
        }
    }
    let (setup, new) = (running(), with_order(&empty_book("S1"), 10));
    let begun = store.create_book(&lease, USER, &setup, Some(book.version), &new);
    begun.await.unwrap();
    assert_eq!(found(of("X"), now()).await, std::slice::from_ref(&this));

    assert_eq!(found(of(&this), now()).await, none, "it is the exit itself");
    let elsewhere = Copy {
        follower: account("G"),
        ..of("X")
    };
    assert_eq!(found(elsewhere, now()).await, none);
    let other = Copy {
        key: key("I9"),
        ..of("X")
    };
    assert_eq!(found(other, now()).await, none);
    let tomorrow = now() + chrono::TimeDelta::days(1);
    assert_eq!(found(of("X"), tomorrow).await, none);
}
