//! What to do when Cirrus refuses a login. It can be wrong, so a refusal alone
//! never ends the feed: only the source of the tokens knows that the access is
//! gone.

use std::time::Duration;

use sha2::{Digest, Sha256};
use tokio::time::Instant;
use tradinx_core::Secret;

/// Refusals of one token in a row, since it last worked.
#[derive(Default)]
pub struct Refusals {
    /// The hash of the token. The token itself is not kept.
    token: Option<[u8; 32]>,
    count: u32,
    /// When Cirrus last answered a request for another token.
    renewed_at: Option<Instant>,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Advice {
    /// Try the same token once more after a short wait.
    TryAgain,
    /// Ask for another token.
    Renew,
    /// Go on with the usual waits.
    Wait,
}

impl Refusals {
    /// A connection worked.
    pub fn start_again(&mut self) {
        self.count = 0;
    }

    pub fn refused(&mut self, token: &Secret, now: Instant, renew_every: Duration) -> Advice {
        let token = Some(Sha256::digest(token.expose()).into());
        if self.token != token {
            (self.token, self.count) = (token, 0);
        }
        self.count = self.count.saturating_add(1);
        if self.count == 1 {
            return Advice::TryAgain;
        }
        let since = self.renewed_at.map(|at| now.duration_since(at));
        if since.is_some_and(|since| since < renew_every) {
            return Advice::Wait;
        }
        Advice::Renew
    }

    /// Cirrus answered the request for another token. One that did not get
    /// through does not count, so that a short fault stays short.
    pub fn renewed(&mut self, now: Instant) {
        self.renewed_at = Some(now);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MINUTE: Duration = Duration::from_secs(60);

    /// The refusals live as long as the feed, so they must not hold a token.
    #[test]
    fn only_a_hash_of_the_token_is_kept() {
        let mut refusals = Refusals::default();
        refusals.refused(&Secret::new("abc"), Instant::now(), MINUTE);
        let kept = refusals.token.expect("the token was refused");
        let kept: String = kept.iter().map(|byte| format!("{byte:02x}")).collect();
        let hash = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        assert_eq!(kept, hash);
    }

    #[test]
    fn another_token_is_counted_from_the_start() {
        let (mut refusals, now) = (Refusals::default(), Instant::now());
        let tokens = ["a", "a", "b", "b"].map(Secret::new);
        let advice = tokens.map(|token| refusals.refused(&token, now, MINUTE));
        use Advice::{Renew, TryAgain};
        assert_eq!(advice, [TryAgain, Renew, TryAgain, Renew]);
    }

    #[test]
    fn the_minute_begins_with_an_answer() {
        let (mut refusals, start) = (Refusals::default(), Instant::now());
        let token = Secret::new("a");
        refusals.refused(&token, start, MINUTE);
        assert_eq!(refusals.refused(&token, start, MINUTE), Advice::Renew);
        assert_eq!(refusals.refused(&token, start, MINUTE), Advice::Renew);
        refusals.renewed(start);
        assert_eq!(refusals.refused(&token, start, MINUTE), Advice::Wait);
        let later = start + MINUTE;
        assert_eq!(refusals.refused(&token, later, MINUTE), Advice::Renew);
    }
}
