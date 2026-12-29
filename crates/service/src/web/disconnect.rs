//! The user takes the login back. First all copying ends, and only then the login is
//! forgotten: without it nobody could cancel an order that is still open.

use std::time::Duration;

use axum::extract::State;
use axum::http::header;
use axum::response::IntoResponse;
use axum::Extension;
use serde::Serialize;

use super::body::{leave_open, Body};
use super::errors::ApiError;
use super::guard::User;
use super::look::{refused, units_of, Look};
use super::{apart, ok, Answer, Shared};
use crate::control::wire::{Reason, Refusal};
use crate::run::{left_places, LeftPlaces};
use crate::store::StoreError;

/// So long the orders that are being cancelled can take. Whoever wants to leave is
/// not kept longer.
const LONGEST_WAIT: Duration = Duration::from_secs(10);
const LOOK_EVERY: Duration = Duration::from_millis(500);

#[derive(Serialize)]
struct Done {}

pub async fn disconnect(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    body: Body,
) -> Answer {
    let leave_open = leave_open(body)?;
    apart(async move {
        if !leave_open {
            nothing_is_open(&shared, &user).await?;
        }
        end_all(&shared, &user).await?;
        orders_are_over(&shared, &user).await?;
        let cookie = shared.login.forget(&user).await?;
        tracing::info!("a user has taken the login back");
        Ok(([(header::SET_COOKIE, cookie)], ok(&Done {})?).into_response())
    })
    .await
}

async fn nothing_is_open(shared: &Shared, user: &str) -> Result<(), ApiError> {
    let store = &shared.desk.store;
    let found = store.found_setups(user).await?;
    let mut all = Vec::new();
    for setup in &found.rows {
        all.push(left_places(store, user, &setup.id).await?);
    }
    // Nobody knows what one holds that cannot be read.
    all.extend(found.unreadable.iter().map(|_| LeftPlaces::unknown()));
    if all.iter().all(LeftPlaces::is_empty) {
        return Ok(());
    }
    let look = Look::at(shared, user).await?;
    let error = ApiError::from(Refusal::new(Reason::HoldsCopied, ""));
    Err(error.with_units(units_of(shared, &look, &all).await))
}

/// Also what is being turned on. One that cannot be read is ended by the task of the
/// user, as soon as that hears that the login is gone.
async fn end_all(shared: &Shared, user: &str) -> Result<(), ApiError> {
    for setup in shared.desk.store.found_setups(user).await?.rows {
        match shared.desk.end(user, &setup.id, true).await {
            // It was deleted meanwhile.
            Err(refusal) if refusal.reason == Reason::NotFound => {}
            Err(refusal) => return Err(refused(shared, user, &setup.id, refusal).await),
            Ok(_) => shared.starts.forget(user, &setup.id),
        }
    }
    Ok(())
}

async fn orders_are_over(shared: &Shared, user: &str) -> Result<(), StoreError> {
    let (store, clock) = (&shared.desk.store, &shared.desk.clock);
    let began = clock.steady();
    while !store.open_copies(user).await?.is_empty() {
        if clock.steady().saturating_sub(began) >= LONGEST_WAIT {
            tracing::warn!("an order was still open when the login was forgotten");
            return Ok(());
        }
        clock.pause(LOOK_EVERY).await;
    }
    Ok(())
}
