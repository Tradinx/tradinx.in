//! The line to the database, which can be cut.

use std::sync::Arc;

use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::watch;

pub struct Line {
    pub uri: String,
    is_cut: Arc<watch::Sender<bool>>,
}

impl Line {
    pub async fn to(uri: &str) -> Line {
        let there = uri.strip_prefix("mongodb://").unwrap();
        let (address, rest) = there.split_once('/').unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let here = listener.local_addr().unwrap();
        let is_cut = Arc::new(watch::Sender::new(false));
        tokio::spawn(carry(listener, address.to_string(), is_cut.clone()));
        Line {
            uri: format!("mongodb://{here}/{rest}"),
            is_cut,
        }
    }

    /// Also ends the connections that are open.
    pub fn cut(&self) {
        self.is_cut.send_replace(true);
    }

    pub fn mend(&self) {
        self.is_cut.send_replace(false);
    }
}

async fn carry(listener: TcpListener, address: String, is_cut: Arc<watch::Sender<bool>>) {
    loop {
        let (mut here, _) = listener.accept().await.unwrap();
        let (mut cut, address) = (is_cut.subscribe(), address.clone());
        tokio::spawn(async move {
            if *cut.borrow() {
                return;
            }
            let mut there = TcpStream::connect(address).await.unwrap();
            tokio::select! {
                _ = copy_bidirectional(&mut here, &mut there) => {}
                _ = cut.wait_for(|is_cut| *is_cut) => {}
            }
        });
    }
}
