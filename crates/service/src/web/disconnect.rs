//! The user takes the login back. First all copying ends, and only then the login is
//! forgotten: without it nobody could cancel an order that is still open.

use std::time::Duration;

use axum::extract::State;
use axum::http::header;
use axum::response::IntoResponse;
use axum::Extension;

use super::body::{leave_open, Body};
use super::errors::ApiError;
use super::guard::User;
use super::look::{refused, units_of, Look};
use super::starts::TurnedOff;
use super::{apart, ok, Answer, Shared};
use crate::control::wire::{Reason, Refusal};
use crate::run::{left_places, LeftOpen, LeftPlaces};
use crate::store::StoreError;

/// So long the orders that are being cancelled can take. Whoever wants to leave is
/// not kept longer.
const LONGEST_WAIT: Duration = Duration::from_secs(10);
const LOOK_EVERY: Duration = Duration::from_millis(500);

pub async fn disconnect(
    State(shared): State<Shared>,
    Extension(User(user)): Extension<User>,
    body: Body,
) -> Answer {
    let leave_open = leave_open(body)?;
    apart(async move {
        if !leave_open {
            // Before anything ends.
            nothing_is_open(&shared, &user).await?;
        }
        end_all(&shared, &user, leave_open).await?;
        orders_are_over(&shared, &user).await?;
        // Everything is off, whether this can be read or not.
        let left = left_in_all(&shared, &user).await;
        let left = left.unwrap_or_else(|_| LeftPlaces::unknown());
        let look = Look::at(&shared, &user).await?;
        let left = TurnedOff::new(&shared, &look, &LeftOpen::default(), left).await;
        let cookie = shared.login.forget(&user).await?;
        tracing::info!("a user has taken the login back");
        Ok(([(header::SET_COOKIE, cookie)], ok(&left)?).into_response())
    })
    .await
}

/// What is still open in all setups of the user.
async fn left_in_all(shared: &Shared, user: &str) -> Result<LeftPlaces, StoreError> {
    let store = &shared.desk.store;
    let found = store.found_setups(user).await?;
    // Nobody knows what one holds that cannot be read.
    let mut all = LeftPlaces {
        is_unknown: !found.unreadable.is_empty(),
        ..LeftPlaces::default()
    };
    for setup in &found.rows {
        let own = left_places(store, user, &setup.id).await?;
        all.open.extend(own.open);
        all.leaving.extend(own.leaving);
        all.waiting.extend(own.waiting);
        all.is_unknown |= own.is_unknown;
    }
    Ok(all)
}

async fn nothing_is_open(shared: &Shared, user: &str) -> Result<(), ApiError> {
    let left = left_in_all(shared, user).await?;
    if left.is_empty() {
        return Ok(());
    }
    let look = Look::at(shared, user).await?;
    let error = ApiError::from(Refusal::new(Reason::HoldsCopied, ""));
    Err(error.with_units(units_of(shared, &look, &[left]).await))
}

/// Also what is being turned on. One that cannot be read is ended by the task of the
/// user, as soon as that hears that the login is gone.
///
/// The lead can trade until its setup is off, so each one is asked again. When one
/// refuses, those before it stay off.
async fn end_all(shared: &Shared, user: &str, leave: bool) -> Result<(), ApiError> {
    for setup in shared.desk.store.found_setups(user).await?.rows {
        match shared.desk.end(user, &setup.id, leave).await {
            Ok(_) => shared.starts.forget(user, &setup.id),
            // It was deleted meanwhile.
            Err(refusal) if refusal.reason == Reason::NotFound => {}
            Err(refusal) => {
                if refusal.reason == Reason::HoldsCopied {
                    // So that the units of all setups are named.
                    nothing_is_open(shared, user).await?;
                }
                return Err(refused(shared, user, &setup.id, refusal).await);
            }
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
