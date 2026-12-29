use axum::routing::get;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::Notify;
use tokio::task::JoinHandle;
use tokio::time::{timeout, Instant};

use super::*;

const HEADER_TIME: Duration = Duration::from_millis(300);
/// Longer than anything here may take.
const LONG: Duration = Duration::from_secs(10);
const REQUEST: &[u8] = b"GET / HTTP/1.1\r\nhost: x\r\n\r\n";

struct Web {
    address: SocketAddr,
    stop: CancellationToken,
    served: JoinHandle<io::Result<()>>,
}

impl Web {
    fn new(connections: usize, router: Router) -> Web {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let address = listener.local_addr().unwrap();
        let limits = Limits {
            connections,
            header_time: HEADER_TIME,
        };
        let stop = CancellationToken::new();
        let served = tokio::spawn(answer_within(limits, listener, router, stop.clone()));
        Web {
            address,
            stop,
            served,
        }
    }

    /// Sends this at once.
    async fn visit(&self, text: &[u8]) -> TcpStream {
        let mut line = TcpStream::connect(self.address).await.unwrap();
        line.write_all(text).await.unwrap();
        line
    }
}

fn hello() -> Router {
    Router::new().route("/", get(|| async { "hello" }))
}

/// Everything until the other side closes.
async fn rest(line: &mut TcpStream) -> String {
    let mut text = Vec::new();
    let read = timeout(LONG, line.read_to_end(&mut text)).await;
    // A reset closes it as well.
    let _ = read.expect("the connection is closed in time");
    String::from_utf8_lossy(&text).into_owned()
}

#[tokio::test]
async fn whoever_sends_no_whole_request_loses_the_connection() {
    let web = Web::new(10, hello());
    for text in ["", "GET / HTTP/1.1\r\n", "GET / HTTP/1.1\r\nhost: x\r\n"] {
        let begun = Instant::now();
        let mut line = web.visit(text.as_bytes()).await;
        assert!(!rest(&mut line).await.contains("hello"), "{text:?}");
        assert!(begun.elapsed() >= HEADER_TIME, "{text:?}");
    }
}

/// One byte after the other would hold a connection for ever.
#[tokio::test]
async fn a_slow_request_gets_no_more_time() {
    let web = Web::new(10, hello());
    let line = web.visit(b"GET / HTTP/1.1\r\nx: ").await;
    let (mut read, mut write) = line.into_split();
    let trickle = tokio::spawn(async move {
        while write.write_all(b"x").await.is_ok() {
            sleep(HEADER_TIME / 10).await;
        }
    });
    let mut text = Vec::new();
    let read = timeout(LONG, read.read_to_end(&mut text)).await;
    let _ = read.expect("the connection is closed in time");
    trickle.abort();
}

#[tokio::test]
async fn a_connection_that_asks_nothing_more_is_closed() {
    let web = Web::new(10, hello());
    let mut line = web.visit(REQUEST).await;
    assert!(rest(&mut line).await.ends_with("hello"));
}

/// The others wait, and get their answer when there is room.
#[tokio::test]
async fn there_are_never_more_connections_than_allowed() {
    let (open, go_on) = (Arc::new(Semaphore::new(0)), Arc::new(Notify::new()));
    let (come, gate) = (open.clone(), go_on.clone());
    let held = move || {
        let (come, gate) = (come.clone(), gate.clone());
        async move {
            come.add_permits(1);
            gate.notified().await;
            "hello"
        }
    };
    let web = Web::new(2, Router::new().route("/", get(held)));
    let mut lines = Vec::new();
    for _ in 0..3 {
        lines.push(web.visit(REQUEST).await);
    }
    let two = timeout(LONG, open.acquire_many(2)).await;
    two.unwrap().unwrap().forget();
    sleep(HEADER_TIME).await;
    assert_eq!(open.available_permits(), 0, "the third one waits");

    go_on.notify_waiters();
    timeout(LONG, open.acquire())
        .await
        .unwrap()
        .unwrap()
        .forget();
    go_on.notify_waiters();
    for line in &mut lines {
        assert!(rest(line).await.ends_with("hello"));
    }
}

#[tokio::test]
async fn very_long_headers_are_refused() {
    let web = Web::new(10, hello());
    let long = "x".repeat(2 * MOST_HEADER_BYTES);
    let mut line = TcpStream::connect(web.address).await.unwrap();
    let request = format!("GET / HTTP/1.1\r\nx: {long}\r\n\r\n");
    let _ = line.write_all(request.as_bytes()).await;
    assert!(!rest(&mut line).await.contains("hello"));
}

#[tokio::test]
async fn a_route_knows_the_address_of_the_visitor() {
    let own = |ConnectInfo(address): ConnectInfo<SocketAddr>| async move { address.to_string() };
    let web = Web::new(10, Router::new().route("/", get(own)));
    let mut line = web.visit(REQUEST).await;
    let address = line.local_addr().unwrap().to_string();
    assert!(rest(&mut line).await.ends_with(&address));
}

#[tokio::test]
async fn a_stop_waits_for_answers_and_not_for_idle_visitors() {
    let (come, go_on) = (Arc::new(Notify::new()), Arc::new(Notify::new()));
    let (here, gate) = (come.clone(), go_on.clone());
    let held = move || async move {
        here.notify_one();
        gate.notified().await;
        "hello"
    };
    let web = Web::new(10, Router::new().route("/", get(held)));
    let mut idle = web.visit(b"").await;
    let mut line = web.visit(REQUEST).await;
    come.notified().await;

    web.stop.cancel();

    assert_eq!(rest(&mut idle).await, "");
    assert!(!web.served.is_finished());
    go_on.notify_one();
    assert!(rest(&mut line).await.ends_with("hello"));
    timeout(LONG, web.served).await.unwrap().unwrap().unwrap();
    assert!(TcpStream::connect(web.address).await.is_err());
}
