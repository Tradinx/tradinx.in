//! Saves that find something else than was read. Followers write into the book
//! of their setup too, and each of them can be faster than the loop of the user.

use std::time::Duration;

/// So long are all waits for one save together. An exit of another setup can wait
/// behind them, so the rest is left to the tries of a setup that fails.
const MOST: Duration = Duration::from_secs(1);
/// The waits grow from this.
const FIRST_WAIT: Duration = Duration::from_millis(5);
const LONGEST_WAIT: Duration = Duration::from_millis(100);

/// Conflicts in a row.
#[derive(Clone, Copy, Default)]
pub(super) struct Conflicts {
    count: u32,
    waited: Duration,
}

impl Conflicts {
    /// False when another try is not worth it any more.
    pub fn can_go_on(&self) -> bool {
        self.waited < MOST
    }

    /// Waits a little, so that the others can finish. This is so short that the
    /// loop does not need to look for its stop meanwhile.
    pub async fn wait(&mut self) {
        let wait = self.next_wait();
        *self = self.after(wait);
        tokio::time::sleep(wait).await;
    }

    fn after(self, wait: Duration) -> Conflicts {
        Conflicts {
            count: self.count.saturating_add(1),
            waited: self.waited.saturating_add(wait),
        }
    }

    fn next_wait(&self) -> Duration {
        let doubled = 2u32.saturating_pow(self.count);
        FIRST_WAIT.saturating_mul(doubled).min(LONGEST_WAIT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waits_grow_and_end_after_about_a_second() {
        let (mut conflicts, mut waits) = (Conflicts::default(), Vec::new());
        while conflicts.can_go_on() {
            let wait = conflicts.next_wait();
            waits.push(wait.as_millis());
            conflicts = conflicts.after(wait);
        }
        assert_eq!(waits[..7], [5, 10, 20, 40, 80, 100, 100]);
        let all: u128 = waits.iter().sum();
        assert!((1_000..1_100).contains(&all), "{all}");
    }
}
