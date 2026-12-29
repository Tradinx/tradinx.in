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

#[cfg(test)]
mod tests {
    use super::why;

    #[test]
    fn what_a_panic_says_is_not_told() {
        let threads = tokio::runtime::Builder::new_current_thread().build();
        let broken = threads.unwrap().block_on(async {
            let task = tokio::spawn(async { panic!("made-up-token") });
            task.await.map(|()| "it did not break").unwrap_err()
        });
        assert!(broken.to_string().contains("made-up-token"));
        assert_eq!(why(&broken), "it panicked");
    }
}
