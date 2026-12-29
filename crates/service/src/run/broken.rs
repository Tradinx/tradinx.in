//! Why a task broke off, for the log.

use tokio::task::JoinError;

/// Never the message of a panic, which can hold anything. The place is logged
/// when it happens.
pub fn why(error: &JoinError) -> &'static str {
    match error.is_panic() {
        true => "it panicked",
        false => "it was cancelled",
    }
}
