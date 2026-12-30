//! What instruments and users are called. Copying never asks for it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::TimeDelta;
use futures_util::future::join_all;
use tokio::sync::Semaphore;
use tradinx_cirrus::Cirrus;
use tradinx_core::InstrumentId;

use super::remembered::Remembered;
use crate::clock::Clock;
use crate::control::Desk;
use crate::tokens::Tokens;

/// A number is used again for a new contract some time after the old one is over.
const NAMES_LAST: TimeDelta = TimeDelta::days(1);
/// So many questions at the same time, so that copying never waits behind them.
const AT_ONCE: usize = 2;

#[derive(Clone, Debug, PartialEq)]
pub struct Label {
    pub name: String,
    /// None for what cannot be traded.
    pub lot_size: Option<i64>,
}

pub struct Labels {
    cirrus: Cirrus,
    tokens: Tokens,
    clock: Clock,
    turns: Arc<Semaphore>,
    instruments: Remembered<InstrumentId, Label>,
    emails: Remembered<String, String>,
}

/// Those that are known of what an answer names.
#[derive(Default)]
pub struct Known(BTreeMap<InstrumentId, Label>);

impl Known {
    /// The number when nobody knows the name.
    pub fn name<'a>(&'a self, instrument: &'a InstrumentId) -> &'a str {
        let label = self.0.get(instrument);
        label.map_or(&instrument.0, |label| &label.name)
    }

    pub fn all(&self) -> impl Iterator<Item = (&InstrumentId, &str)> {
        let all = self.0.iter();
        all.map(|(instrument, label)| (instrument, label.name.as_str()))
    }

    pub fn lot_size(&self, instrument: &InstrumentId) -> Option<i64> {
        self.0.get(instrument)?.lot_size
    }
}

impl Labels {
    pub fn new(desk: &Desk) -> Labels {
        Labels {
            cirrus: desk.cirrus.clone(),
            tokens: desk.tokens.clone(),
            clock: desk.clock.clone(),
            turns: Arc::new(Semaphore::new(AT_ONCE)),
            instruments: Remembered::new(NAMES_LAST),
            emails: Remembered::new(NAMES_LAST),
        }
    }

    pub async fn of(&self, user: &str, instruments: BTreeSet<InstrumentId>) -> Known {
        let asked = instruments.into_iter().map(|instrument| async move {
            let label = self.label(user, &instrument).await?;
            Some((instrument, label))
        });
        // All of them wait at the same time, so together no longer than one.
        Known(join_all(asked).await.into_iter().flatten().collect())
    }

    async fn label(&self, user: &str, instrument: &InstrumentId) -> Option<Label> {
        let (cirrus, tokens) = (self.cirrus.clone(), self.tokens.clone());
        let (turns, user) = (self.turns.clone(), user.to_string());
        let asked = instrument.clone();
        let ask = || async move {
            let _turn = turns.acquire().await.ok()?;
            let token = tokens.get(&user).await.ok()?;
            let row = cirrus.instrument(&token, &asked).await;
            let row = row.inspect_err(|error| {
                tracing::debug!(instrument = asked.0, %error, "a name is not known");
            });
            let row = row.ok()?;
            Some(Label {
                name: row.tradingsymbol,
                lot_size: Some(row.lot_size).filter(|size| *size > 0),
            })
        };
        let now = self.clock.now();
        self.instruments.get(instrument.clone(), now, ask).await
    }

    pub async fn email(&self, user: &str) -> Option<String> {
        let (cirrus, tokens) = (self.cirrus.clone(), self.tokens.clone());
        let own = user.to_string();
        let ask = || async move {
            let token = tokens.get(&own).await.ok()?;
            cirrus.profile(&token).await.ok()?.email
        };
        self.emails
            .get(user.to_string(), self.clock.now(), ask)
            .await
    }
}
