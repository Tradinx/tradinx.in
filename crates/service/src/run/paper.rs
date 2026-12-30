//! Which accounts are paper accounts. They trade at any hour, and a service can be
//! told to copy to no others.
//! Whatever Cirrus does not call one is an account with real money.
//!
//! An account can stop being a paper account at any time. So before the entries
//! of a fill are sent, Cirrus is asked, and only an answer to a question that
//! began after the fill was heard counts for them. After a wait it is asked
//! again.

use std::collections::BTreeSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

use tokio::time::timeout;
use tradinx_cirrus::{AccountView, CirrusError};
use tradinx_core::{AccountId, InstrumentId};

use super::calendar::is_market_open;
use super::hours::{Market, Purpose};
use super::login::with_login;
use super::Ctx;

/// What Cirrus said about the accounts of a user. It is kept in memory only.
#[derive(Default)]
pub struct Papers {
    /// How many reads have begun. The number of a read is its place among them.
    begun: AtomicU64,
    newest: Mutex<Option<Listed>>,
    /// Held during a read for an entry. All that wait meanwhile share the next.
    turn: tokio::sync::Mutex<()>,
}

struct Listed {
    number: u64,
    paper: BTreeSet<AccountId>,
}

/// Only a read that begins after this counts.
#[derive(Clone, Copy)]
pub struct Since(u64);

impl Since {
    const EVER: Since = Since(0);
}

impl Papers {
    pub fn so_far(&self) -> Since {
        Since(self.begun.load(Ordering::SeqCst))
    }

    fn begin(&self) -> u64 {
        self.begun.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn learn(&self, number: u64, views: &[AccountView]) {
        let ids = views.iter().map(|view| &view.account);
        let paper = ids.filter(|id| is_paper(views, id)).cloned().collect();
        let mut newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
        // The answer to an earlier question can come later.
        if newest.as_ref().is_none_or(|last| last.number < number) {
            *newest = Some(Listed { number, paper });
        }
    }

    /// Whether the newest list calls it one. False while nothing was read.
    pub fn is_listed(&self, account: &AccountId) -> bool {
        self.says(Since::EVER, |listed| listed.paper.contains(account))
    }

    /// False when nothing was read since then.
    fn says(&self, since: Since, look: impl Fn(&Listed) -> bool) -> bool {
        let newest = self.newest.lock().unwrap_or_else(PoisonError::into_inner);
        let counts = newest.as_ref().filter(|listed| listed.number > since.0);
        counts.is_some_and(look)
    }
}

/// An account that is listed more than once is a paper account only when every
/// row says so.
pub fn is_paper(views: &[AccountView], account: &AccountId) -> bool {
    let mut rows = views.iter().filter(|view| view.account == *account);
    let is_listed = rows.clone().next().is_some();
    is_listed && rows.all(AccountView::is_paper)
}

/// Reads the accounts, and remembers which of them are paper accounts.
pub(super) async fn read_accounts(ctx: &Ctx) -> Result<Vec<AccountView>, CirrusError> {
    let (cirrus, number) = (&ctx.cirrus, ctx.papers.begin());
    let views = with_login(ctx, |token| async move { cirrus.accounts(&token).await }).await?;
    ctx.papers.learn(number, &views);
    Ok(views)
}

/// Asks who has a paper account, when that matters and nobody has asked since
/// then. Without an answer in time `may_enter` is false.
pub async fn ask_who_is_paper(ctx: &Ctx, since: Since) {
    if ctx.paper_only {
        ask_since(ctx, since).await;
    }
}

/// After closing only paper accounts can trade. Asks who has one when nobody has yet,
/// for example just after a start.
pub async fn ask_after_closing(
    ctx: &Ctx,
    instrument: &InstrumentId,
    market: Option<&Market>,
    purpose: Purpose,
) {
    if !is_market_open(ctx, instrument, market, purpose) {
        ask_since(ctx, Since::EVER).await;
    }
}

async fn ask_since(ctx: &Ctx, since: Since) {
    let ask = async {
        let _turn = ctx.papers.turn.lock().await;
        if ctx.papers.says(since, |_| true) {
            return Ok(());
        }
        read_accounts(ctx).await.map(drop)
    };
    match timeout(ctx.timings.papers_wait, ask).await {
        Ok(Ok(())) => {}
        Ok(Err(error)) => tracing::warn!(%error, "the accounts were not read before an order"),
        Err(_) => tracing::warn!("the accounts were not read in time before an order"),
    }
}

/// False for an account that Cirrus did not call a paper account since then,
/// while only those may get entries.
pub fn may_enter(ctx: &Ctx, account: &AccountId, since: Since) -> bool {
    let is_paper = |listed: &Listed| listed.paper.contains(account);
    !ctx.paper_only || ctx.papers.says(since, is_paper)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn views(brokers: &[&str]) -> Vec<AccountView> {
        let row = |broker: &&str| {
            let row = serde_json::json!({
                "account": "F1", "broker": broker, "supported": true, "status": "ready",
                "missing": [], "warnings": [],
            });
            serde_json::from_value(row).unwrap()
        };
        brokers.iter().map(row).collect()
    }

    fn says(papers: &Papers, since: Since) -> bool {
        papers.says(since, |listed| {
            listed.paper.contains(&AccountId("F1".into()))
        })
    }

    #[test]
    fn only_a_read_that_began_later_counts() {
        let papers = Papers::default();
        let before = papers.so_far();
        assert!(!says(&papers, before));
        let number = papers.begin();
        let during = papers.so_far();
        papers.learn(number, &views(&["paper"]));
        assert!(says(&papers, before) && !says(&papers, during));
    }

    #[test]
    fn an_older_read_never_replaces_a_newer_one() {
        let papers = Papers::default();
        let since = papers.so_far();
        let (older, newer) = (papers.begin(), papers.begin());
        papers.learn(newer, &views(&["some-broker"]));
        papers.learn(older, &views(&["paper"]));
        assert!(!says(&papers, since));
    }

    #[test]
    fn every_row_of_an_account_must_say_paper() {
        let account = AccountId("F1".into());
        let is_paper = |brokers: &[&str]| is_paper(&views(brokers), &account);
        assert!(is_paper(&["paper"]) && is_paper(&["paper", "paper"]));
        assert!(!is_paper(&["paper", "some-broker"]) && !is_paper(&["some-broker", "paper"]));
        assert!(!is_paper(&[]));
    }
}
