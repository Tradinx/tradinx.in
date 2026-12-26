/// The refusals after which the same request can succeed a little later.
pub const RETRYABLE: [&str; 7] = [
    "rate_limited",
    "stale_quote",
    "service_unavailable",
    "unavailable",
    "exit_already_working",
    "trigger_busy",
    "request_in_progress",
];

/// The same for one slice of an answer: its reason.
pub const RETRYABLE_SLICES: [&str; 3] = ["rate_limited", "stale_quote", "static_ip_unavailable"];

/// The refusals that end when the user logs in to the broker again.
pub const LOGIN_NEEDED: [&str; 1] = ["broker_login_required"];
/// The same for a slice.
pub const NO_SESSION: &str = "no_session";

/// Why a call did not succeed. No variant holds a token or a request.
#[derive(Debug, thiserror::Error)]
pub enum CirrusError {
    /// Cirrus or the broker said no, and this request did nothing. With
    /// `request_in_progress` and `idempotency_key_reused` an earlier request
    /// with the same key may have placed the order.
    #[error("refused ({status} {code}): {message}")]
    Refused {
        status: u16,
        code: String,
        /// Shown to the user.
        message: String,
        reason: Option<String>,
        retry_after_ms: Option<u64>,
    },
    /// No usable answer: an order or a cancel may or may not have happened.
    /// Look before sending anything again.
    #[error("no answer: {0}")]
    NoAnswer(String),
    /// No connection was made, so nothing was sent.
    #[error("not sent: {0}")]
    NotSent(String),
    #[error("the access token was not accepted")]
    Unauthorized,
    /// The request is one the client does not send.
    #[error("invalid request: {0}")]
    Invalid(String),
}

impl CirrusError {
    /// True when the same call, with the same idempotency key, may be made
    /// again.
    pub fn is_retryable(&self) -> bool {
        match self {
            CirrusError::Refused { code, .. } => RETRYABLE.contains(&code.as_str()),
            CirrusError::NotSent(_) => true,
            CirrusError::NoAnswer(_) | CirrusError::Unauthorized | CirrusError::Invalid(_) => false,
        }
    }
}
