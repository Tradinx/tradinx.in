//! A small server that answers as the test says. Not every test file uses all
//! of it.
#![allow(dead_code)]

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

#[derive(Clone)]
pub enum Then {
    /// Send these bytes and close. `ISSUER` is replaced by the address of the
    /// server, which nobody knows before it runs.
    Send(String),
    /// Read the request and keep quiet.
    Silence,
}

pub struct Server {
    pub url: Url,
    connections: Arc<AtomicUsize>,
}

impl Server {
    pub async fn start(then: Then) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        let then = match then {
            Then::Send(text) => Then::Send(with_address(&text, &url)),
            Then::Silence => Then::Silence,
        };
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

    pub fn connections(&self) -> usize {
        self.connections.load(Ordering::SeqCst)
    }
}

fn with_address(answer: &str, url: &Url) -> String {
    let Some((head, body)) = answer.split_once("\r\n\r\n") else {
        return answer.into();
    };
    let old_length = format!("content-length: {}", body.len());
    let body = body.replace("ISSUER", url.as_str());
    let length = format!("content-length: {}", body.len());
    format!("{}\r\n\r\n{body}", head.replace(&old_length, &length))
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

pub fn answer(status: &str, body: &str) -> Then {
    Then::Send(format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    ))
}

pub fn error_body(code: &str, message: &str) -> String {
    format!(
        r#"{{"status":"error","data":null,"error":{{"code":"{code}","message":"{message}","field":null}}}}"#
    )
}
