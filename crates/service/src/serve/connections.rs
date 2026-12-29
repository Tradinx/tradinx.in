//! Takes the connections of the web server. Whoever sends nothing, or too slowly,
//! loses the connection, and nobody can take all that the service has.

use std::convert::Infallible;
use std::io;
use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, Response};
use axum::Router;
use hyper::body::Incoming;
use hyper::server::conn::http1;
use hyper::service::{service_fn, Service};
use hyper_util::rt::{TokioIo, TokioTimer};
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::time::sleep;
use tokio_util::sync::CancellationToken;
use tokio_util::task::TaskTracker;

/// Each is a file for the system, and so are the streams and the database.
/// compose.yaml allows many more.
const MOST_CONNECTIONS: usize = 1000;
/// For the first line and the headers of a request, and between two requests.
const HEADER_TIME: Duration = Duration::from_secs(10);
/// All headers of one request together. The connections have this much memory each.
const MOST_HEADER_BYTES: usize = 64 * 1024;
/// When the system has no file left for a new connection.
const PAUSE: Duration = Duration::from_secs(1);

#[derive(Clone, Copy)]
struct Limits {
    connections: usize,
    header_time: Duration,
}

/// Until `stop`. Requests that have begun still get their answer.
pub async fn answer(
    listener: TcpListener,
    router: Router,
    stop: CancellationToken,
) -> io::Result<()> {
    let limits = Limits {
        connections: MOST_CONNECTIONS,
        header_time: HEADER_TIME,
    };
    answer_within(limits, listener, router, stop).await
}

async fn answer_within(
    limits: Limits,
    listener: TcpListener,
    router: Router,
    stop: CancellationToken,
) -> io::Result<()> {
    let listener = tokio::net::TcpListener::from_std(listener)?;
    let room = Arc::new(Semaphore::new(limits.connections));
    let open = TaskTracker::new();
    let take_all = async {
        // Without room the next ones wait with the system. It never closes.
        while let Ok(place) = room.clone().acquire_owned().await {
            let (line, address) = next(&listener).await;
            let (router, stop) = (router.clone(), stop.clone());
            open.spawn(async move {
                talk(limits, line, address, router, stop).await;
                drop(place);
            });
        }
    };
    stop.run_until_cancelled(take_all).await;
    drop(listener);
    open.close();
    open.wait().await;
    Ok(())
}

async fn next(listener: &tokio::net::TcpListener) -> (TcpStream, SocketAddr) {
    loop {
        let error = match listener.accept().await {
            Ok(accepted) => return accepted,
            Err(error) => error,
        };
        let is_of_one = matches!(
            error.kind(),
            io::ErrorKind::ConnectionRefused
                | io::ErrorKind::ConnectionAborted
                | io::ErrorKind::ConnectionReset
        );
        if !is_of_one {
            tracing::error!(%error, "a connection to the web server was not taken");
            sleep(PAUSE).await;
        }
    }
}

/// Until the visitor goes, is too slow, or `stop` is there.
async fn talk(
    limits: Limits,
    line: TcpStream,
    address: SocketAddr,
    router: Router,
    stop: CancellationToken,
) {
    let answer = service_fn(|request| reply(router.clone(), request, address));
    let connection = http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(limits.header_time)
        .max_buf_size(MOST_HEADER_BYTES)
        .serve_connection(TokioIo::new(line), answer)
        .with_upgrades();
    let mut connection = std::pin::pin!(connection);
    // An error is a visitor who has gone or was too slow.
    tokio::select! {
        _ = connection.as_mut() => return,
        () = stop.cancelled() => connection.as_mut().graceful_shutdown(),
    }
    let _ = connection.await;
}

async fn reply(
    router: Router,
    request: Request<Incoming>,
    address: SocketAddr,
) -> Result<Response<Body>, Infallible> {
    let mut request = request.map(Body::new);
    request.extensions_mut().insert(ConnectInfo(address));
    TowerToHyperService::new(router).call(request).await
}

#[cfg(test)]
#[path = "connections_tests.rs"]
mod tests;
