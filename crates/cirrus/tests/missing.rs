//! Each way of getting no usable answer, from a small server that misbehaves.

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use common::*;
use rust_decimal_macros::dec;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tradinx_cirrus::{CirrusError, SliceStatus};
use tradinx_core::{AccountId, InstrumentId, Secret};
use url::Url;

#[derive(Clone)]
enum Then {
    /// Send these bytes and close.
    Send(String),
    /// Read the request and keep quiet.
    Silence,
}

struct Server {
    url: Url,
    connections: Arc<AtomicUsize>,
}

impl Server {
    async fn start(then: Then) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let connections = Arc::new(AtomicUsize::new(0));
        let counted = connections.clone();
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                counted.fetch_add(1, Ordering::SeqCst);
                let then = then.clone();
                tokio::spawn(async move {
                    read_request(&mut stream).await;
                    match then {
                        Then::Send(text) => {
                            stream.write_all(text.as_bytes()).await.ok();
                            stream.shutdown().await.ok();
                        }
                        Then::Silence => {
                            let mut rest = Vec::new();
                            stream.read_to_end(&mut rest).await.ok();
                        }
                    }
                });
            }
        });
        Server { url, connections }
    }

    fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

/// Reads the headers and the whole body, so a close is a clean close.
async fn read_request(stream: &mut tokio::net::TcpStream) {
    let mut seen = Vec::new();
    let mut part = [0u8; 1024];
    loop {
        let read = stream.read(&mut part).await.unwrap_or(0);
        seen.extend_from_slice(&part[..read]);
        let text = String::from_utf8_lossy(&seen).to_ascii_lowercase();
        if let Some(end) = text.find("\r\n\r\n") {
            let length = text
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            if seen.len() >= end + 4 + length {
                return;
            }
        }
        // 0x16 opens a TLS handshake, which has no headers to wait for.
        if read == 0 || seen.first() == Some(&0x16) {
            return;
        }
    }
}

fn answer(status: &str, body: &str) -> Then {
    Then::Send(format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    ))
}

fn error_body(code: &str, message: &str) -> String {
    format!(
        r#"{{"status":"error","data":null,"error":{{"code":"{code}","message":"{message}","field":null}}}}"#
    )
}

async fn place_against(server: &Server) -> CirrusError {
    // Long enough for any answer, so that only silence runs into it.
    client_with_total(server.url.clone(), Duration::from_secs(2))
        .place(&token(), "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap_err()
}

async fn assert_no_answer(then: Then) {
    let server = Server::start(then).await;

    let error = place_against(&server).await;

    assert!(matches!(error, CirrusError::NoAnswer(_)), "{error:?}");
    assert!(!error.is_retryable());
    assert_eq!(server.connections(), 1, "the client must not send twice");
}

#[tokio::test]
async fn no_connection_means_nothing_was_sent() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
    drop(listener);

    let error = client(url)
        .place(&token(), "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap_err();

    assert!(matches!(error, CirrusError::NotSent(_)), "{error:?}");
    assert!(error.is_retryable());
}

#[tokio::test]
async fn a_failed_tls_handshake_means_nothing_was_sent() {
    let server = Server::start(Then::Send("not a TLS server\r\n\r\n".into())).await;
    let mut url = server.url.clone();
    url.set_scheme("https").unwrap();

    let error = client_with_total(url, Duration::from_secs(2))
        .place(&token(), "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap_err();

    assert!(matches!(error, CirrusError::NotSent(_)), "{error:?}");
}

#[tokio::test]
async fn a_connection_closed_before_the_answer_is_no_answer() {
    assert_no_answer(Then::Send(String::new())).await;
}

#[tokio::test]
async fn a_connection_closed_in_the_middle_of_the_answer_is_no_answer() {
    assert_no_answer(Then::Send(
        "HTTP/1.1 200 OK\r\ncontent-length: 500\r\n\r\n{\"status\":\"succ".into(),
    ))
    .await;
}

#[tokio::test]
async fn a_timeout_is_no_answer() {
    assert_no_answer(Then::Silence).await;
}

#[tokio::test]
async fn a_502_with_an_html_body_is_no_answer() {
    assert_no_answer(answer("502 Bad Gateway", "<html>bad gateway</html>")).await;
}

#[tokio::test]
async fn a_4xx_without_the_error_shape_is_no_answer() {
    assert_no_answer(answer("408 Request Timeout", "<html>timeout</html>")).await;
}

#[tokio::test]
async fn a_200_with_broken_json_is_no_answer() {
    assert_no_answer(answer("200 OK", r#"{"status":"success","data":{"res"#)).await;
}

#[tokio::test]
async fn a_200_without_data_is_no_answer() {
    assert_no_answer(answer("200 OK", r#"{"status":"success","data":null}"#)).await;
    assert_no_answer(answer("200 OK", &error_body("forbidden", "no"))).await;
}

#[tokio::test]
async fn a_server_error_that_leaves_the_outcome_open_is_no_answer() {
    for (status, code) in [
        ("504 Gateway Timeout", "broker_outcome_unknown"),
        ("500 Internal Server Error", "internal"),
    ] {
        assert_no_answer(answer(status, &error_body(code, "not sure"))).await;
    }
}

#[tokio::test]
async fn a_503_that_says_nothing_was_done_is_a_refusal() {
    let body = error_body("service_unavailable", "try later");
    let server = Server::start(answer("503 Service Unavailable", &body)).await;

    let error = place_against(&server).await;

    assert!(error.is_retryable());
    assert_eq!(refused(error), (503, "service_unavailable".into()));
}

#[tokio::test]
async fn an_answer_that_is_too_large_is_no_answer() {
    let body = format!(
        r#"{{"status":"success","data":{{"results":[]}},"pad":"{}"}}"#,
        "x".repeat(5 * 1024 * 1024)
    );
    let server = Server::start(answer("200 OK", &body)).await;

    let error = place_against(&server).await;

    assert!(matches!(error, CirrusError::NoAnswer(_)), "{error:?}");
    assert!(error.to_string().contains("too large"), "{error}");
}

#[tokio::test]
async fn a_redirect_is_not_followed() {
    let target = Server::start(answer("200 OK", "{}")).await;
    let redirect = Then::Send(format!(
        "HTTP/1.1 307 Temporary Redirect\r\nlocation: {}v1/orders\r\ncontent-length: 0\r\n\r\n",
        target.url
    ));

    assert_no_answer(redirect).await;

    assert_eq!(target.connections(), 0);
}

#[tokio::test]
async fn plain_http_is_only_used_for_this_machine() {
    let url = Url::parse("http://cirrus.example.invalid/").unwrap();

    let error = client(url).accounts(&token()).await.unwrap_err();

    assert!(matches!(error, CirrusError::Invalid(_)), "{error:?}");
}

#[tokio::test]
async fn the_token_is_not_in_any_error() {
    let secret = Secret::new("made-up-secret-123");
    let body = error_body("forbidden", "bad token made-up-secret-123 here");
    let server = Server::start(answer("403 Forbidden", &body)).await;

    let error = client(server.url.clone())
        .accounts(&secret)
        .await
        .unwrap_err();

    let shown = format!("{error:?} {error}");
    assert!(!shown.contains("made-up-secret-123"), "{shown}");
    assert!(shown.contains("bad token *** here"), "{shown}");
}

#[tokio::test]
async fn new_fields_and_values_do_not_break_reading() {
    let body = r#"{"status":"success","new":1,"error":null,"data":{"results":[{
        "order_index":0,"account":"F1","instrument_token":"CT:TEST:X","quantity":75,
        "status":"queued_somewhere","order_id":null,"message":null,"order_type":"ICEBERG",
        "price":0.1000000000000000000000000001,"reason":"brand_new","extra":{"a":1}}]}}"#;
    let server = Server::start(answer("200 OK", body)).await;

    let results = client(server.url.clone())
        .place(&token(), "key", &[entry("F1", 75, dec!(103.35))])
        .await
        .unwrap();

    assert_eq!(results[0].status, SliceStatus::Unknown);
    assert_eq!(results[0].reason.as_deref(), Some("brand_new"));
    assert_eq!(
        results[0].price.to_string(),
        "0.1000000000000000000000000001"
    );
}

async fn cancel_answered(data: &str) -> Result<(), CirrusError> {
    let body = format!(r#"{{"status":"success","data":{data},"error":null}}"#);
    let server = Server::start(answer("200 OK", &body)).await;
    client(server.url.clone())
        .cancel(
            &token(),
            &AccountId("F1".into()),
            &InstrumentId(INSTRUMENT.into()),
            "77",
        )
        .await
}

#[tokio::test]
async fn a_cancel_is_done_only_when_the_broker_took_it() {
    let amend = |status: &str| {
        format!(
            r#"{{"account":"F1","order_id":"77","status":"{status}","message":"why","reason":"rate_limited","retry_after_ms":200}}"#
        )
    };

    let accepted = cancel_answered(&amend("accepted")).await;
    let rejected = cancel_answered(&amend("rejected")).await.unwrap_err();
    let unknown = cancel_answered(&amend("unknown")).await.unwrap_err();
    let part = cancel_answered(
        r#"{"account":"F1","order_id":"77","status":"accepted","message":null,
            "split_orders":[{"order_id":"78","status":"unknown","message":"no answer"}]}"#,
    )
    .await
    .unwrap_err();

    assert!(accepted.is_ok());
    assert!(rejected.is_retryable());
    assert_eq!(refused(rejected), (200, "rate_limited".into()));
    assert!(matches!(unknown, CirrusError::NoAnswer(_)), "{unknown:?}");
    assert!(matches!(part, CirrusError::NoAnswer(_)), "{part:?}");
}
