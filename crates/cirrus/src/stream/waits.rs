//! How long to wait before the next connection.

use std::time::Duration;

/// Up to a tenth is added at random, so that not everybody comes back at the
/// same moment after an outage.
const SPREAD_PARTS: u32 = 10;

/// Twice as long each time, up to a limit.
pub struct Waits {
    first: Duration,
    longest: Duration,
    next: Duration,
}

impl Waits {
    pub fn new(first: Duration, longest: Duration) -> Waits {
        Waits {
            first,
            longest,
            next: first,
        }
    }

    /// After a connection that worked.
    pub fn start_again(&mut self) {
        self.next = self.first;
    }

    pub fn next(&mut self) -> Duration {
        let wait = self.next;
        self.next = (wait * 2).min(self.longest);
        spread(wait, getrandom::u32().unwrap_or(0))
    }
}

/// `wait` and a part of its tenth, by a random number.
fn spread(wait: Duration, random: u32) -> Duration {
    let part = f64::from(random) / f64::from(u32::MAX);
    wait + (wait / SPREAD_PARTS).mul_f64(part)
}

#[cfg(test)]
mod tests {
    use super::*;

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn waits_are_1_2_4_up_to_30_seconds_and_start_again() {
        let mut waits = Waits::new(SECOND, 30 * SECOND);
        let all: Vec<_> = (0..8).map(|_| waits.next()).collect();
        for (wait, seconds) in all.iter().zip([1, 2, 4, 8, 16, 30, 30, 30]) {
            let least = seconds * SECOND;
            assert!((least..=least * 11 / 10).contains(wait), "{all:?}");
        }
        waits.start_again();
        assert!(waits.next() < 2 * SECOND);
    }

    #[test]
    fn the_spread_is_at_most_a_tenth() {
        assert_eq!(spread(10 * SECOND, 0), 10 * SECOND);
        assert_eq!(spread(10 * SECOND, u32::MAX), 11 * SECOND);
    }
}
