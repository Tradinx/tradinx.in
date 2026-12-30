//! Pause and resume of a setup, and all that can be done with one follower of it.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Extension;
use serde::{Deserialize, Serialize};
use tradinx_core::AccountId;

use super::body::{leave_open, read, whole, Body};
use super::errors::{json, ApiError};
use super::guard::User;
use super::look::{units_of, Look};
use super::misfit::Question;
use super::setups::shown;
use super::{apart, Answer, Shared};
use crate::run::{left_places, LeftPlaces, Place, StateError};

/// Of a follower: the setup and the ID that the site knows the account by.
type Ids = (String, String);

pub async fn pause(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    Path(id): Path<String>,
) -> Answer {
    apart(async move {
        let done = shared.desk.runner.pause_setup(&user, &id).await;
        changed(&shared, &user, &id, done).await
    })
    .await
}

pub async fn resume(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    Path(id): Path<String>,
) -> Answer {
    apart(async move {
        let done = shared.desk.runner.resume_setup(&user, &id).await;
        changed(&shared, &user, &id, done).await
    })
    .await
}

async fn changed(shared: &Shared, user: &str, id: &str, done: Result<(), StateError>) -> Answer {
    done?;
    shown(shared, user, id, StatusCode::OK).await
}

pub async fn pause_follower(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    Path(ids): Path<Ids>,
) -> Answer {
    apart(async move {
        let one = Follower::find(&shared, &user, &ids).await?;
        let runner = &shared.desk.runner;
        let done = runner.pause_follower(&user, one.setup_id, &one.account);
        one.changed(done.await).await
    })
    .await
}

pub async fn resume_follower(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    Path(ids): Path<Ids>,
    body: Body,
) -> Answer {
    let leave_open = leave_open(body)?;
    apart(async move {
        let one = Follower::find(&shared, &user, &ids).await?;
        let runner = &shared.desk.runner;
        let done = runner.resume_follower(&user, one.setup_id, &one.account, leave_open);
        // Whether it still waits for the next day is in the setup.
        one.changed(done.await.map(|_| ())).await
    })
    .await
}

pub async fn stop_follower(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    Path(ids): Path<Ids>,
    body: Body,
) -> Answer {
    let leave_open = leave_open(body)?;
    apart(async move {
        let one = Follower::find(&shared, &user, &ids).await?;
        let runner = &shared.desk.runner;
        let done = runner.stop_follower(&user, one.setup_id, &one.account, leave_open);
        one.changed(done.await).await
    })
    .await
}

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Yes {
    /// Of the last `doesNotFit`, when the user says yes to it.
    #[serde(default)]
    numbers_seen: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Leaving {
    /// Units that an earlier exit may have closed. An alert names them.
    in_doubt: i64,
    /// An order can still fill, and its exit follows then.
    is_waiting: bool,
}

pub async fn exit_follower(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    Path(ids): Path<Ids>,
    body: Body,
) -> Answer {
    let body = whole(body)?;
    apart(async move {
        let one = Follower::find(&shared, &user, &ids).await?;
        let yes: Yes = read(&body)?;
        one.exit_all(yes.numbers_seen.as_deref()).await
    })
    .await
}

struct Follower<'a> {
    shared: &'a Shared,
    look: Look,
    setup_id: &'a str,
    account: AccountId,
}

impl<'a> Follower<'a> {
    /// Only one of this user is found.
    async fn find(
        shared: &'a Shared,
        user: &str,
        (setup_id, account): &'a Ids,
    ) -> Result<Follower<'a>, ApiError> {
        let look = Look::at(shared, user).await?;
        let setup = shared.desk.store.setup(user, setup_id).await?;
        let setup = setup.ok_or_else(ApiError::not_found)?;
        let mut accounts = setup.followers.into_iter().map(|row| row.account);
        let account = accounts.find(|own| look.numbers.find(account) == Some(own));
        Ok(Follower {
            shared,
            account: account.ok_or_else(ApiError::not_found)?,
            look,
            setup_id,
        })
    }

    async fn changed(&self, done: Result<(), StateError>) -> Answer {
        match done {
            Ok(()) => shown(self.shared, &self.look.user, self.setup_id, StatusCode::OK).await,
            Err(StateError::HoldsCopied) => Err(self.holds_copied().await),
            Err(error) => Err(self.hidden(error)),
        }
    }

    fn hidden(&self, error: StateError) -> ApiError {
        ApiError::from(error).map_text(|text| self.look.text(&text))
    }

    async fn holds_copied(&self) -> ApiError {
        let store = &self.shared.desk.store;
        let left = left_places(store, &self.look.user, self.setup_id).await;
        let left = left.unwrap_or_else(|_| LeftPlaces::unknown());
        let own = |places: Vec<Place>| {
            let own = places.into_iter().filter(|row| row.account == self.account);
            own.collect()
        };
        let left = LeftPlaces {
            open: own(left.open),
            leaving: own(left.leaving),
            waiting: own(left.waiting),
            is_unknown: left.is_unknown,
        };
        let known = units_of(self.shared, &self.look, &[left]).await;
        self.hidden(StateError::HoldsCopied).with_units(known)
    }

    async fn exit_all(&self, numbers_seen: Option<&str>) -> Answer {
        let (runner, user) = (&self.shared.desk.runner, &self.look.user);
        let question = Question {
            look: &self.look,
            about: format!("exit all/{}/{}", self.setup_id, self.account.0),
            numbers_seen,
        };
        let ask = |numbers| runner.exit_all(user, self.setup_id, &self.account, numbers);
        let answer = match ask(Vec::new()).await {
            Err(StateError::DoesNotFit(places)) if question.is_answered(Some(&places)) => {
                ask(places).await
            }
            answer => answer,
        };
        match answer {
            Ok(done) => {
                let in_doubt = done.exits.iter().map(|(_, exit)| exit.in_doubt).sum();
                let leaving = Leaving {
                    in_doubt,
                    is_waiting: done.is_waiting,
                };
                Ok(json(StatusCode::ACCEPTED, &leaving))
            }
            Err(StateError::DoesNotFit(places)) => {
                let text = |places| StateError::DoesNotFit(places).to_string();
                Err(question.ask(self.shared, &places, text).await)
            }
            Err(error) => Err(self.hidden(error)),
        }
    }
}
