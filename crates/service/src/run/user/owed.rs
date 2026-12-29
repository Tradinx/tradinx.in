//! Exits that are owed without a new fill of the lead: after a stop, after a
//! login, and when a market opens.

use tradinx_core::{catch_up, plan_exit, AccountId, CatchUp, Exiting, SetupState, Step};

use super::super::calendar::is_open;
use super::super::hours::Purpose;
use super::super::market::market_now;
use super::state::{Owed, UserLoop};
use crate::store::StoreError;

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
    pub(super) async fn give_what_is_owed(&mut self) -> Result<(), StoreError> {
        for row in self.owed.clone() {
            if self.has_to_wait(&row) {
                continue;
            }
            match self.give_one(&row).await {
                Ok(true) => {
                    self.owed.remove(&row);
                }
                Ok(false) | Err(StoreError::Conflict) => {}
                Err(error @ StoreError::LeaseLost) => return Err(error),
                Err(error) => {
                    let (setup, account) = (&row.0, &row.1 .0);
                    tracing::error!(setup, account, %error, "it was not asked what is owed");
                }
            }
        }
        Ok(())
    }

    /// An exit that cannot be sent now would only fail.
    fn has_to_wait(&self, (_, account, key): &Owed) -> bool {
        let market = market_now(&self.ctx, &key.instrument);
        let is_closed = !is_open(&self.ctx, &key.instrument, market.as_ref(), Purpose::Exit);
        is_closed || !self.is_logged_in(account)
    }

    /// False when it must be asked again later.
    async fn give_one(&mut self, (setup_id, account, key): &Owed) -> Result<bool, StoreError> {
        let (store, user, now) = (&self.ctx.store, &self.ctx.user, self.ctx.clock.now());
        let setup = self.ctx.setup(setup_id).await?;
        let Some((setup, book)) = setup.zip(store.book(user, setup_id).await?) else {
            return Ok(true);
        };
        // Until it is worked out, nobody knows what it leaves for the next one.
        let is_own = |exit: &Exiting| exit.account == *account && exit.key == *key;
        if book.exiting.iter().any(is_own) {
            return Ok(false);
        }
        // Never the same twice: the version changes with every save, and the time
        // when a deleted setup comes back under its old name.
        let id = format!(
            "{setup_id}:{}:{}:{:?}:owed:{}:{}",
            account.0,
            key.instrument.0,
            key.product,
            book.version,
            now.timestamp_millis()
        );
        let (after, exit) = match catch_up(&book, &setup, account, key, &id, now) {
            CatchUp::Nothing => return Ok(true),
            CatchUp::Later => return Ok(false),
            CatchUp::Exit(exit) => *exit,
        };
        if plan_exit(&after, &exit).1 == 0 {
            return Ok(true);
        }
        let step = Step {
            book: after,
            fill: None,
            copies: vec![exit],
            late_price: None,
        };
        self.ctx.save_step(&setup, book.version, &step).await?;
        self.start(&step.copies);
        Ok(true)
    }
}
