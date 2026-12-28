//! The log of this test program. It can be read, and it can break off whoever
//! writes a certain line.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, Once, PoisonError};

/// How long the message is that no other test sends.
pub const BREAKING_BYTES: usize = 4_321;
static START: Once = Once::new();
static IS_SET: AtomicBool = AtomicBool::new(false);
static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct Writer;

impl Write for Writer {
    fn write(&mut self, line: &[u8]) -> io::Result<usize> {
        let mark = format!("bytes={BREAKING_BYTES}");
        let text = String::from_utf8_lossy(line);
        // Only once: the thread keeps the line, and writes it with the next.
        if text.contains(&mark) && IS_SET.swap(false, Ordering::SeqCst) {
            panic!("a test breaks off the feed");
        }
        let mut lines = LINES.lock().unwrap_or_else(PoisonError::into_inner);
        lines.push(text.into_owned());
        Ok(line.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// The lines of all tests are kept from now on.
pub fn begin() {
    START.call_once(|| {
        let logs = tracing_subscriber::fmt().with_max_level(tracing::Level::WARN);
        logs.with_ansi(false).with_writer(|| Writer).init();
    });
}

pub fn break_off_at_the_mark() {
    IS_SET.store(true, Ordering::SeqCst);
    begin();
}

/// Those with this text, which only one test uses.
pub fn with(text: &str) -> Vec<String> {
    let lines = LINES.lock().unwrap_or_else(PoisonError::into_inner);
    let own = lines.iter().filter(|line| line.contains(text));
    own.cloned().collect()
}
