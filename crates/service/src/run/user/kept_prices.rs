//! Saves the last prices of what is held, so that a start on the next day still knows
//! from which price the loss of that day counts. It never writes a book: every exit
//! does, and one of the two would have to be done again.

use std::collections::BTreeSet;
use std::time::Duration;

use tradinx_core::{Held, InstrumentId};

use super::state::{Report, UserLoop};
use crate::prices::KeptPrice;

/// A service that dies loses the moves of this time at most.
const SAVE_EVERY: Duration = Duration::from_secs(60);

/// Lives in the task of one user.
#[derive(Default)]
pub struct Keeping {
    /// The steady time of the last try.
    tried_at: Option<Duration>,
    is_reading: bool,
    /// What is saved, as far as it is known.
    pub saved: Option<Vec<KeptPrice>>,
}

impl UserLoop {
    /// Once after a start, and again at the next look when it fails. Until then no
    /// row begins a new day with a price of today, and what is sold has no known
    /// loss. It goes on beside the loop, so no exit waits for it.
    pub(super) fn read_kept_prices(&mut self) {
        if self.ctx.quotes.has_saved() || self.daily.prices.is_reading {
            return;
        }
        self.daily.prices.is_reading = true;
        let ctx = self.ctx.clone();
        self.aside(Report::PricesRead(None), async move {
            match ctx.store.prices(&ctx.user).await {
                Ok(saved) => Report::PricesRead(Some(saved)),
                Err(error) => {
                    tracing::error!(%error, "the last prices were not read");
                    Report::PricesRead(None)
                }
            }
        });
    }

    pub(super) fn on_prices_read(&mut self, saved: Option<Vec<KeptPrice>>) {
        self.daily.prices.is_reading = false;
        if let Some(saved) = saved {
            self.ctx.quotes.take_saved(&saved);
            self.daily.prices.saved = Some(saved);
        }
    }

    /// Goes on beside the loop, so nothing waits for it. What was not saved is tried
    /// again a minute later.
    pub(super) fn keep_prices(&mut self) {
        self.ctx
            .quotes
            .are_current(&self.listed_contracts(), self.today());
        let now = self.ctx.clock.steady();
        let is_due = |at: Duration| now.saturating_sub(at) >= SAVE_EVERY;
        if !self.ctx.quotes.has_saved() || !self.daily.prices.tried_at.is_none_or(is_due) {
            return;
        }
        let prices = self.ctx.quotes.to_save(&self.held_contracts());
        if self.daily.prices.saved.as_ref() == Some(&prices) {
            return;
        }
        self.daily.prices.tried_at = Some(now);
        let ctx = self.ctx.clone();
        self.aside(Report::PricesKept(None), async move {
            match ctx.store.save_prices(&ctx.user, &prices).await {
                Ok(()) => Report::PricesKept(Some(prices)),
                Err(error) => {
                    tracing::error!(%error, "the last prices were not saved");
                    Report::PricesKept(None)
                }
            }
        });
    }

    /// Those that an account which is known now lists.
    fn listed_contracts(&self) -> BTreeSet<InstrumentId> {
        let books = self.daily.all_books();
        let rows = books.flat_map(|book| book.held.iter().chain(&book.by_hand));
        let is_listed = |row: &&Held| {
            let nets = self.ctx.known.nets(&row.account);
            nets.is_some_and(|nets| nets.contains_key(&row.key))
        };
        let listed = rows.filter(is_listed);
        listed.map(|row| row.key.instrument.clone()).collect()
    }

    fn held_contracts(&self) -> BTreeSet<InstrumentId> {
        let books = self.daily.all_books();
        let rows = books.flat_map(|book| book.held.iter().chain(&book.by_hand));
        let rows = rows.filter(|row| row.units != 0);
        rows.map(|row| row.key.instrument.clone()).collect()
    }
}
