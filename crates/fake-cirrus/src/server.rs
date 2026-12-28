//! The listener. It is written out so that a handler can break its connection
//! without an answer.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::{Extension, Router};
use hyper::server::conn::http1;
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use tokio::net::TcpListener;
use tokio::sync::Notify;
use tokio::task::{JoinHandle, JoinSet};
use url::Url;

/// Ends the connection of the request that holds it.
#[derive(Clone)]
pub struct Cut(pub Arc<Notify>);

/// A port of this machine that can be closed and opened again.
pub struct Server {
    address: SocketAddr,
    router: Router,
    task: JoinHandle<()>,
}

async fn listen(address: SocketAddr) -> TcpListener {
    let listener = TcpListener::bind(address).await;
    listener.expect("a free port on this machine")
}

impl Server {
    /// The router gets the address, because some answers name it.
    pub async fn start(router: impl FnOnce(Url) -> Router) -> (Url, Self) {
        let listener = listen(SocketAddr::from(([127, 0, 0, 1], 0))).await;
        let address = listener.local_addr().expect("the port");
        let url = Url::parse(&format!("http://{address}/")).expect("a URL");
        let router = router(url.clone());
        let task = tokio::spawn(accept(listener, router.clone()));
        let server = Server {
            address,
            router,
            task,
        };
        (url, server)
    }

    /// Breaks every connection but the open streams. New ones are refused.
    pub async fn close(&mut self) {
        self.task.abort();
        // Until the listener is gone. The error only says that it was aborted.
        (&mut self.task).await.ok();
    }

    /// Only after `close`.
    pub async fn open_again(&mut self) {
        let listener = listen(self.address).await;
        self.task = tokio::spawn(accept(listener, self.router.clone()));
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn accept(listener: TcpListener, router: Router) {
    // Dropped with this task, which closes the connections too.
    let mut connections = JoinSet::new();
    while let Ok((stream, _)) = listener.accept().await {
        let cut = Arc::new(Notify::new());
        let service = router.clone().layer(Extension(Cut(cut.clone())));
        connections.spawn(async move {
            let served = http1::Builder::new()
                .serve_connection(TokioIo::new(stream), TowerToHyperService::new(service))
                .with_upgrades();
            tokio::select! {
                _ = served => {}
                () = cut.notified() => {}
            }
        });
    }
}
