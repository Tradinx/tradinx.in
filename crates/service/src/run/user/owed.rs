//! Exits that are owed without a new fill of the lead: after a stop, after a
//! login, and when a market opens.

use tradinx_core::{catch_up, plan_exit, AccountId, CatchUp, Exiting, SetupState, Step};

use super::super::hours::{is_open, Purpose};
use super::super::market::market_now;
use super::state::{Owed, UserLoop};
use crate::store::StoreError;

impl UserLoop {
    /// From now on it is asked for everything that is held, of one account or of
    /// all. An exit that fails is not asked for again until the next call.
    pub(super) async fn ask_what_is_owed(
        &mut self,
        account: Option<&AccountId>,
    ) -> Result<(), StoreError> {
        let (store, user) = (&self.ctx.store, &self.ctx.user);
        for setup in store.setups(user).await? {
            if setup.state == SetupState::Off {
                continue;
            }
            let Some(book) = store.book(user, &setup.id).await? else {
                continue;
            };
            let is_asked = |of: &AccountId| account.is_none_or(|account| account == of);
            let held = book.held.iter();
            let held = held.filter(|row| row.units != 0 && is_asked(&row.account));
            let rows = held.map(|row| (setup.id.clone(), row.account.clone(), row.key.clone()));
            self.owed.extend(rows);
        }
        Ok(())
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
        let is_closed = !is_open(market.as_ref(), Purpose::Exit, self.ctx.clock.now());
        is_closed || !self.is_logged_in(account)
    }

    /// False when it must be asked again later.
    async fn give_one(&mut self, (setup_id, account, key): &Owed) -> Result<bool, StoreError> {
        let (store, user, now) = (&self.ctx.store, &self.ctx.user, self.ctx.clock.now());
        let setup = store.setup(user, setup_id).await?;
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
