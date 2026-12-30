//! Which calls are sent once Cirrus has refused some.

mod common;

use std::ops::Range;
use std::time::Duration;

use common::*;
use rust_decimal_macros::dec;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;
use tradinx_cirrus::{open_feed_with, Budget, CirrusError, FeedTimings, NoToken, TokenSource};
use tradinx_core::{AccountId, Secret};
use tradinx_fake_cirrus::FakeCirrus;

/// These users of this computer have no access any more.
async fn refuse(fake: &FakeCirrus, budget: &Budget, users: Range<usize>) {
    let cirrus = client(fake.url()).with_budget(budget.clone());
    for n in users {
        let ended = Secret::new(format!("ended-{n}"));
        let error = cirrus.exit(&ended, "key", &exit("F1", 75)).await;
        assert!(matches!(error, Err(CirrusError::Unauthorized)));
    }
}

#[tokio::test]
async fn a_token_that_was_refused_twice_is_not_sent_any_more() {
    let fake = fake().await;
    fake.revoke_token(TOKEN);
    let cirrus = client(fake.url());
    let account = AccountId("F1".into());

    for _ in 0..5 {
        let error = cirrus.accounts(&token()).await;
        assert!(matches!(error, Err(CirrusError::Unauthorized)));
        let error = cirrus.positions(&token(), &account).await;
        assert!(matches!(error, Err(CirrusError::Unauthorized)));
        let error = cirrus.exit(&token(), "key", &exit("F1", 75)).await;
        assert!(matches!(error, Err(CirrusError::Unauthorized)));
        let error = cirrus.refresh(&token(), &account).await;
        assert!(matches!(error, Err(CirrusError::Unauthorized)));
    }

    assert_eq!(fake.refused_calls(), 2);
    assert_eq!(fake.requests().len(), 2);
}

#[tokio::test]
async fn reads_wait_first_then_entries_and_never_an_exit() {
    let fake = fake().await;
    fake.count_refused_calls();
    let budget = Budget::default();
    let cirrus = client(fake.url()).with_budget(budget.clone());
    let order = [entry("F1", 75, dec!(103.35))];
    let bought = cirrus.place(&token(), "entry", &order).await;
    assert!(bought.is_ok());

    refuse(&fake, &budget, 0..15).await;
    let read = cirrus.accounts(&token()).await;
    assert_eq!(refused(read.unwrap_err()), (429, "rate_limited".into()));
    assert!(cirrus.place(&token(), "entry", &order).await.is_ok());

    refuse(&fake, &budget, 15..18).await;
    let entered = cirrus.place(&token(), "entry-2", &order).await;
    assert_eq!(refused(entered.unwrap_err()), (429, "rate_limited".into()));
    assert_eq!(fake.placed(), 1);

    let exited = cirrus.exit(&token(), "exit", &exit("F1", 75)).await;
    assert!(exited.is_ok(), "{exited:?}");
    let positions = cirrus.positions(&token(), &AccountId("F1".into())).await;
    assert!(positions.is_ok());
}

struct OneToken(Budget);

impl TokenSource for OneToken {
    async fn token(&self) -> Result<Secret, NoToken> {
        Ok(token())
    }

    async fn renew(&self, _: &Secret) -> Result<Secret, NoToken> {
        Err(NoToken::AccessRemoved)
    }

    fn budget(&self) -> Budget {
        self.0.clone()
    }
}

/// A token that the other calls have used up is not sent by the feed, and the
/// other way round.
#[tokio::test]
async fn the_feed_and_the_other_calls_know_of_each_other() {
    let fake = fake().await;
    let budget = Budget::default();
    let cirrus = client(fake.url()).with_budget(budget.clone());
    let timings = FeedTimings {
        login_wait: Duration::from_millis(20),
        ..FeedTimings::default()
    };
    let stop = CancellationToken::new();
    let source = OneToken(budget);
    let mut feed = open_feed_with(fake.url(), source, stop.clone(), timings);
    let _first = feed.recv().await;

    fake.revoke_token(TOKEN);
    let end = async { while feed.recv().await.is_some() {} };
    timeout(Duration::from_secs(5), end).await.unwrap();
    let error = cirrus.accounts(&token()).await;

    assert!(matches!(error, Err(CirrusError::Unauthorized)));
    // The one that Cirrus closed, and one more try of the feed.
    assert_eq!(fake.refused_calls(), 2);
    assert_eq!(
        fake.requests()
            .iter()
            .filter(|r| r.path == "/v1/accounts")
            .count(),
        0
    );
}
