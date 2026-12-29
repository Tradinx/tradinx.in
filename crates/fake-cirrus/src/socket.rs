//! `GET /v1/stream`: one task per connection.

use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::State;
use axum::response::Response;
use serde_json::{json, Value};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::time::timeout;

use crate::script::{take, Behaviour, Kind};
use crate::stream::{Out, Sent, CLOSE_NO_ACCESS, CLOSE_NO_LOGIN};
use crate::{lock, Shared};

/// How long a new stream may take to log in.
const LOGIN_WITHIN: Duration = Duration::from_secs(5);

pub async fn open(State(world): State<Shared>, upgrade: WebSocketUpgrade) -> Response {
    upgrade.on_upgrade(move |socket| serve(socket, world))
}

async fn close(mut socket: WebSocket, code: u16) {
    let frame = CloseFrame {
        code,
        reason: "".into(),
    };
    // The other side may be gone already.
    let _ = socket.send(Message::Close(Some(frame))).await;
    while let Some(Ok(_)) = socket.recv().await {}
}

/// The next text of the client, written down. None when it is gone.
async fn next_text(socket: &mut WebSocket, world: &Shared, stream: usize) -> Option<Value> {
    loop {
        match socket.recv().await?.ok()? {
            Message::Text(text) => {
                let sent = Sent {
                    stream,
                    text: text.to_string(),
                };
                lock(world).streams.sent.push(sent);
                return Some(serde_json::from_str(&text).unwrap_or_default());
            }
            Message::Pong(_) => lock(world).streams.pongs += 1,
            _ => {}
        }
    }
}

async fn serve(mut socket: WebSocket, world: Shared) {
    let stream = {
        let mut world = lock(&world);
        world.streams.opened_at.push(Instant::now());
        world.streams.opened_at.len() - 1
    };
    let first = timeout(LOGIN_WITHIN, next_text(&mut socket, &world, stream)).await;
    let first = match first {
        Ok(Some(first)) => first,
        Ok(None) => return,
        Err(_) => return close(socket, CLOSE_NO_LOGIN).await,
    };
    match log_in(&world, &first) {
        Ok(login) => talk(socket, &world, stream, login).await,
        Err(code) => close(socket, code).await,
    }
}

struct Login {
    user: String,
    queue: UnboundedSender<Out>,
    waiting: UnboundedReceiver<Out>,
}

/// Opens the stream after a good first message. The code to close with after
/// any other.
fn log_in(world: &Shared, first: &Value) -> Result<Login, u16> {
    let mut world = lock(world);
    let token = first["token"].as_str().filter(|_| first["type"] == "auth");
    let token = token.unwrap_or_default();
    let user = world.user_of(token).cloned();
    if let Some(Behaviour::CloseStream { code, .. }) = take(&mut world.script, Kind::Stream) {
        return Err(code);
    }
    let is_stopped = world.is_stopped();
    let Some(user) = user.filter(|_| !is_stopped) else {
        world.refused_calls += usize::from(!is_stopped);
        return Err(CLOSE_NO_ACCESS);
    };
    let (queue, waiting) = unbounded_channel();
    for out in world.snapshots(&user, true) {
        queue.send(out).ok();
    }
    world.streams.add(&user, token, queue.clone());
    Ok(Login {
        user,
        queue,
        waiting,
    })
}

async fn talk(mut socket: WebSocket, world: &Shared, stream: usize, login: Login) {
    let (user, queue, mut waiting) = (login.user, login.queue, login.waiting);
    let mut seq = 0;
    loop {
        let out = tokio::select! {
            out = waiting.recv() => out,
            heard = next_text(&mut socket, world, stream) => match heard {
                Some(asked) => {
                    answer(world, &user, &asked, &queue);
                    continue;
                }
                None => return,
            },
        };
        let message = match out {
            Some(Out::Message(text)) => {
                seq += 1;
                Message::Text(format!("{{\"seq\":{seq},{}", &text[1..]).into())
            }
            Some(Out::Raw(text)) => Message::Text(text.into()),
            Some(Out::Skip) => {
                seq += 1;
                continue;
            }
            Some(Out::Ping) => Message::Ping(Bytes::new()),
            Some(Out::Close(code)) => return close(socket, code).await,
            Some(Out::Drop) | None => return,
        };
        if socket.send(message).await.is_err() {
            return;
        }
    }
}

/// Puts the answer in the queue, before anything that changes after this.
fn answer(world: &Shared, user: &str, asked: &Value, queue: &UnboundedSender<Out>) {
    let mut world = lock(world);
    let all = match asked["type"].as_str() {
        Some("resync") => world.snapshots(user, false),
        Some("subscribe") => {
            let topics = asked["topics"].as_array();
            if topics.is_some_and(|topics| topics.contains(&json!("live_pnl"))) {
                world.streams.subscribe(queue);
            }
            let subscribed = json!({"type": "subscribed", "topics": asked["topics"]});
            vec![Out::Message(subscribed.to_string())]
        }
        _ => vec![],
    };
    for out in all {
        queue.send(out).ok();
    }
}
