//! Which accounts are paper accounts, for a service that copies to no others.
//! Whatever Cirrus does not call one is an account with real money.

use std::collections::BTreeSet;
use std::sync::{Mutex, PoisonError};

use tradinx_cirrus::{AccountView, CirrusError};
use tradinx_core::AccountId;

use super::login::with_login;
use super::Ctx;

/// What Cirrus said when the accounts were read last. It is kept in memory only.
#[derive(Default)]
pub struct Papers(Mutex<Option<Listed>>);

struct Listed {
    all: BTreeSet<AccountId>,
    paper: BTreeSet<AccountId>,
}

impl Papers {
    pub fn learn(&self, views: &[AccountView]) {
        let ids = |views: &mut dyn Iterator<Item = &AccountView>| {
            views.map(|view| view.account.clone()).collect()
        };
        let listed = Listed {
            all: ids(&mut views.iter()),
            paper: ids(&mut views.iter().filter(|view| view.is_paper())),
        };
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) = Some(listed);
    }

    fn look<T>(&self, look: impl Fn(&Listed) -> T) -> Option<T> {
        let listed = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        listed.as_ref().map(look)
    }
}

/// False for an account that is not known as a paper account while only those
/// may get entries.
pub fn may_enter(ctx: &Ctx, account: &AccountId) -> bool {
    let is_paper = |listed: &Listed| listed.paper.contains(account);
    !ctx.paper_only || ctx.papers.look(is_paper).unwrap_or(false)
}

/// Reads the accounts when it must be known and is not known of all of these.
pub async fn learn_when_needed(
    ctx: &Ctx,
    accounts: &BTreeSet<&AccountId>,
) -> Result<(), CirrusError> {
    let has_all = |listed: &Listed| accounts.iter().all(|id| listed.all.contains(*id));
    if !ctx.paper_only || ctx.papers.look(has_all).unwrap_or(false) {
        return Ok(());
    }
    let cirrus = &ctx.cirrus;
    let views = with_login(ctx, |token| async move { cirrus.accounts(&token).await }).await?;
    ctx.papers.learn(&views);
    Ok(())
}
