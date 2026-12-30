//! Turning a setup on takes up to two minutes. It is begun here, and its end is seen
//! in the setup. It is kept in memory only: a setup that a restart has caught at it is
//! simply off.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Extension;
use serde::Serialize;
use tradinx_core::SetupState;

use super::body::{leave_open, Body};
use super::errors::{json, ApiError};
use super::guard::User;
use super::look::{refused, units_of, Look};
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
}

impl Starts {
    fn rows(&self) -> MutexGuard<'_, Rows> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// By setup. Whoever shows a setup takes them before its state is read: a start that
    /// ends in between would look like one that nobody has asked for.
    pub fn all_of(&self, user: &str) -> BTreeMap<String, Start> {
        let rows = self.rows();
        let own = rows.rows.iter().filter(|((owner, _), _)| owner == user);
        own.map(|((_, setup_id), (_, start))| (setup_id.clone(), start.clone()))
            .collect()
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
        rows.rows.insert(key, (number, Start::UnderWay));
        Some(number)
    }

    /// Nothing is kept of one that worked.
    fn is_over(&self, user: &str, setup_id: &str, number: u64, error: Option<ApiError>) {
        let (mut rows, key) = (self.rows(), key(user, setup_id));
        if rows.rows.get(&key).map(|(own, _)| *own) != Some(number) {
            return;
        }
        match error {
            Some(error) => rows.rows.insert(key, (number, Start::Failed { error })),
            None => rows.rows.remove(&key),
        };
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
        self.rows().rows.remove(&key(user, setup_id));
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
    let error = match begin.await {
        Ok(Ok(_)) => None,
        // Somebody else was faster, so it is on.
        Ok(Err(refusal)) if refusal.reason == Reason::AlreadyOn => None,
        Ok(Err(refusal)) => Some(refused(&shared, &user, &id, refusal).await),
        Err(_) => Some(ApiError::not_ready("Turning on broke off. Try again.")),
    };
    shared.starts.is_over(&user, &id, number, error);
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct TurnedOff {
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
    async fn new(shared: &Shared, look: &Look, then: &LeftOpen, now: LeftPlaces) -> TurnedOff {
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
        let error = || Some(ApiError::not_ready("late"));

        starts.is_over("U1", "S1", first, error());
        assert_eq!(starts.of("U1", "S1"), Some(Start::UnderWay));
        starts.forget_failed("U1", "S1");
        assert_eq!(starts.of("U1", "S1"), Some(Start::UnderWay));

        starts.is_over("U1", "S1", second, error());
        assert!(matches!(starts.of("U1", "S1"), Some(Start::Failed { .. })));
        starts.forget_failed("U1", "S1");
        assert_eq!(starts.of("U1", "S1"), None);
    }
}
