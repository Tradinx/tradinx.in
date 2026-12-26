//! The listener. It is written out so that a handler can break its connection
//! without an answer.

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

pub async fn start(router: Router) -> (Url, JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("a free port on this machine");
    let address = listener.local_addr().expect("the port");
    let url = Url::parse(&format!("http://{address}/")).expect("a URL");
    (url, tokio::spawn(accept(listener, router)))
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
