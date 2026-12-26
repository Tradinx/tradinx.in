//! Recording, sign-in, idempotency and the scripted behaviour of each route.

use std::collections::HashMap;
use std::future::Future;
use std::time::Duration;

use axum::body::{to_bytes, Body, Bytes};
use axum::extract::{Path, RawQuery, Request, State};
use axum::http::{header, HeaderMap};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};

use crate::model::Recorded;
use crate::reply::{failure, Reply};
use crate::script::{take, Behaviour};
use crate::server::Cut;
use crate::world::{Key, World};
use crate::{exit, lock, orders, place, Shared};

/// Larger bodies are not read.
const MAX_BODY_BYTES: usize = 1024 * 1024;

pub fn router(world: Shared) -> Router {
    Router::new()
        .route("/v1/accounts", get(accounts))
        .route("/v1/instruments/{id}", get(instrument))
        .route("/v1/orders", post(place_orders))
        .route("/v1/orders/{id}", get(order).delete(cancel))
        .route("/v1/positions/exit", post(exit_position))
        .layer(from_fn_with_state(world.clone(), record))
        .with_state(world)
}

fn text(headers: &HeaderMap, name: &str) -> Option<String> {
    headers.get(name)?.to_str().ok().map(String::from)
}

async fn record(State(world): State<Shared>, request: Request, next: Next) -> Response {
    let (parts, body) = request.into_parts();
    let Ok(body) = to_bytes(body, MAX_BODY_BYTES).await else {
        return failure("malformed_json", "the body cannot be read", None).into_response();
    };
    lock(&world).requests.push(Recorded {
        method: parts.method.to_string(),
        path: parts.uri.path().into(),
        query: parts.uri.query().map(String::from),
        authorization: text(&parts.headers, header::AUTHORIZATION.as_str()),
        idempotency_key: text(&parts.headers, "idempotency-key"),
        body: String::from_utf8_lossy(&body).into_owned(),
    });
    next.run(Request::from_parts(parts, Body::from(body))).await
}

/// The token of a known user.
fn user(world: &World, headers: &HeaderMap) -> Result<String, Reply> {
    text(headers, header::AUTHORIZATION.as_str())
        .and_then(|value| value.strip_prefix("Bearer ").map(String::from))
        .filter(|token| world.knows(token))
        .ok_or_else(|| failure("unauthorized", "no valid credential", None))
}

fn read(
    world: &Shared,
    headers: &HeaderMap,
    answer: impl FnOnce(&World, &str) -> Result<Reply, Reply>,
) -> Reply {
    let world = lock(world);
    user(&world, headers)
        .and_then(|token| answer(&world, &token))
        .unwrap_or_else(|refusal| refusal)
}

async fn accounts(State(world): State<Shared>, headers: HeaderMap) -> Reply {
    read(&world, &headers, |w, token| Ok(orders::accounts(w, token)))
}

async fn instrument(
    State(world): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Reply {
    read(&world, &headers, |w, _| orders::instrument(w, &id))
}

fn query_pairs(query: Option<String>) -> HashMap<String, String> {
    url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .into_owned()
        .collect()
}

async fn order(
    State(world): State<Shared>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Reply {
    let query = query_pairs(query);
    read(&world, &headers, |w, token| {
        orders::order(w, token, &id, &query)
    })
}

/// How a request that changes something ends.
struct Outcome {
    reply: Reply,
    delay: Option<Duration>,
    drop_answer: bool,
}

impl Outcome {
    fn now(reply: Reply) -> Self {
        Outcome {
            reply,
            delay: None,
            drop_answer: false,
        }
    }
}

/// Runs `action` with the behaviour scripted for this request.
fn act(
    world: &mut World,
    is_cancel: bool,
    action: impl FnOnce(&mut World, Option<&Behaviour>) -> Result<Reply, Reply>,
) -> Outcome {
    let behaviour = take(&mut world.script, is_cancel);
    if let Some(Behaviour::RefuseTimes { code, .. }) = behaviour {
        let message = format!("refused by the script: {code}");
        return Outcome::now(failure(code, &message, None));
    }
    let reply = action(world, behaviour.as_ref()).unwrap_or_else(|refusal| refusal);
    Outcome {
        reply,
        delay: match behaviour {
            Some(Behaviour::SlowAnswer(delay)) => Some(delay),
            _ => None,
        },
        drop_answer: matches!(behaviour, Some(Behaviour::DropAnswerAfterPlacing)),
    }
}

/// Runs a request in its own task, so it goes on when the caller gives up, and
/// then answers, or breaks the connection.
async fn finish(cut: Cut, work: impl Future<Output = Outcome> + Send + 'static) -> Response {
    match tokio::spawn(work).await {
        Ok(outcome) if outcome.drop_answer => {
            cut.0.notify_one();
            std::future::pending().await
        }
        Ok(outcome) => outcome.reply.into_response(),
        Err(_) => {
            cut.0.notify_one();
            std::future::pending().await
        }
    }
}

type Action = fn(&mut World, &str, &[u8], Option<&Behaviour>) -> Result<Reply, Reply>;

/// Looks the key up. A new one is marked as running and returns None.
fn claim(world: &mut World, key: &(String, String), fingerprint: &str) -> Option<Reply> {
    let Some(known) = world.keys.get(key) else {
        let running = Key {
            fingerprint: fingerprint.into(),
            answer: None,
        };
        world.keys.insert(key.clone(), running);
        return None;
    };
    Some(match &known.answer {
        _ if known.fingerprint != fingerprint => failure(
            "idempotency_key_reused",
            "this key was used with another request",
            None,
        ),
        Some(answer) => answer.clone(),
        None => failure("request_in_progress", "still being processed", None),
    })
}

fn required_key(headers: &HeaderMap) -> Result<String, Reply> {
    let Some(value) = headers.get("idempotency-key") else {
        return Err(failure("idempotency_key_required", "no key", None));
    };
    match value.to_str() {
        Ok(key) if (1..=128).contains(&key.len()) => Ok(key.into()),
        _ => Err(failure("invalid_idempotency_key", "not a key", None)),
    }
}

/// A place or an exit: once per key.
async fn once(
    world: Shared,
    headers: HeaderMap,
    route: &'static str,
    body: Bytes,
    action: Action,
) -> Outcome {
    let fingerprint = format!("{route}\n{}", String::from_utf8_lossy(&body));
    let (key, mut outcome) = {
        let mut guard = lock(&world);
        let started = user(&guard, &headers).and_then(|token| Ok((token, required_key(&headers)?)));
        let key = match started {
            Ok(key) => key,
            Err(refusal) => return Outcome::now(refusal),
        };
        if let Some(reply) = claim(&mut guard, &key, &fingerprint) {
            return Outcome::now(reply);
        }
        let outcome = act(&mut guard, false, |w, behaviour| {
            action(w, &key.0, &body, behaviour)
        });
        (key, outcome)
    };
    if let Some(delay) = outcome.delay.take() {
        tokio::time::sleep(delay).await;
    }
    // Only an answer that did something is kept; a refused key is free again.
    let mut guard = lock(&world);
    if outcome.reply.is_success() {
        if let Some(known) = guard.keys.get_mut(&key) {
            known.answer = Some(outcome.reply.clone());
        }
    } else {
        guard.keys.remove(&key);
    }
    drop(guard);
    outcome
}

async fn place_orders(
    State(world): State<Shared>,
    Extension(cut): Extension<Cut>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    finish(cut, once(world, headers, "place", body, place::place)).await
}

async fn exit_position(
    State(world): State<Shared>,
    Extension(cut): Extension<Cut>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    finish(cut, once(world, headers, "exit", body, exit::exit)).await
}

async fn cancel(
    State(world): State<Shared>,
    Extension(cut): Extension<Cut>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let query = query_pairs(query);
    let work = async move {
        let mut outcome = {
            let mut guard = lock(&world);
            match user(&guard, &headers) {
                Ok(token) => act(&mut guard, true, |w, _| {
                    orders::cancel(w, &token, &id, &query)
                }),
                Err(refusal) => Outcome::now(refusal),
            }
        };
        if let Some(delay) = outcome.delay.take() {
            tokio::time::sleep(delay).await;
        }
        outcome
    };
    finish(cut, work).await
}
