use reqwest::Method;
use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use tradinx_core::{AccountId, InstrumentId, Secret};
use url::Url;

use crate::error::CirrusError;
use crate::transport::{send, Call};
use crate::wire::{
    exit_body, place_body, AccountView, AmendResult, EntryOrder, ExitOrder, ExitResult,
    InstrumentRow, OrderView, SliceResult, SliceStatus,
};

/// The API of one Cirrus address. It holds no token: each call gets one.
#[derive(Clone, Debug)]
pub struct Cirrus {
    base: Url,
    http: reqwest::Client,
}

fn invalid(why: &str) -> CirrusError {
    CirrusError::Invalid(why.into())
}

/// An order ID, order tag or client tag. Dots alone would change the path.
fn check_order_id(id: &str) -> Result<(), CirrusError> {
    let allowed = |c: char| c.is_ascii_alphanumeric() || "-_.:".contains(c);
    if (1..=64).contains(&id.len()) && id.chars().all(allowed) && id != "." && id != ".." {
        Ok(())
    } else {
        Err(invalid("not an order id"))
    }
}

/// A limit of 0 is sent on as a market order, so it is never sent.
fn check_entry(order: &EntryOrder) -> Result<(), CirrusError> {
    if order.price <= Decimal::ZERO {
        return Err(invalid("the price must be above 0"));
    }
    if order.quantity <= 0 {
        return Err(invalid("the quantity must be above 0"));
    }
    Ok(())
}

/// A cancel that the broker did not take is not a success.
fn cancel_outcome(result: AmendResult) -> Result<(), CirrusError> {
    let parts = result
        .split_orders
        .iter()
        .map(|p| (p.status, &p.message, &p.reason));
    let all: Vec<_> = std::iter::once((result.status, &result.message, &result.reason))
        .chain(parts)
        .collect();
    let text = |message: &Option<String>| message.clone().unwrap_or_default();
    // Unknown first: with one part unknown, nothing is settled.
    if let Some((_, message, _)) = all.iter().find(|p| p.0 == SliceStatus::Unknown) {
        return Err(CirrusError::NoAnswer(format!(
            "the broker may or may not have cancelled: {}",
            text(message)
        )));
    }
    match all.iter().find(|p| p.0 == SliceStatus::Rejected) {
        Some((_, message, reason)) => Err(CirrusError::Refused {
            status: 200,
            code: (*reason).clone().unwrap_or_else(|| "rejected".into()),
            message: text(message),
            reason: (*reason).clone(),
            retry_after_ms: result.retry_after_ms,
        }),
        None => Ok(()),
    }
}

impl Cirrus {
    /// `http` should come from `http_client`.
    pub fn new(base: Url, http: reqwest::Client) -> Self {
        Cirrus { base, http }
    }

    fn url(&self, parts: &[&str]) -> Result<Url, CirrusError> {
        let mut url = self.base.clone();
        url.path_segments_mut()
            .map_err(|()| invalid("not a base address"))?
            .pop_if_empty()
            .extend(parts);
        Ok(url)
    }

    async fn get<T: DeserializeOwned>(&self, token: &Secret, url: Url) -> Result<T, CirrusError> {
        let call = Call {
            method: Method::GET,
            url,
            token,
            key: None,
            body: None,
        };
        send(&self.http, call).await
    }

    async fn post<T: DeserializeOwned>(
        &self,
        token: &Secret,
        key: &str,
        url: Url,
        body: serde_json::Result<String>,
    ) -> Result<T, CirrusError> {
        let call = Call {
            method: Method::POST,
            url,
            token,
            key: Some(key),
            body: Some(body.map_err(|e| CirrusError::Invalid(e.to_string()))?),
        };
        send(&self.http, call).await
    }

    pub async fn accounts(&self, token: &Secret) -> Result<Vec<AccountView>, CirrusError> {
        #[derive(Deserialize)]
        struct List {
            items: Vec<AccountView>,
        }
        let list: List = self.get(token, self.url(&["v1", "accounts"])?).await?;
        Ok(list.items)
    }

    pub async fn instrument(
        &self,
        token: &Secret,
        id: &InstrumentId,
    ) -> Result<InstrumentRow, CirrusError> {
        if matches!(id.0.as_str(), "" | "." | "..") {
            return Err(invalid("not an instrument id"));
        }
        let url = self.url(&["v1", "instruments", &id.0])?;
        self.get(token, url).await
    }

    /// One result per slice: each status must be looked at.
    pub async fn place(
        &self,
        token: &Secret,
        key: &str,
        orders: &[EntryOrder],
    ) -> Result<Vec<SliceResult>, CirrusError> {
        #[derive(Deserialize)]
        struct Placed {
            results: Vec<SliceResult>,
        }
        orders.iter().try_for_each(check_entry)?;
        let url = self.url(&["v1", "orders"])?;
        let placed: Placed = self.post(token, key, url, place_body(orders)).await?;
        Ok(placed.results)
    }

    /// Each slice status in the result must be looked at.
    pub async fn exit(
        &self,
        token: &Secret,
        key: &str,
        exit: &ExitOrder,
    ) -> Result<ExitResult, CirrusError> {
        if exit.quantity <= 0 {
            return Err(invalid("the quantity must be above 0"));
        }
        let url = self.url(&["v1", "positions", "exit"])?;
        self.post(token, key, url, exit_body(exit)).await
    }

    /// Finds an order of today by broker ID, order tag or client tag. None
    /// means the account's order book does not have it now.
    pub async fn order(
        &self,
        token: &Secret,
        account: &AccountId,
        id: &str,
    ) -> Result<Option<OrderView>, CirrusError> {
        check_order_id(id)?;
        let mut url = self.url(&["v1", "orders", id])?;
        url.query_pairs_mut().append_pair("account", &account.0);
        match self.get(token, url).await {
            Ok(order) => Ok(Some(order)),
            Err(CirrusError::Refused {
                status: 404, code, ..
            }) if code == "order_not_found" => Ok(None),
            Err(error) => Err(error),
        }
    }

    pub async fn cancel(
        &self,
        token: &Secret,
        account: &AccountId,
        instrument: &InstrumentId,
        order_id: &str,
    ) -> Result<(), CirrusError> {
        check_order_id(order_id)?;
        let mut url = self.url(&["v1", "orders", order_id])?;
        url.query_pairs_mut()
            .append_pair("account", &account.0)
            .append_pair("instrument_token", &instrument.0);
        let call = Call {
            method: Method::DELETE,
            url,
            token,
            key: None,
            body: None,
        };
        cancel_outcome(send(&self.http, call).await?)
    }
}
