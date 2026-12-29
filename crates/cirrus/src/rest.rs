use chrono::NaiveDate;
use reqwest::Method;
use rust_decimal::Decimal;
use serde::de::DeserializeOwned;
use tradinx_core::{AccountId, InstrumentId, Secret};
use url::Url;

use crate::error::CirrusError;
use crate::results::{cancel_outcome, check_exit, complete};
use crate::transport::{send, Call};
use crate::wire::{
    exit_body, place_body, AccountList, AccountPositions, AccountView, CalendarEvent, CalendarPage,
    EntryOrder, ExitOrder, ExitResult, InstrumentRow, OrderBooks, OrderData, Placed, PositionBooks,
    Profile, Refreshing, SliceResult, HOLIDAY, SPECIAL_SESSION,
};

/// The most that a page can have. Two months hold far fewer holidays.
const MOST_EVENTS: &str = "500";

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

    /// Says whose token it is.
    pub async fn profile(&self, token: &Secret) -> Result<Profile, CirrusError> {
        let url = self.url(&["v1", "user", "profile"])?;
        self.get(token, url).await
    }

    pub async fn accounts(&self, token: &Secret) -> Result<Vec<AccountView>, CirrusError> {
        let list: AccountList = self.get(token, self.url(&["v1", "accounts"])?).await?;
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

    /// The holidays and special sessions from the first of these days to the
    /// last.
    pub async fn calendar(
        &self,
        token: &Secret,
        (from, to): (NaiveDate, NaiveDate),
    ) -> Result<Vec<CalendarEvent>, CirrusError> {
        let mut url = self.url(&["v2", "market", "calendar"])?;
        url.query_pairs_mut()
            .append_pair("types", &format!("{HOLIDAY},{SPECIAL_SESSION}"))
            .append_pair("from", &from.to_string())
            .append_pair("to", &to.to_string())
            .append_pair("limit", MOST_EVENTS);
        let page: CalendarPage = self.get(token, url).await?;
        Ok(page.events)
    }

    /// One result per slice: each status must be looked at. There is at least
    /// one for every order and account; where Cirrus gave none it is
    /// `Unknown`.
    pub async fn place(
        &self,
        token: &Secret,
        key: &str,
        orders: &[EntryOrder],
    ) -> Result<Vec<SliceResult>, CirrusError> {
        orders.iter().try_for_each(check_entry)?;
        let url = self.url(&["v1", "orders"])?;
        let placed: Placed = self.post(token, key, url, place_body(orders)).await?;
        complete(orders, placed.results)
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
        check_exit(self.post(token, key, url, exit_body(exit)).await?)
    }

    /// Finds an order of today by broker ID, order tag or client tag. None
    /// means the account's order book does not have it now. It is no proof
    /// that nothing was placed: an order can show up later.
    pub async fn order(
        &self,
        token: &Secret,
        account: &AccountId,
        id: &str,
    ) -> Result<Option<OrderData>, CirrusError> {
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

    /// Today's orders of an account. None when Cirrus does not know them, for
    /// example because the login of the broker is over. That is no empty list.
    pub async fn orders(
        &self,
        token: &Secret,
        account: &AccountId,
    ) -> Result<Option<Vec<OrderData>>, CirrusError> {
        let mut url = self.url(&["v1", "portfolio", "orders"])?;
        url.query_pairs_mut().append_pair("account", &account.0);
        let books: OrderBooks = self.get(token, url).await?;
        let mut known = books.accounts.into_iter();
        let own = known.find(|book| book.account == *account);
        Ok(own.map(|book| book.data))
    }

    /// The positions of an account with the time they were read, which the feed
    /// does not tell. None when Cirrus does not know them.
    pub async fn positions(
        &self,
        token: &Secret,
        account: &AccountId,
    ) -> Result<Option<AccountPositions>, CirrusError> {
        let mut url = self.url(&["v1", "portfolio", "positions"])?;
        url.query_pairs_mut().append_pair("account", &account.0);
        let books: PositionBooks = self.get(token, url).await?;
        let mut known = books.accounts.into_iter();
        Ok(known.find(|book| book.account == *account))
    }

    /// Asks Cirrus to read the positions of an account from the broker again.
    /// The new ones come on the feed a few seconds later.
    pub async fn refresh(&self, token: &Secret, account: &AccountId) -> Result<(), CirrusError> {
        let mut url = self.url(&["v1", "portfolio", "refresh"])?;
        url.query_pairs_mut().append_pair("account", &account.0);
        let call = Call {
            method: Method::POST,
            url,
            token,
            key: None,
            body: None,
        };
        let Refreshing { requested } = send(&self.http, call).await?;
        match requested {
            0 => Err(CirrusError::NoAnswer("no account is read again".into())),
            _ => Ok(()),
        }
    }

    /// `units` are those still open, which some brokers need. `Ok` means the
    /// broker took the cancel of every part of the order.
    pub async fn cancel(
        &self,
        token: &Secret,
        account: &AccountId,
        instrument: &InstrumentId,
        order_id: &str,
        units: i64,
    ) -> Result<(), CirrusError> {
        check_order_id(order_id)?;
        if units <= 0 {
            return Err(invalid("the open units must be above 0"));
        }
        let mut url = self.url(&["v1", "orders", order_id])?;
        url.query_pairs_mut()
            .append_pair("account", &account.0)
            .append_pair("instrument_token", &instrument.0)
            .append_pair("quantity", &units.to_string());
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
