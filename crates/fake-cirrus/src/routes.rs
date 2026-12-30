//! Recording, sign-in, idempotency and the scripted behaviour of each route.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::time::Duration;

use axum::body::{to_bytes, Body, Bytes};
use axum::extract::{Path, RawQuery, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{from_fn_with_state, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Router};
use serde_json::value::RawValue;
use url::Url;

use crate::gate::Gate;
use crate::model::Recorded;
use crate::reply::{failure, limited, oauth_failure, Reply};
use crate::script::{take, Behaviour, Kind};
use crate::server::Cut;
use crate::world::{Key, World};
use crate::{calendar, exit, lock, oauth, orders, place, socket, Shared};

/// Larger bodies are not read.
const MAX_BODY_BYTES: usize = 1024 * 1024;
const TOKEN_PATH: &str = "/v1/oauth/token";

pub fn router(world: Shared, base: Url) -> Router {
    let of_page = base.clone();
    let metadata = move || async move { oauth::metadata(&base) };
    let approval = move |State(world): State<Shared>, RawQuery(query): RawQuery| async move {
        let mut login = of_page;
        login.set_query(query.as_deref());
        let page = lock(&world).approval_page(&login);
        page.map(Html).ok_or(StatusCode::NOT_FOUND)
    };
    Router::new()
        .route("/.well-known/oauth-authorization-server", get(metadata))
        .route("/oauth/authorize", get(approval))
        .route(TOKEN_PATH, post(tokens))
        .route("/v1/user/profile", get(profile))
        .route("/v1/accounts", get(accounts))
        .route("/v1/instruments/{id}", get(instrument))
        .route("/v1/portfolio/refresh", post(refresh))
        .route("/v1/portfolio/{kind}", get(portfolio))
        .route("/v1/stream", get(socket::open))
        .route("/v2/market/calendar", get(market_calendar))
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
    let is_stopped = {
        let world = lock(&world);
        world.is_stopped()
    };
    lock(&world).requests.push(Recorded {
        method: parts.method.to_string(),
        path: parts.uri.path().into(),
        query: parts.uri.query().map(String::from),
        authorization: text(&parts.headers, header::AUTHORIZATION.as_str()),
        idempotency_key: text(&parts.headers, "idempotency-key"),
        body: String::from_utf8_lossy(&body).into_owned(),
    });
    match (is_stopped, parts.uri.path()) {
        (true, TOKEN_PATH) => return oauth_failure("slow_down", "too many").into_response(),
        (true, _) if parts.headers.contains_key(header::AUTHORIZATION) => {
            return failure("rate_limited", "too many failed attempts", None).into_response();
        }
        _ => {}
    }
    let response = next.run(Request::from_parts(parts, Body::from(body))).await;
    if response.status() == StatusCode::UNAUTHORIZED {
        lock(&world).refused_calls += 1;
    }
    response
}

/// The user of a known token.
fn user(world: &World, headers: &HeaderMap) -> Result<String, Reply> {
    text(headers, header::AUTHORIZATION.as_str())
        .and_then(|value| value.strip_prefix("Bearer ").map(String::from))
        .and_then(|token| world.user_of(&token).cloned())
        .ok_or_else(|| failure("unauthorized", "no valid credential", None))
}

fn read(
    world: &Shared,
    headers: &HeaderMap,
    answer: impl FnOnce(&mut World, &str) -> Result<Reply, Reply>,
) -> Reply {
    let mut world = lock(world);
    user(&world, headers)
        .and_then(|user| answer(&mut world, &user))
        .unwrap_or_else(|refusal| refusal)
}

/// A read with the behaviour scripted for it.
async fn scripted_read(
    world: &Shared,
    headers: &HeaderMap,
    answer: impl FnOnce(&mut World, &str) -> Result<Reply, Reply>,
) -> Reply {
    let mut gate = None;
    let reply = read(world, headers, |world, user| {
        match take(&mut world.script, Kind::Read) {
            Some(Behaviour::RefuseReads { code, .. }) => {
                return Err(failure(code, "refused by the script", None));
            }
            Some(Behaviour::HoldRead(found)) => gate = Some(found),
            _ => {}
        }
        answer(world, user)
    });
    if let Some(gate) = gate {
        gate.hold().await;
    }
    reply
}

async fn profile(State(world): State<Shared>, headers: HeaderMap) -> Reply {
    read(&world, &headers, |_, user| Ok(oauth::profile(user)))
}

async fn accounts(State(world): State<Shared>, headers: HeaderMap) -> Reply {
    scripted_read(&world, &headers, |w, user| Ok(orders::accounts(w, user))).await
}

async fn instrument(
    State(world): State<Shared>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Reply {
    scripted_read(&world, &headers, |w, _| orders::instrument(w, &id)).await
}

fn query_pairs(query: Option<String>) -> HashMap<String, String> {
    url::form_urlencoded::parse(query.unwrap_or_default().as_bytes())
        .into_owned()
        .collect()
}

/// Not a scripted read: nobody waits for it, so it would take the behaviour
/// that a test means for another one.
async fn market_calendar(
    State(world): State<Shared>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Reply {
    let query = query_pairs(query);
    read(&world, &headers, |w, _| calendar::calendar(w, &query))
}

async fn order(
    State(world): State<Shared>,
    Path(id): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Reply {
    let query = query_pairs(query);
    read(&world, &headers, |w, user| {
        orders::order(w, user, &id, &query)
    })
}

async fn portfolio(
    State(world): State<Shared>,
    Path(kind): Path<String>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Reply {
    let query = query_pairs(query);
    scripted_read(&world, &headers, |w, user| {
        let refused = (kind == "orders").then(|| take(&mut w.script, Kind::OrderBook));
        if let Some(Behaviour::RefuseOrderBooks { code, .. }) = refused.flatten() {
            return Err(failure(code, "refused by the script", None));
        }
        orders::books(w, user, &kind, &query)
    })
    .await
}

async fn refresh(
    State(world): State<Shared>,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Reply {
    let query = query_pairs(query);
    let mut behaviour = None;
    let reply = read(&world, &headers, |w, user| {
        behaviour = take(&mut w.script, Kind::Refresh);
        if let Some(Behaviour::RefuseRefresh { code, .. }) = behaviour {
            return Err(failure(code, "refused by the script", None));
        }
        let is_lost = matches!(behaviour, Some(Behaviour::LoseRefresh { .. }));
        orders::refresh(w, user, &query, is_lost)
    });
    if let Some(Behaviour::HoldRefresh(gate)) = behaviour {
        gate.hold().await;
    }
    reply
}

/// What stands between a finished request and its answer.
enum Wait {
    For(Duration),
    Until(Gate),
}

/// How a request that changes something ends.
struct Outcome {
    reply: Reply,
    wait: Option<Wait>,
    drop_answer: bool,
    /// The key of the request stays in progress.
    is_dying: bool,
}

impl Outcome {
    fn now(reply: Reply) -> Self {
        Outcome {
            reply,
            wait: None,
            drop_answer: false,
            is_dying: false,
        }
    }

    async fn wait(&mut self) {
        match self.wait.take() {
            Some(Wait::For(delay)) => tokio::time::sleep(delay).await,
            Some(Wait::Until(gate)) => gate.hold().await,
            None => {}
        }
    }
}

/// Runs `action` with the behaviour scripted for this request.
fn act(
    world: &mut World,
    kind: Kind,
    action: impl FnOnce(&mut World, Option<&Behaviour>) -> Result<Reply, Reply>,
) -> Outcome {
    let behaviour = take(&mut world.script, kind);
    if let Some(Behaviour::RefuseTimes { code, .. }) = behaviour {
        let message = format!("refused by the script: {code}");
        return Outcome::now(failure(code, &message, None));
    }
    if let Some(Behaviour::AskToWait { wait, .. }) = behaviour {
        return Outcome::now(limited(wait));
    }
    let known = world.orders.len();
    let reply = action(world, behaviour.as_ref()).unwrap_or_else(|refusal| refusal);
    let is_dying = matches!(
        behaviour,
        Some(Behaviour::PlaceUnseen | Behaviour::RestUnseen)
    );
    let new = world.orders.iter_mut().skip(known);
    new.for_each(|order| order.is_unseen = is_dying);
    // The feed can be faster than the answer.
    world.publish();
    Outcome {
        reply,
        drop_answer: matches!(
            behaviour,
            Some(
                Behaviour::DropAnswerAfterPlacing
                    | Behaviour::PlaceUnseen
                    | Behaviour::RestUnseen
                    | Behaviour::LoseTokens
            )
        ),
        is_dying,
        wait: match behaviour {
            Some(Behaviour::SlowAnswer(delay)) => Some(Wait::For(delay)),
            Some(Behaviour::HoldAnswer(gate) | Behaviour::HoldTokens(gate)) => {
                Some(Wait::Until(gate))
            }
            _ => None,
        },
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
            used_at: world.now,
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

/// The body with the keys of each object in one order, so that their order
/// does not make another body. Numbers stay as they were written.
fn canonical(text: &str) -> String {
    if let Ok(fields) = serde_json::from_str::<BTreeMap<String, Box<RawValue>>>(text) {
        let fields: Vec<_> = fields
            .iter()
            .map(|(name, value)| format!("{name:?}:{}", canonical(value.get())))
            .collect();
        format!("{{{}}}", fields.join(","))
    } else if let Ok(items) = serde_json::from_str::<Vec<Box<RawValue>>>(text) {
        let items: Vec<_> = items.iter().map(|item| canonical(item.get())).collect();
        format!("[{}]", items.join(","))
    } else {
        text.into()
    }
}

/// Keeps the answer of a request that did something. A request refused as a
/// whole frees its key.
fn settle_key(world: &mut World, key: &(String, String), reply: &Reply) {
    if !reply.is_success() {
        world.keys.remove(key);
    } else if let Some(known) = world.keys.get_mut(key) {
        known.answer = Some(reply.clone());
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
    let arrival = take(&mut lock(&world).script, Kind::Arrival);
    if let Some(Behaviour::HoldRequest(gate)) = arrival {
        gate.hold().await;
    }
    let fingerprint = format!("{route}\n{}", canonical(&String::from_utf8_lossy(&body)));
    let (key, mut outcome) = {
        let mut guard = lock(&world);
        let started = user(&guard, &headers).and_then(|user| Ok((user, required_key(&headers)?)));
        let key = match started {
            Ok(key) => key,
            Err(refusal) => return Outcome::now(refusal),
        };
        if let Some(reply) = claim(&mut guard, &key, &fingerprint) {
            return Outcome::now(reply);
        }
        let outcome = act(&mut guard, Kind::Order, |w, behaviour| {
            action(w, &key.0, &body, behaviour)
        });
        (key, outcome)
    };
    outcome.wait().await;
    if !outcome.is_dying {
        settle_key(&mut lock(&world), &key, &outcome.reply);
    }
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
                Ok(user) => act(&mut guard, Kind::Cancel, |w, behaviour| {
                    orders::cancel(w, &user, &id, &query, behaviour)
                }),
                Err(refusal) => Outcome::now(refusal),
            }
        };
        outcome.wait().await;
        outcome
    };
    finish(cut, work).await
}

async fn tokens(
    State(world): State<Shared>,
    Extension(cut): Extension<Cut>,
    body: Bytes,
) -> Response {
    let work = async move {
        let mut outcome = act(&mut lock(&world), Kind::Tokens, |w, behaviour| {
            oauth::token(w, &body, behaviour)
        });
        outcome.wait().await;
        outcome
    };
    finish(cut, work).await
}
