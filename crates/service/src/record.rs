//! Writes down what the live feed of Cirrus says, to try new versions of
//! TradinX with it later. It is off unless a folder is named.
//!
//! The files hold account numbers and trades, so only their owner can read them.
//! They never hold a token. Copying never waits for them: a thread of its own
//! writes, and what it cannot take or write is dropped and counted.

mod file;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, SyncSender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use tradinx_cirrus::{Heard, Listener};

use crate::clock::Clock;
use crate::names::Names;
use file::Files;

/// What waits for the disk. More is dropped.
const MOST_MESSAGES: usize = 4096;
const MOST_BYTES: usize = 32 * 1024 * 1024;
/// How long the stop waits for the disk.
const STOP_WAIT: Duration = Duration::from_secs(2);
const STOP_LOOK: Duration = Duration::from_millis(10);

struct Message {
    /// As the files name it.
    user: String,
    at: DateTime<Utc>,
    heard: Heard,
}

#[derive(Default)]
struct Counts {
    waiting_bytes: AtomicUsize,
    dropped: AtomicU64,
}

impl Counts {
    /// Said once, or a full disk would fill the log too.
    fn drop_one(&self, why: &str) {
        if self.dropped.fetch_add(1, Ordering::SeqCst) == 0 {
            tracing::error!(
                why,
                "messages of the feed are not recorded; copying goes on"
            );
        }
    }
}

pub struct Recorder {
    clock: Clock,
    names: Names,
    counts: Arc<Counts>,
    /// None after the stop.
    queue: Mutex<Option<SyncSender<Message>>>,
    writer: Mutex<Option<JoinHandle<()>>>,
}

impl Recorder {
    /// A folder that cannot be used only stops the recording.
    pub fn start(folder: PathBuf, names: Names, clock: Clock) -> Arc<Recorder> {
        let (queue, messages) = sync_channel(MOST_MESSAGES);
        let counts = Arc::<Counts>::default();
        let own = counts.clone();
        let writer = std::thread::Builder::new()
            .name("recorder".into())
            .spawn(move || write_all(Files::in_folder(folder), &messages, &own));
        let writer = writer.inspect_err(|_| counts.drop_one("there is no thread for it"));
        Arc::new(Recorder {
            clock,
            names,
            counts,
            queue: Mutex::new(Some(queue)),
            writer: Mutex::new(writer.ok()),
        })
    }

    /// Takes the messages of the feed of this user.
    pub fn listener(self: &Arc<Self>, user: &str) -> Listener {
        let (recorder, user) = (self.clone(), self.names.user(user));
        Arc::new(move |heard| recorder.take(&user, heard))
    }

    fn take(&self, user: &str, heard: Heard) {
        let bytes = heard.bytes();
        let queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
        let Some(queue) = queue.as_ref() else {
            return;
        };
        let message = Message {
            user: user.to_string(),
            at: self.clock.now(),
            heard,
        };
        let waiting = &self.counts.waiting_bytes;
        let is_too_much = waiting.fetch_add(bytes, Ordering::SeqCst) + bytes > MOST_BYTES;
        if is_too_much || queue.try_send(message).is_err() {
            waiting.fetch_sub(bytes, Ordering::SeqCst);
            self.counts.drop_one("the disk is too slow");
        }
    }

    pub fn dropped(&self) -> u64 {
        self.counts.dropped.load(Ordering::SeqCst)
    }

    /// Writes what still waits, and says how much is missing. A disk that hangs
    /// holds nobody up. It blocks for a moment.
    pub fn stop(&self) {
        drop(
            self.queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        let writer = self
            .writer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let began = Instant::now();
        let is_over = |writer: &JoinHandle<()>| writer.is_finished();
        while writer.as_ref().is_some_and(|it| !is_over(it)) && began.elapsed() < STOP_WAIT {
            std::thread::sleep(STOP_LOOK);
        }
        if !writer.as_ref().is_none_or(is_over) {
            tracing::error!("the last messages of the feed may not be recorded");
        }
        let dropped = self.dropped();
        if dropped > 0 {
            tracing::warn!(dropped, "messages of the feed were not recorded");
        }
    }
}

fn write_all(mut files: Files, messages: &Receiver<Message>, counts: &Counts) {
    for message in messages {
        let bytes = message.heard.bytes();
        let text = message.heard.without_token();
        if let Err(error) = files.write(&message.user, message.at, &text) {
            // Its text can name the folder and nothing else.
            counts.drop_one(&error.to_string());
        }
        counts.waiting_bytes.fetch_sub(bytes, Ordering::SeqCst);
    }
}
