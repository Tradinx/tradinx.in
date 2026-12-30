//! Exits that are owed without a new fill of the lead: after a stop, after a
//! login, and when a market opens.

use tradinx_core::{catch_up, plan_exit, AccountId, CatchUp, Copy, Exiting, SetupState, Step};

use super::super::calendar::is_open;
use super::super::hours::Purpose;
use super::super::market::market_now;
use super::super::Ctx;
use super::state::{Owed, UserLoop};
use crate::store::StoreError;

/// What became of the question whether an exit is owed.
pub(in crate::run) enum Given {
    /// It must be asked again.
    Later,
    /// With the exit that is saved and not started yet.
    Done(Option<Box<Copy>>),
}

impl UserLoop {
    /// From now on it is asked for everything that is held, of one account or of
    /// all. An exit that fails is not asked for again until the next call. What
    /// cannot be read now is asked again, and holds up nothing else.
    pub(super) async fn ask_what_is_owed(&mut self, account: Option<&AccountId>) {
        match self.ctx.store.found_setups(&self.ctx.user).await {
            Ok(setups) => {
                // Each of them is asked for until it can be read.
                for setup_id in setups
                    .unreadable
                    .iter()
                    .filter_map(|row| row.setup_id.as_ref())
                {
                    self.ask_in(setup_id, account).await;
                }
                for setup in setups
                    .rows
                    .iter()
                    .filter(|setup| setup.state != SetupState::Off)
                {
                    self.ask_in(&setup.id, account).await;
                }
            }
            Err(error) => {
                tracing::error!(%error, "it was not asked what is owed");
                self.not_asked.insert((None, account.cloned()));
            }
        }
    }

    async fn ask_in(&mut self, setup_id: &str, account: Option<&AccountId>) {
        let book = match self.ctx.store.book(&self.ctx.user, setup_id).await {
            Ok(book) => book,
            Err(error) => {
                tracing::error!(setup_id, %error, "it was not asked what is owed");
                let not_asked = (Some(setup_id.to_string()), account.cloned());
                self.not_asked.insert(not_asked);
                return;
            }
        };
        let is_asked = |of: &AccountId| account.is_none_or(|account| account == of);
        let held = book.into_iter().flat_map(|book| book.held);
        let held = held.filter(|row| row.units != 0 && is_asked(&row.account));
        let rows = held.map(|row| (setup_id.to_string(), row.account, row.key));
        self.owed.extend(rows);
    }

    pub(super) async fn ask_again(&mut self) {
        for (setup_id, account) in std::mem::take(&mut self.not_asked) {
            match setup_id {
                Some(setup_id) => self.ask_in(&setup_id, account.as_ref()).await,
                None => self.ask_what_is_owed(account.as_ref()).await,
            }
        }
    }

    /// Looks at each of them once. One that has to wait stays for the next look.
    /// The exits start together, because those that buy back go first.
    pub(super) async fn give_what_is_owed(&mut self) -> Result<(), StoreError> {
        let mut exits = Vec::new();
        for row in self.owed.clone() {
            if self.has_to_wait(&row) {
                continue;
            }
            match give(&self.ctx, &row, "owed").await {
                Ok(Given::Done(exit)) => {
                    self.owed.remove(&row);
                    exits.extend(exit.map(|exit| *exit));
                }
                Ok(Given::Later) | Err(StoreError::Conflict) => {}
                Err(error @ StoreError::LeaseLost) => return Err(error),
                Err(error) => {
                    let (setup, account) = (&row.0, &row.1 .0);
                    tracing::error!(setup, account, %error, "it was not asked what is owed");
                }
            }
        }
        self.start(&exits);
        Ok(())
    }

    /// An exit that cannot be sent now would only fail.
    fn has_to_wait(&self, (_, account, key): &Owed) -> bool {
        let market = market_now(&self.ctx, &key.instrument);
        let is_closed = !is_open(
            &self.ctx,
            account,
            &key.instrument,
            market.as_ref(),
            Purpose::Exit,
        );
        is_closed || !self.is_logged_in(account)
    }
}

/// Saves the exit for what is owed of this position. `name` says in its ID why it was
/// asked for.
pub(in crate::run) async fn give(
    ctx: &Ctx,
    (setup_id, account, key): &Owed,
    name: &str,
) -> Result<Given, StoreError> {
    let (store, user, now) = (&ctx.store, &ctx.user, ctx.clock.now());
    let setup = ctx.setup(setup_id).await?;
    let Some((setup, book)) = setup.zip(store.book(user, setup_id).await?) else {
        return Ok(Given::Done(None));
    };
    // Until it is worked out, nobody knows what it leaves for the next one.
    let is_own = |exit: &Exiting| exit.account == *account && exit.key == *key;
    if book.exiting.iter().any(is_own) {
        return Ok(Given::Later);
    }
    // Never the same twice: the version changes with every save, and the time
    // when a deleted setup comes back under its old name.
    let id = format!(
        "{setup_id}:{}:{}:{:?}:{name}:{}:{}",
        account.0,
        key.instrument.0,
        key.product,
        book.version,
        now.timestamp_millis()
    );
    let (after, exit) = match catch_up(&book, &setup, account, key, &id, now) {
        CatchUp::Nothing => return Ok(Given::Done(None)),
        CatchUp::Later => return Ok(Given::Later),
        CatchUp::Exit(exit) => *exit,
    };
    if plan_exit(&after, &exit).1 == 0 {
        return Ok(Given::Done(None));
    }
    let step = Step {
        book: after,
        fill: None,
        copies: vec![exit.clone()],
        late_price: None,
    };
    ctx.save_step(&setup, book.version, &step).await?;
    Ok(Given::Done(Some(Box::new(exit))))
}
