//! On which market an instrument is. Cirrus is asked once per instrument, and
//! everybody who needs it at the same time waits for the same answer.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::OnceCell;
use tradinx_cirrus::CirrusError;
use tradinx_core::InstrumentId;

use super::hours::{is_open, Market, Purpose};
use super::login::with_login;
use super::Ctx;

const MOST_LOOKUPS: u32 = 3;

type Cell = Arc<OnceCell<Market>>;

/// Kept in memory only. An instrument never changes its market.
#[derive(Default)]
pub struct Markets(Mutex<BTreeMap<InstrumentId, Cell>>);

impl Markets {
    fn cell(&self, instrument: &InstrumentId) -> Cell {
        let mut cells = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        cells.entry(instrument.clone()).or_default().clone()
    }
}

/// None when Cirrus does not say it. This can take long, so call it before the
/// clock is read.
pub async fn market_of(ctx: &Ctx, instrument: &InstrumentId) -> Option<Market> {
    let cell = ctx.markets.cell(instrument);
    for number in 1..=MOST_LOOKUPS {
        let found = cell.get_or_try_init(|| look_up(ctx, instrument)).await;
        match found {
            Ok(market) => return Some(market.clone()),
            Err(error) => {
                tracing::warn!(instrument = instrument.0, %error, "a market is not known");
            }
        }
        // While every market is open it does not matter which one it is.
        if number == MOST_LOOKUPS || is_open(None, Purpose::Entry, ctx.clock.now()) {
            break;
        }
        ctx.clock.pause(ctx.timings.retry_wait).await;
    }
    None
}

async fn look_up(ctx: &Ctx, instrument: &InstrumentId) -> Result<Market, CirrusError> {
    let cirrus = &ctx.cirrus;
    let call = |token| async move { cirrus.instrument(&token, instrument).await };
    with_login(ctx, call).await.map(Market::from)
}
