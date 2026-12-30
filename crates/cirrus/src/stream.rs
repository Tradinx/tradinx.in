//! The live feed of one user: orders and positions as they change. It connects
//! again by itself, for as long as the user's access lasts.

mod reader;
mod refusals;
mod socket;
mod waits;

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout, timeout_at, Instant};
use tokio_tungstenite::tungstenite::{Message, Utf8Bytes};
use tokio_util::sync::CancellationToken;
use tradinx_core::{AccountId, Secret};
use url::Url;

use crate::budget::{Budget, Held, Need, Pass};
use crate::transport::{is_safe, without_token};
use crate::wire::{
    auth_message, resync_message, subscribe_message, HoldingRow, OrderData, PositionRow,
};
use reader::{Next, Reader};
use refusals::{Advice, Refusals};
use socket::{connect, stream_client, Socket};
use waits::Waits;

/// Events that wait for the consumer. When it is full the feed waits too, and
/// no event is dropped.
const CHANNEL_SIZE: usize = 256;
/// The login is missing, wrong or was ended.
const CLOSE_NO_ACCESS: u16 = 4001;

/// What the feed says. Each event holds all there is, never only a change, so
/// the same one twice is harmless.
///
/// **Do nothing with orders or positions between `Connected` and `Ready`.** The
/// orders and positions of one set of snapshots arrive in any order, so until
/// `Ready` a part of them is missing. `Connected` can come again without a
/// `Lost` before it, when a message got lost. The same holds then.
#[derive(Clone, Debug, PartialEq)]
pub enum FeedEvent {
    /// A new set of snapshots begins, for these accounts.
    Connected { accounts: Vec<AccountId> },
    /// All of today's orders of an account. Every account with data has them,
    /// also when the list is empty.
    Orders {
        account: AccountId,
        orders: Vec<OrderData>,
    },
    /// All positions of an account. In a set of snapshots, an account without
    /// any may be left out.
    Positions {
        account: AccountId,
        rows: Vec<PositionRow>,
    },
    /// All shares that an account owns. Without any they may be left out, as positions
    /// are.
    Holdings {
        account: AccountId,
        rows: Vec<HoldingRow>,
    },
    /// Cirrus does not know this account now, or only `kind` of it. It never
    /// means that there are no orders or no positions.
    Missing {
        account: AccountId,
        kind: Option<String>,
        code: String,
    },
    /// The whole set has arrived. What follows are changes.
    Ready,
    /// One order as it is now. An older state can come after a newer one.
    Order {
        account: AccountId,
        order: Box<OrderData>,
    },
    /// There is no connection. It is said once, and `Connected` ends it. With
    /// `access_removed` the user must log in again and the feed has ended.
    Lost { access_removed: bool },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoToken {
    /// The user must log in again.
    AccessRemoved,
    /// Later there may be one.
    Unavailable,
}

/// Where the feed gets access tokens. It asks at every connect.
pub trait TokenSource: Send + Sync + 'static {
    fn token(&self) -> impl Future<Output = Result<Secret, NoToken>> + Send;

    /// Another token for one that Cirrus refused twice. Asked at most once a
    /// minute.
    fn renew(&self, refused: &Secret) -> impl Future<Output = Result<Secret, NoToken>> + Send;

    /// That of the other calls to Cirrus.
    fn budget(&self) -> Budget {
        Budget::default()
    }
}

/// How long the feed waits. Tests bring shorter ones.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FeedTimings {
    /// To open a connection.
    pub connect: Duration,
    /// Without any frame. Cirrus sends a ping every 15 seconds.
    pub silence: Duration,
    /// From the start of a connection, or a `resync`, to `Ready`.
    pub snapshots: Duration,
    /// Before the second try. Doubles each time.
    pub first_wait: Duration,
    pub longest_wait: Duration,
    /// Before a refused token is tried once more. A wrong refusal must not end
    /// the user's access.
    pub login_wait: Duration,
    /// Between two requests for another token.
    pub renew_every: Duration,
    /// Between two looks whether there is a newer token. The old one lasts for
    /// about an hour after that.
    pub token_every: Duration,
}

impl Default for FeedTimings {
    fn default() -> Self {
        FeedTimings {
            connect: Duration::from_secs(10),
            silence: Duration::from_secs(45),
            snapshots: Duration::from_secs(60),
            first_wait: Duration::from_secs(1),
            longest_wait: Duration::from_secs(30),
            login_wait: Duration::from_secs(3),
            renew_every: Duration::from_secs(60),
            token_every: Duration::from_secs(5 * 60),
        }
    }
}

/// A message of the stream as it came.
#[derive(Clone)]
pub struct Heard {
    text: Utf8Bytes,
    token: Secret,
}

impl Heard {
    /// The text with the access token of this connection taken out, wherever
    /// Cirrus may repeat it. This reads all of it, so do it where nobody waits.
    pub fn without_token(&self) -> String {
        without_token(&self.text, &self.token)
    }

    pub fn bytes(&self) -> usize {
        self.text.len()
    }
}

/// Gets each message before it is read. The feed waits for it, so it must be
/// done at once.
pub type Listener = Arc<dyn Fn(Heard) + Send + Sync>;

/// Opens the feed of the user of these tokens. It ends with `stop`, when the
/// receiver is dropped, or after `Lost` with `access_removed`.
pub fn open_feed(
    base: Url,
    tokens: impl TokenSource,
    stop: CancellationToken,
) -> mpsc::Receiver<FeedEvent> {
    open_feed_with(base, tokens, stop, FeedTimings::default())
}

pub fn open_feed_with(
    base: Url,
    tokens: impl TokenSource,
    stop: CancellationToken,
    timings: FeedTimings,
) -> mpsc::Receiver<FeedEvent> {
    open_feed_heard(base, tokens, stop, timings, None)
}

/// The same with somebody who hears every message.
pub fn open_feed_heard(
    base: Url,
    tokens: impl TokenSource,
    stop: CancellationToken,
    timings: FeedTimings,
    listener: Option<Listener>,
) -> mpsc::Receiver<FeedEvent> {
    let (events, receiver) = mpsc::channel(CHANNEL_SIZE);
    tokio::spawn(async move {
        let feed = Feed {
            base,
            budget: tokens.budget(),
            tokens,
            events,
            timings,
            listener,
        };
        let gone = feed.events.clone();
        tokio::select! {
            () = stop.cancelled() => {}
            () = gone.closed() => {}
            () = feed.run() => {}
        }
    });
    receiver
}

/// How a connection ended.
struct End {
    is_refused: bool,
    was_logged_in: bool,
    was_ready: bool,
    /// Nothing is wrong: there is a newer token to go on with.
    is_switching: bool,
}

/// What to do about a token that was refused.
enum Login {
    /// Try again after this long, with this token if there is one.
    Again(Duration, Option<Secret>),
    Over,
}

struct Feed<T> {
    base: Url,
    budget: Budget,
    tokens: T,
    events: mpsc::Sender<FeedEvent>,
    timings: FeedTimings,
    listener: Option<Listener>,
}

impl<T: TokenSource> Feed<T> {
    /// Waits while the consumer is slow.
    async fn tell(&self, event: FeedEvent) {
        // When nobody listens any more, the whole task is about to end.
        self.events.send(event).await.ok();
    }

    async fn tell_lost(&self, access_removed: bool) {
        self.tell(FeedEvent::Lost { access_removed }).await;
    }

    async fn run(&self) {
        let http = stream_client(&self.timings);
        let (Ok(http), true, Ok(url)) = (http, is_safe(&self.base), self.base.join("v1/stream"))
        else {
            tracing::error!("the address of Cirrus cannot be used for the live feed");
            return self.tell_lost(false).await;
        };
        let mut waits = Waits::new(self.timings.first_wait, self.timings.longest_wait);
        let (mut refusals, mut is_told, mut renewed) = (Refusals::default(), false, None);
        loop {
            let token = match renewed.take() {
                Some(token) => Ok(token),
                None => self.tokens.token().await,
            };
            let end = match &token {
                Ok(token) => self.follow(&http, &url, token).await,
                Err(NoToken::AccessRemoved) => return self.tell_lost(true).await,
                Err(NoToken::Unavailable) => End::early(false),
            };
            if end.was_logged_in {
                is_told = false;
            }
            if end.was_ready {
                waits.start_again();
                refusals.start_again();
            }
            if !is_told {
                self.tell_lost(false).await;
                is_told = true;
            }
            let wait = match token {
                Ok(token) if end.is_refused => {
                    match self.refused(&mut refusals, &token, &mut waits).await {
                        Login::Again(wait, next) => {
                            renewed = next;
                            wait
                        }
                        Login::Over => return self.tell_lost(true).await,
                    }
                }
                _ if end.is_switching => Duration::ZERO,
                _ => waits.next(),
            };
            sleep(wait).await;
        }
    }

    async fn refused(&self, refusals: &mut Refusals, token: &Secret, waits: &mut Waits) -> Login {
        let advice = refusals.refused(token, Instant::now(), self.timings.renew_every);
        match advice {
            Advice::TryAgain => Login::Again(self.timings.login_wait, None),
            Advice::Wait => Login::Again(waits.next(), None),
            Advice::Renew => match self.tokens.renew(token).await {
                Ok(token) => {
                    refusals.renewed(Instant::now());
                    Login::Again(Duration::ZERO, Some(token))
                }
                Err(NoToken::AccessRemoved) => Login::Over,
                Err(NoToken::Unavailable) => Login::Again(waits.next(), None),
            },
        }
    }

    /// One connection, from its start to its end.
    async fn follow(&self, http: &reqwest::Client, url: &Url, token: &Secret) -> End {
        let mut pass = match self.budget.begin(Need::Stream, Some(token)).await {
            Ok(pass) => pass,
            Err(held) => return End::early(held == Held::Refused),
        };
        let opened = timeout(self.timings.connect, connect(http, url)).await;
        let Some(mut socket) = opened.ok().flatten() else {
            return End::early(false);
        };
        let login = Message::text(auth_message(token));
        if socket.send(login).await.is_err() {
            return End::early(false);
        }
        let mut reader = Reader::new();
        let listen = self.listen(&mut socket, &mut reader, token, &mut pass);
        let (is_refused, is_switching) = tokio::select! {
            is_refused = listen => (is_refused, false),
            () = self.until_another_token(token) => (false, true),
        };
        if is_refused {
            pass.refused();
        }
        End {
            is_refused,
            was_logged_in: reader.is_logged_in,
            was_ready: reader.was_ready,
            is_switching,
        }
    }

    /// Cirrus closes the stream when its token ends, and counts that against all
    /// users of this computer. So it is opened again with the next one before.
    async fn until_another_token(&self, token: &Secret) {
        loop {
            sleep(self.timings.token_every).await;
            match self.tokens.token().await {
                Ok(now) if now == *token => {}
                Err(NoToken::Unavailable) => {}
                Ok(_) | Err(NoToken::AccessRemoved) => return,
            }
        }
    }

    /// Reads until the connection is over. True when Cirrus refused the login.
    async fn listen(
        &self,
        socket: &mut Socket,
        reader: &mut Reader,
        token: &Secret,
        pass: &mut Pass,
    ) -> bool {
        let mut snapshots_end = Instant::now() + self.timings.snapshots;
        loop {
            let silence_end = Instant::now() + self.timings.silence;
            let end = match reader.is_ready {
                true => silence_end,
                false => silence_end.min(snapshots_end),
            };
            // Reading also answers the pings.
            let text = match timeout_at(end, socket.next()).await {
                Ok(Some(Ok(Message::Text(text)))) => text,
                Ok(Some(Ok(Message::Close(frame)))) => {
                    let code = frame.map(|frame| u16::from(frame.code));
                    tracing::info!(code, "the stream was closed");
                    return code == Some(CLOSE_NO_ACCESS);
                }
                Ok(Some(Ok(_))) => continue,
                Ok(Some(Err(_)) | None) | Err(_) => return false,
            };
            if let Some(listener) = &self.listener {
                listener(Heard {
                    text: text.clone(),
                    token: token.clone(),
                });
            }
            let was_logged_in = reader.is_logged_in;
            let (events, next) = reader.read(&text);
            if reader.is_logged_in && !was_logged_in {
                pass.taken();
            }
            for event in events {
                self.tell(event).await;
            }
            let ask = match next {
                Next::End => return false,
                Next::Resync => {
                    snapshots_end = Instant::now() + self.timings.snapshots;
                    Some(resync_message())
                }
                // For the daily loss stop. Copying works without it.
                Next::Go if reader.is_logged_in && !was_logged_in => Some(subscribe_message()),
                Next::Go => None,
            };
            if let Some(ask) = ask {
                if socket.send(Message::text(ask)).await.is_err() {
                    return false;
                }
            }
        }
    }
}

impl End {
    /// It ended before the login.
    fn early(is_refused: bool) -> End {
        End {
            is_refused,
            was_logged_in: false,
            was_ready: false,
            is_switching: false,
        }
    }
}
