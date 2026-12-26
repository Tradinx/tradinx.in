//! Each way of getting no usable answer, from a small server that misbehaves.

mod common;
#[path = "common/server.rs"]
mod server;

use std::time::Duration;

use common::*;
use rust_decimal_macros::dec;
use server::{answer, error_body, Server, Then};
use tradinx_cirrus::CirrusError;
use url::Url;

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
    // Bound and never listening: it refuses, and no other test can get the port.
    let socket = tokio::net::TcpSocket::new_v4().unwrap();
    socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let url = Url::parse(&format!("http://{}/", socket.local_addr().unwrap())).unwrap();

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

/// Also run on its own by the next test, with a proxy set.
#[tokio::test]
async fn an_account_list_is_read_from_this_machine() {
    let fake = fake().await;

    let accounts = client(fake.url()).accounts(&token()).await;

    assert_eq!(accounts.unwrap().len(), 2);
}

/// The proxy is read from the environment, so it is set for a child process
/// and not for this one, where other tests run.
#[test]
fn a_token_for_this_machine_never_goes_through_a_proxy() {
    let dead = "http://127.0.0.1:9";
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "an_account_list_is_read_from_this_machine"])
        .env("HTTP_PROXY", dead)
        .env("HTTPS_PROXY", dead)
        .env("ALL_PROXY", dead)
        .env_remove("NO_PROXY")
        .env_remove("no_proxy")
        .output()
        .unwrap();

    let text = String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "{text}");
    assert!(text.contains("1 passed"), "{text}");
}
