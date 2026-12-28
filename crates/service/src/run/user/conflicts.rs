//! Saves that find something else than was read. Followers write into the book
//! of their setup too, and each of them can be faster than the loop of the user.

use std::time::Duration;

/// So often is one save tried again in a row.
const MOST: u32 = 50;
/// The waits grow from this, and all of them together are a few seconds. An exit
/// of another setup can wait behind them.
const FIRST_WAIT: Duration = Duration::from_millis(5);
const LONGEST_WAIT: Duration = Duration::from_millis(100);

/// Conflicts in a row.
#[derive(Default)]
pub(super) struct Conflicts(u32);

impl Conflicts {
    /// False when another try is not worth it any more.
    pub fn can_go_on(&self) -> bool {
        self.0 < MOST
    }

    /// Waits a little, so that the others can finish. This is so short that the
    /// loop does not need to look for its stop meanwhile.
    pub async fn wait(&mut self) {
        self.0 += 1;
        tokio::time::sleep(self.next_wait()).await;
    }

    fn next_wait(&self) -> Duration {
        let doubled = 2u32.saturating_pow(self.0.saturating_sub(1));
        FIRST_WAIT.saturating_mul(doubled).min(LONGEST_WAIT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_grow_and_stay_short() {
        let waits: Vec<_> = (1..=MOST).map(|row| Conflicts(row).next_wait()).collect();
        let first: Vec<_> = waits.iter().take(7).map(Duration::as_millis).collect();
        assert_eq!(first, [5, 10, 20, 40, 80, 100, 100]);
        let all: Duration = waits.iter().sum();
        assert!(all < Duration::from_secs(5), "{all:?}");
        assert!(Conflicts(MOST - 1).can_go_on());
        assert!(!Conflicts(MOST).can_go_on());
    }
}
