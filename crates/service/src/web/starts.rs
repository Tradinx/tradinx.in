//! Turning a setup on takes up to two minutes. It is begun here, and its end is seen
//! in the setup. It is kept in memory only: a setup that a restart has caught at it is
//! simply off. So is what a start has to say that worked.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Extension;
use chrono::NaiveDate;
use serde::Serialize;
use tradinx_core::{AccountId, SetupState};

use super::body::{leave_open, Body};
use super::errors::{json, ApiError};
use super::guard::User;
use super::look::{refused, units_of, Look};
use super::numbers::Numbers;
use super::views::OpenUnits;
use super::{apart, ok, Answer, Shared};
use crate::control::wire::{Reason, Refusal};
use crate::run::{left_places, LeftOpen, LeftPlaces, NotReady, TurnOnError};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "state", rename_all = "camelCase")]
pub enum Start {
    UnderWay,
    Failed { error: ApiError },
}

/// By user and setup.
type Key = (String, String);

#[derive(Default)]
pub struct Starts(Mutex<Rows>);

#[derive(Default)]
struct Rows {
    /// How many there were, so that a late end is not taken for that of a new one.
    begun: u64,
    rows: BTreeMap<Key, (u64, Start)>,
    /// Of those that worked: the day, and the accounts whose loss of that day does not
    /// count, because nobody knows it.
    not_kept: BTreeMap<Key, (NaiveDate, Vec<String>)>,
}

/// What is kept for one user, by setup.
pub struct Kept {
    starts: BTreeMap<String, Start>,
    not_kept: BTreeMap<String, Vec<String>>,
}

impl Kept {
    pub fn start_of(&self, setup_id: &str) -> Option<Start> {
        self.starts.get(setup_id).cloned()
    }

    pub fn loss_not_kept(&self, setup_id: &str) -> Vec<String> {
        self.not_kept.get(setup_id).cloned().unwrap_or_default()
    }
}

/// How a start has ended.
enum End {
    /// With the accounts whose loss of this day is not kept.
    Worked(NaiveDate, Vec<String>),
    Failed(ApiError),
}

impl Starts {
    fn rows(&self) -> MutexGuard<'_, Rows> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whoever shows a setup takes them before its state is read: a start that ends in
    /// between would look like one that nobody has asked for.
    pub fn all_of(&self, user: &str, today: NaiveDate) -> Kept {
        let rows = self.rows();
        let starts = rows.rows.iter().filter(|((owner, _), _)| owner == user);
        let not_kept = rows.not_kept.iter();
        let not_kept = not_kept.filter(|((owner, _), (day, _))| owner == user && *day == today);
        Kept {
            starts: starts
                .map(|((_, setup_id), (_, start))| (setup_id.clone(), start.clone()))
                .collect(),
            not_kept: not_kept
                .map(|((_, setup_id), (_, accounts))| (setup_id.clone(), accounts.clone()))
                .collect(),
        }
    }

    pub fn of(&self, user: &str, setup_id: &str) -> Option<Start> {
        let rows = self.rows();
        let row = rows.rows.get(&key(user, setup_id));
        row.map(|(_, start)| start.clone())
    }

    /// None when one is under way already.
    fn begin(&self, user: &str, setup_id: &str) -> Option<u64> {
        let (mut rows, key) = (self.rows(), key(user, setup_id));
        if matches!(rows.rows.get(&key), Some((_, Start::UnderWay))) {
            return None;
        }
        rows.begun += 1;
        let number = rows.begun;
        rows.not_kept.remove(&key);
        rows.rows.insert(key, (number, Start::UnderWay));
        Some(number)
    }

    fn is_over(&self, user: &str, setup_id: &str, number: u64, end: End) {
        let (mut rows, key) = (self.rows(), key(user, setup_id));
        if rows.rows.get(&key).map(|(own, _)| *own) != Some(number) {
            return;
        }
        match end {
            End::Failed(error) => {
                rows.rows.insert(key, (number, Start::Failed { error }));
            }
            End::Worked(day, not_kept) => {
                rows.rows.remove(&key);
                if !not_kept.is_empty() {
                    rows.not_kept.insert(key, (day, not_kept));
                }
            }
        }
    }

    /// The setup was changed, so what was wrong may be right now.
    pub fn forget_failed(&self, user: &str, setup_id: &str) {
        let (mut rows, key) = (self.rows(), key(user, setup_id));
        if matches!(rows.rows.get(&key), Some((_, Start::Failed { .. }))) {
            rows.rows.remove(&key);
        }
    }

    /// The setup is off or gone, and so is a start that was under way.
    pub fn forget(&self, user: &str, setup_id: &str) {
        let (mut rows, key) = (self.rows(), key(user, setup_id));
        rows.rows.remove(&key);
        rows.not_kept.remove(&key);
    }
}

fn key(user: &str, setup_id: &str) -> Key {
    (user.to_string(), setup_id.to_string())
}

/// It has begun. Nothing else is said, because the setup says it.
#[derive(Serialize)]
struct Begun {}

pub async fn on(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    Path(id): Path<String>,
    body: Body,
) -> Answer {
    let leave_open = leave_open(body)?;
    let setup = shared.desk.store.setup(&user, &id).await?;
    let setup = setup.ok_or_else(ApiError::not_found)?;
    let is_under_way = shared.starts.of(&user, &id) == Some(Start::UnderWay);
    if setup.state != SetupState::Off && !is_under_way {
        let refusal: Refusal = match shared.desk.runner.is_not_off(&user, &id) {
            true => NotReady::BeingTurnedOff.into(),
            false => TurnOnError::NotOff.into(),
        };
        return Err(refusal.into());
    }
    if let Some(number) = shared.starts.begin(&user, &id) {
        tokio::spawn(start(shared, (user, id), number, leave_open));
    }
    Ok(json(StatusCode::ACCEPTED, &Begun {}))
}

async fn start(shared: Shared, (user, id): Key, number: u64, leave_open: bool) {
    // A task of its own, so that one that breaks off is not under way for ever.
    let (desk, own) = (shared.desk.clone(), (user.clone(), id.clone()));
    let begin = tokio::spawn(async move { desk.begin(&own.0, &own.1, leave_open).await });
    let end = match begin.await {
        Ok(Ok(done)) => End::Worked(shared.today(), ids_of(&shared, &user, &done.loss_not_kept)),
        // Somebody else was faster, so it is on.
        Ok(Err(refusal)) if refusal.reason == Reason::AlreadyOn => {
            End::Worked(shared.today(), Vec::new())
        }
        Ok(Err(refusal)) => End::Failed(refused(&shared, &user, &id, refusal).await),
        Err(_) => End::Failed(ApiError::not_ready("Turning on broke off. Try again.")),
    };
    shared.starts.is_over(&user, &id, number, end);
}

fn ids_of(shared: &Shared, user: &str, accounts: &[AccountId]) -> Vec<String> {
    let numbers = Numbers::new(&shared.key, user);
    accounts.iter().map(|account| numbers.id(account)).collect()
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TurnedOff {
    /// What nobody exits any more. With it are units that an exit may just have
    /// closed. None when nobody knows it.
    left_open: Option<Vec<OpenUnits>>,
    /// Then the user must not exit them by hand yet.
    exit_may_be_out: bool,
    /// An order that is being cancelled can still add units.
    entry_may_fill: bool,
}

impl TurnedOff {
    /// `then` is what was open at that moment, and `now` what is read after it. An
    /// order that was out then may still be so, whatever the book says by now.
    pub async fn new(shared: &Shared, look: &Look, then: &LeftOpen, now: LeftPlaces) -> TurnedOff {
        let is_unknown = now.is_unknown || then.is_unknown;
        let known = LeftPlaces {
            waiting: Vec::new(),
            ..now.clone()
        };
        let known = units_of(shared, look, &[known]).await;
        TurnedOff {
            // Some of them would look like all.
            left_open: (!is_unknown).then_some(known.units),
            exit_may_be_out: is_unknown || !now.leaving.is_empty() || !then.leaving.is_empty(),
            entry_may_fill: is_unknown || !now.waiting.is_empty() || !then.waiting.is_empty(),
        }
    }
}

pub async fn off(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    Path(id): Path<String>,
    body: Body,
) -> Answer {
    let leave_open = leave_open(body)?;
    apart(async move {
        let done = match shared.desk.end(&user, &id, leave_open).await {
            Ok(done) => done,
            Err(refusal) => return Err(refused(&shared, &user, &id, refusal).await),
        };
        shared.starts.forget(&user, &id);
        // It is off whether this can be read or not.
        let left = left_places(&shared.desk.store, &user, &id).await;
        let left = left.unwrap_or_else(|_| LeftPlaces::unknown());
        let look = Look::at(&shared, &user).await?;
        ok(&TurnedOff::new(&shared, &look, &done.left_open, left).await)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_end_is_not_that_of_a_new_start() {
        let starts = Starts::default();
        let first = starts.begin("U1", "S1").unwrap();
        assert_eq!(starts.begin("U1", "S1"), None);
        assert!(starts.begin("U2", "S1").is_some(), "another user");
        starts.forget("U1", "S1");
        let second = starts.begin("U1", "S1").unwrap();
        let error = || End::Failed(ApiError::not_ready("late"));

        starts.is_over("U1", "S1", first, error());
        assert_eq!(starts.of("U1", "S1"), Some(Start::UnderWay));
        starts.forget_failed("U1", "S1");
        assert_eq!(starts.of("U1", "S1"), Some(Start::UnderWay));

        starts.is_over("U1", "S1", second, error());
        assert!(matches!(starts.of("U1", "S1"), Some(Start::Failed { .. })));
        starts.forget_failed("U1", "S1");
        assert_eq!(starts.of("U1", "S1"), None);
    }

    #[test]
    fn a_loss_that_is_not_kept_is_said_on_its_own_day_only() {
        let starts = Starts::default();
        let day = NaiveDate::from_ymd_opt(2027, 1, 4).unwrap();
        let begun = starts.begin("U1", "S1").unwrap();
        starts.is_over("U1", "S1", begun, End::Worked(day, vec!["F1".into()]));

        let said = |user, day| starts.all_of(user, day).loss_not_kept("S1");
        assert_eq!(said("U1", day), ["F1"]);
        assert!(said("U2", day).is_empty());
        assert!(said("U1", day.succ_opt().unwrap()).is_empty());
        starts.begin("U1", "S1").unwrap();
        assert!(said("U1", day).is_empty(), "a new start begins anew");
    }
}
