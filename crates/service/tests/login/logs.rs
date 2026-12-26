//! Everything the service logs in this test program.

use std::io::{self, Write};
use std::sync::{Mutex, Once};

static LOGS: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static START: Once = Once::new();

struct Writer;

impl Write for Writer {
    fn write(&mut self, part: &[u8]) -> io::Result<usize> {
        LOGS.lock().unwrap().extend_from_slice(part);
        Ok(part.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Call it before what should be logged.
pub fn collect() {
    START.call_once(|| {
        let logs = tracing_subscriber::fmt().with_max_level(tracing::Level::TRACE);
        logs.with_ansi(false).with_writer(|| Writer).init();
    });
}

pub fn all() -> String {
    String::from_utf8(LOGS.lock().unwrap().clone()).unwrap()
}
