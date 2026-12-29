//! Waiting for the database. It often starts at the same time as the service.

use std::time::Duration;

use tokio_util::sync::CancellationToken;

use super::ServeError;
use crate::config::Config;
use crate::store::{Store, StoreError};

const TRY_EVERY: Duration = Duration::from_secs(2);

/// Tries until it is there. None when `stop` was first.
pub async fn connect(
    config: &Config,
    stop: &CancellationToken,
) -> Result<Option<Store>, ServeError> {
    tokio::select! {
        () = stop.cancelled() => Ok(None),
        store = try_again(config) => store.map(Some),
    }
}

async fn try_again(config: &Config) -> Result<Store, ServeError> {
    let mut said = None;
    loop {
        match Store::connect(&config.mongodb_uri, &config.mongodb_db).await {
            Ok(store) => return Ok(store),
            Err(StoreError::BadAddress) => return Err(ServeError::DatabaseAddress),
            Err(error) => {
                if said.as_ref() != Some(&error) {
                    tracing::warn!(%error, "the service waits for the database");
                    said = Some(error);
                }
            }
        }
        tokio::time::sleep(TRY_EVERY).await;
    }
}
