//! The names and values of the API. Unknown fields are ignored and unknown enum
//! values are read as `Other` or `Unknown`, as the API may add both.

use chrono::{DateTime, Utc};
use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use tradinx_core::{AccountId, InstrumentId, OrderState, Product, Side};

use crate::number;

/// A limit order to open a position, placed in each of `accounts`.
#[derive(Clone, Debug, PartialEq)]
pub struct EntryOrder {
    pub instrument_token: InstrumentId,
    pub side: Side,
    pub product: Product,
    /// Units, not lots.
    pub quantity: i64,
    pub price: Decimal,
    pub accounts: Vec<AccountId>,
    pub client_tag: Option<String>,
}

/// An exit of part or all of one position. The quantity is always sent: without
/// it Cirrus would close the whole position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExitOrder {
    pub account: AccountId,
    pub instrument_token: InstrumentId,
    pub product: Product,
    /// Units, not lots.
    pub quantity: i64,
}

fn side_name(side: Side) -> &'static str {
    match side {
        Side::Buy => "BUY",
        Side::Sell => "SELL",
    }
}

fn product_name(product: Product) -> &'static str {
    match product {
        Product::Mis => "MIS",
        Product::Carryforward => "CARRYFORWARD",
        Product::Delivery => "DELIVERY",
        Product::Mtf => "MTF",
    }
}

/// The body of `POST /v1/orders`.
pub fn place_body(orders: &[EntryOrder]) -> serde_json::Result<String> {
    #[derive(Serialize)]
    struct Order<'a> {
        instrument_token: &'a InstrumentId,
        side: &'static str,
        order_type: &'static str,
        product: &'static str,
        quantity: i64,
        #[serde(with = "number")]
        price: Decimal,
        accounts: &'a [AccountId],
        #[serde(skip_serializing_if = "Option::is_none")]
        client_tag: Option<&'a str>,
    }
    #[derive(Serialize)]
    struct Body<'a> {
        orders: Vec<Order<'a>>,
    }
    let orders = orders.iter().map(|order| Order {
        instrument_token: &order.instrument_token,
        side: side_name(order.side),
        order_type: "LIMIT",
        product: product_name(order.product),
        quantity: order.quantity,
        price: order.price,
        accounts: &order.accounts,
        client_tag: order.client_tag.as_deref(),
    });
    serde_json::to_string(&Body {
        orders: orders.collect(),
    })
}

/// The body of `POST /v1/positions/exit`.
pub fn exit_body(exit: &ExitOrder) -> serde_json::Result<String> {
    #[derive(Serialize)]
    struct Body<'a> {
        account: &'a AccountId,
        instrument_token: &'a InstrumentId,
        product: &'static str,
        market_protection: bool,
        quantity: i64,
    }
    serde_json::to_string(&Body {
        account: &exit.account,
        instrument_token: &exit.instrument_token,
        product: product_name(exit.product),
        market_protection: true,
        quantity: exit.quantity,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum OrderSide {
    Buy,
    Sell,
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum ProductCode {
    Mis,
    Carryforward,
    Delivery,
    Mtf,
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountReadiness {
    Ready,
    LoginRequired,
    SetupIncomplete,
    Unsupported,
    #[serde(other)]
    Other,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountUpdates {
    Stream,
    Postback,
    Polling,
    #[serde(other)]
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MissingField {
    pub field: String,
    pub label: String,
    pub required: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountView {
    pub account: AccountId,
    pub broker: String,
    pub broker_name: Option<String>,
    /// The user's own label.
    pub tag: Option<String>,
    pub supported: bool,
    pub status: AccountReadiness,
    pub missing: Vec<MissingField>,
    pub updates: Option<AccountUpdates>,
    pub warnings: Vec<String>,
}

impl AccountView {
    /// A lead must tell of its orders at once, so polling is not enough.
    pub fn can_lead(&self) -> bool {
        self.supported
            && self.status == AccountReadiness::Ready
            && matches!(
                self.updates,
                Some(AccountUpdates::Stream | AccountUpdates::Postback)
            )
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct InstrumentRow {
    pub instrument_token: InstrumentId,
    pub tradingsymbol: String,
    pub exchange: String,
    /// The instrument type, for example `EQUITY` or `OPTIDX`.
    pub instrument: Option<String>,
    pub underlying_symbol: Option<String>,
    /// `YYYY-MM-DD`
    pub expiry: Option<String>,
    /// 0 for an index, which cannot be traded.
    pub lot_size: i64,
    #[serde(with = "number::option")]
    pub tick_size: Option<Decimal>,
    pub freeze_qty: Option<i64>,
}

/// What became of one slice. A status we do not know is `Unknown`, so it is
/// never sent again blindly.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SliceStatus {
    Accepted,
    Rejected,
    #[serde(other)]
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SliceResult {
    /// The index of the order in the request.
    pub order_index: usize,
    pub account: AccountId,
    pub instrument_token: InstrumentId,
    pub order_tag: Option<String>,
    pub quantity: i64,
    pub status: SliceStatus,
    pub order_id: Option<String>,
    pub message: Option<String>,
    #[serde(with = "number")]
    pub price: Decimal,
    pub reason: Option<String>,
    pub retry_after_ms: Option<u64>,
    pub client_tag: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ExitResult {
    pub account: AccountId,
    pub instrument_token: InstrumentId,
    pub product: ProductCode,
    /// Open at the broker before this exit: positive long, negative short.
    pub net_qty: i64,
    pub working_exit_qty: i64,
    /// What this exit sent.
    pub exit_qty: i64,
    pub side: OrderSide,
    /// Stops and targets that could not be removed and may still fire.
    pub protection_errors: Vec<String>,
    pub results: Vec<SliceResult>,
}

/// `data` of the account list.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AccountList {
    pub items: Vec<AccountView>,
}

/// `data` of a placement.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Placed {
    pub results: Vec<SliceResult>,
}

/// `error` of an answer that is not a success.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    pub reason: Option<String>,
    pub retry_after_ms: Option<u64>,
}

/// The name of an order state on the wire.
pub fn state_name(state: OrderState) -> &'static str {
    match state {
        OrderState::Submitted => "SUBMITTED",
        OrderState::Open => "OPEN",
        OrderState::TriggerPending => "TRIGGER_PENDING",
        OrderState::PartiallyFilled => "PARTIALLY_FILLED",
        OrderState::Filled => "FILLED",
        OrderState::Cancelled => "CANCELLED",
        OrderState::Rejected => "REJECTED",
        OrderState::Expired => "EXPIRED",
        OrderState::Unknown => "UNKNOWN",
    }
}

fn write_state<S: Serializer>(state: &OrderState, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(state_name(*state))
}

/// A state we do not know is `Unknown`, which is never final.
fn read_state<'de, D: Deserializer<'de>>(deserializer: D) -> Result<OrderState, D::Error> {
    use OrderState as S;
    let text = String::deserialize(deserializer)?;
    let known = [
        S::Submitted,
        S::Open,
        S::TriggerPending,
        S::PartiallyFilled,
        S::Filled,
        S::Cancelled,
        S::Rejected,
        S::Expired,
    ];
    Ok(known
        .into_iter()
        .find(|state| state_name(*state) == text)
        .unwrap_or(S::Unknown))
}

/// One order of today's order book.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OrderView {
    pub order_tag: String,
    /// None until the broker has acknowledged the order.
    pub order_id: Option<String>,
    pub client_tag: Option<String>,
    pub account: AccountId,
    pub instrument_token: InstrumentId,
    pub side: OrderSide,
    pub product: ProductCode,
    pub quantity: i64,
    #[serde(with = "number")]
    pub price: Decimal,
    #[serde(serialize_with = "write_state", deserialize_with = "read_state")]
    pub state: OrderState,
    pub filled_qty: i64,
    #[serde(default, with = "number::option")]
    pub average_price: Option<Decimal>,
    pub status_message: Option<String>,
    pub created_at: DateTime<Utc>,
}

/// The broker's answer to a cancel.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AmendResult {
    pub status: SliceStatus,
    pub message: Option<String>,
    pub reason: Option<String>,
    pub retry_after_ms: Option<u64>,
    /// Filled when the broker had split the order into several.
    #[serde(default)]
    pub split_orders: Vec<PartResult>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PartResult {
    pub status: SliceStatus,
    pub message: Option<String>,
    pub reason: Option<String>,
}

/// `data` of the profile: the user of a token.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    /// Never changes, unlike the email address.
    pub username: String,
}

/// Where a user logs in and where tokens are given out.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ServerMetadata {
    pub issuer: String,
    pub authorization_endpoint: String,
    pub token_endpoint: String,
}

/// A new pair of tokens. No `Debug`, because it holds them as plain texts.
#[derive(Serialize, Deserialize)]
pub struct TokenAnswer {
    pub access_token: String,
    pub refresh_token: String,
    /// A number of seconds. A pair works only once, so it is not thrown away
    /// when this or the scope is something else.
    #[serde(default)]
    pub expires_in: Value,
    /// Separated by spaces.
    #[serde(default)]
    pub scope: Value,
}

/// A refusal of the token address. Its description may repeat a token, so it is
/// not read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TokenRefusal {
    pub error: String,
}

/// The fields that turn a code into tokens.
pub fn code_grant<'a>(
    code: &'a str,
    redirect_uri: &'a str,
    verifier: &'a str,
) -> [(&'static str, &'a str); 4] {
    [
        ("grant_type", "authorization_code"),
        ("code", code),
        ("redirect_uri", redirect_uri),
        ("code_verifier", verifier),
    ]
}

/// The fields that turn a refresh token into a new pair.
pub fn refresh_grant(refresh_token: &str) -> [(&'static str, &str); 2] {
    [
        ("grant_type", "refresh_token"),
        ("refresh_token", refresh_token),
    ]
}

/// The fields that say which app asks.
pub fn app_fields<'a>(client_id: &'a str, client_secret: &'a str) -> [(&'static str, &'a str); 2] {
    [("client_id", client_id), ("client_secret", client_secret)]
}
