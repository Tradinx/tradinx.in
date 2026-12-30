//! The buttons of an alert. Each counts only for the version of the alert that the user
//! has read, and the task of the user compares that once more.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Extension;
use serde::{Deserialize, Serialize};

use super::alerts::one;
use super::body::{object, whole, Body};
use super::errors::{json, ApiError, IsNow};
use super::guard::User;
use super::look::Look;
use super::misfit::Question;
use super::{apart, ok, Answer, Shared};
use crate::alerts::{AlertKind, SavedAlert};
use crate::run::{Done, DoneError, ExitNowError, Says, Seen, TakeLeadError};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Read {
    /// Of the alert.
    seen: String,
    /// Of the last `doesNotFit`, when the user says yes to it.
    #[serde(default)]
    numbers_seen: Option<String>,
    /// Only for "Done": the units are not gone after all.
    #[serde(default)]
    still_there: bool,
}

/// The alert is as the user has read it.
struct Asked<'a> {
    shared: &'a Shared,
    look: Look,
    id: &'a str,
    read: Read,
    saved: SavedAlert,
}

impl<'a> Asked<'a> {
    async fn new(
        shared: &'a Shared,
        user: &str,
        id: &'a str,
        body: &Bytes,
    ) -> Result<Asked<'a>, ApiError> {
        let look = Look::at(shared, user).await?;
        // Before anything of the body: to another user there is nothing here.
        let found = one(shared, &look, id).await?;
        let (row, now) = found.ok_or(ExitNowError::NotFound)?;
        let read = object::<Read>(body);
        let read = read.map_err(|(field, text)| ApiError::bad_question(text).at_maybe(field))?;
        if now.seen != read.seen {
            return Err(ApiError::from(ExitNowError::Changed).with(Some(IsNow::Alert(now))));
        }
        Ok(Asked {
            shared,
            look,
            id,
            read,
            // Nobody knows what is in the others.
            saved: row.saved.ok_or(ExitNowError::NoExit)?,
        })
    }

    fn question(&self, button: &str) -> Question<'_> {
        Question {
            look: &self.look,
            about: format!("{button}/{}", self.id),
            numbers_seen: self.read.numbers_seen.as_deref(),
        }
    }

    /// It has changed since it was read here. Without a newer text the error says it.
    async fn changed(&self, error: impl Into<ApiError>) -> ApiError {
        let error = self.hidden(error);
        let now = match one(self.shared, &self.look, self.id).await {
            Ok(Some((_, now))) => now,
            Ok(None) => return self.hidden(ExitNowError::NotFound),
            Err(error) => return error.into(),
        };
        let is_new = now.seen != self.read.seen;
        error.with(is_new.then_some(IsNow::Alert(now)))
    }

    fn hidden(&self, error: impl Into<ApiError>) -> ApiError {
        error.into().map_text(|text| self.look.text(&text))
    }
}

/// Units that an earlier exit may have closed. Another alert names them.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Rest {
    in_doubt: i64,
}

pub async fn exit(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    Path(id): Path<String>,
    body: Body,
) -> Answer {
    let body = whole(body)?;
    apart(async move { exit_now(&Asked::new(&shared, &user, &id, &body).await?).await }).await
}

async fn exit_now(asked: &Asked<'_>) -> Answer {
    let (runner, question) = (&asked.shared.desk.runner, asked.question("exit"));
    let (user, seen) = (&asked.look.user, Seen::from(&asked.saved));
    let answer = match runner.exit_now(user, seen.clone(), Vec::new()).await {
        Err(ExitNowError::DoesNotFit(places)) if question.is_answered(Some(&places)) => {
            runner.exit_now(user, seen, places).await
        }
        answer => answer,
    };
    let exits = match answer {
        Ok(exits) => exits,
        Err(ExitNowError::DoesNotFit(places)) => {
            let text = |places| ExitNowError::DoesNotFit(places).to_string();
            return Err(question.ask(asked.shared, &places, text).await);
        }
        Err(ExitNowError::Changed) => return Err(asked.changed(ExitNowError::Changed).await),
        Err(error) => return Err(asked.hidden(error)),
    };
    tracing::info!(alert = asked.id, "an exit was asked for on the site");
    let in_doubt = exits.iter().map(|exit| exit.in_doubt).sum();
    Ok(json(StatusCode::ACCEPTED, &Rest { in_doubt }))
}

pub async fn done(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    Path(id): Path<String>,
    body: Body,
) -> Answer {
    let body = whole(body)?;
    apart(async move {
        let asked = Asked::new(&shared, &user, &id, &body).await?;
        let done = match asked.saved.alert.kind {
            AlertKind::PositionChanged => goes_on_from_the_lead(&asked).await?,
            _ => is_done(&asked).await?,
        };
        tracing::info!(alert = id, "an alert was marked as done on the site");
        let in_doubt = done.in_doubt.iter().map(|row| row.units.abs()).sum();
        ok(&Rest { in_doubt })
    })
    .await
}

async fn is_done(asked: &Asked<'_>) -> Result<Done, ApiError> {
    let (runner, question) = (&asked.shared.desk.runner, asked.question("done"));
    let (user, seen) = (&asked.look.user, Seen::from(&asked.saved));
    let says = match asked.read.still_there {
        true => Says::StillThere,
        false => Says::Gone,
    };
    let sure = match runner.done(user, seen.clone(), says).await {
        Err(DoneError::DoesNotFit(places)) if question.is_answered(Some(&places)) => places,
        Err(DoneError::PositionUnknown) if question.is_answered(None) => Vec::new(),
        answer => return of_done(asked, &question, answer).await,
    };
    let answer = runner.done(user, seen, Says::GoneForSure(sure)).await;
    of_done(asked, &question, answer).await
}

async fn of_done(
    asked: &Asked<'_>,
    question: &Question<'_>,
    answer: Result<Done, DoneError>,
) -> Result<Done, ApiError> {
    let error = match answer {
        Ok(done) => return Ok(done),
        Err(error) => error,
    };
    Err(match error {
        DoneError::DoesNotFit(places) => {
            let text = |places| DoneError::DoesNotFit(places).to_string();
            question.ask(asked.shared, &places, text).await
        }
        DoneError::PositionUnknown => question.ask_unread(error),
        DoneError::Changed => asked.changed(error).await,
        error => asked.hidden(error),
    })
}

/// The user has compared the followers with what the alert says that the lead holds.
async fn goes_on_from_the_lead(asked: &Asked<'_>) -> Result<Done, ApiError> {
    let alert = &asked.saved.alert;
    let (Some(setup_id), Some(key), Some(held)) = (&alert.setup_id, &alert.key, alert.lead_holds)
    else {
        return Err(asked.hidden(DoneError::AsksForTheLead));
    };
    let runner = &asked.shared.desk.runner;
    let user = &asked.look.user;
    match runner.take_lead_position(user, setup_id, key, held).await {
        Ok(_) => Ok(Done::default()),
        Err(error @ TakeLeadError::Changed { .. }) => Err(asked.changed(error).await),
        Err(error) => Err(asked.hidden(error)),
    }
}
