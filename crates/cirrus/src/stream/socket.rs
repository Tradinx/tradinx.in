//! Opens the WebSocket. The first request goes through the HTTP client of the
//! other calls, so the address is checked in the same way.

use reqwest::header::{CONNECTION, UPGRADE};
use reqwest::{StatusCode, Upgraded, Version};
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
use tokio_tungstenite::tungstenite::protocol::{Role, WebSocketConfig};
use tokio_tungstenite::WebSocketStream;
use url::Url;

use super::FeedTimings;
use crate::transport::{client_builder, Timeouts, MAX_ANSWER_BYTES};

pub type Socket = WebSocketStream<Upgraded>;

const VERSION: &str = "13";

/// A client for connections that stay open. Only HTTP/1.1 can be upgraded.
pub fn stream_client(timings: &FeedTimings) -> reqwest::Result<reqwest::Client> {
    let timeouts = Timeouts {
        connect: timings.connect,
        total: timings.connect,
    };
    client_builder(timeouts).http1_only().build()
}

/// None when there is no stream now. The token is not part of the request.
pub async fn connect(http: &reqwest::Client, url: &Url) -> Option<Socket> {
    let key = generate_key();
    let request = http
        .get(url.clone())
        .version(Version::HTTP_11)
        .header(CONNECTION, "Upgrade")
        .header(UPGRADE, "websocket")
        .header("sec-websocket-version", VERSION)
        .header("sec-websocket-key", &key);
    let response = request.send().await.ok()?;
    let accepted = response.headers().get("sec-websocket-accept");
    let is_ours = accepted.is_some_and(|value| *value == *derive_accept_key(key.as_bytes()));
    if response.status() != StatusCode::SWITCHING_PROTOCOLS || !is_ours {
        let status = response.status().as_u16();
        tracing::warn!(status, "the stream was not opened");
        return None;
    }
    let line = response.upgrade().await.ok()?;
    let limits = WebSocketConfig::default()
        .max_message_size(Some(MAX_ANSWER_BYTES))
        .max_frame_size(Some(MAX_ANSWER_BYTES));
    Some(WebSocketStream::from_raw_socket(line, Role::Client, Some(limits)).await)
}
