use std::fmt;

use mongodb::error::{Error, ErrorKind, WriteFailure};
use tradinx_core::SetupError;

const RETRYABLE_WRITE_ERROR: &str = "RetryableWriteError";
/// Codes of MongoDB.
pub(super) const DUPLICATE_KEY: i32 = 11000;
pub(super) const NAMESPACE_EXISTS: i32 = 48;
const DOCUMENT_TOO_LARGE: i32 = 10334;

#[derive(Clone, Debug, PartialEq)]
pub enum StoreError {
    /// Something was changed since the caller read it. Read all of it again:
    /// the setup, the book and the copy.
    Conflict,
    /// The lead's orders that the book began with are older than fills that are
    /// saved already. Read the orders again and begin a new book.
    OldOrders,
    /// The book, or another part, does not fit in one MongoDB document.
    TooLarge,
    /// This process may no longer write.
    LeaseLost,
    NotFound,
    /// There is a setup with this ID already.
    Exists,
    /// A setup must be off before it is deleted or gets another lead.
    NotOff,
    /// A setup gets another lead only when nothing that it has copied is open,
    /// and is not deleted before unless the user knows. Nobody would exit it any
    /// more.
    HoldsCopied,
    /// A setup is only turned on with a new book of its lead.
    NotBegun,
    /// The book is about the orders of another lead. A new setup needs another
    /// ID then.
    OtherLead,
    /// The setup names another user than the one who saves it.
    OtherUser,
    AccountInUse,
    Invalid(SetupError),
    BadAddress,
    /// MongoDB did not answer in time. A write may or may not have been saved,
    /// so read again before the next step.
    Unavailable,
    /// MongoDB refused the call. Holds the error code or kind, never contents.
    Database(String),
}

impl fmt::Display for StoreError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StoreError::Conflict => write!(f, "The saved state has changed in the meantime."),
            StoreError::OldOrders => write!(f, "The list of the lead's orders is too old."),
            StoreError::TooLarge => write!(f, "There is too much to save in one piece."),
            StoreError::LeaseLost => write!(f, "Another copy of the service is in charge."),
            StoreError::NotFound => write!(f, "It does not exist."),
            StoreError::Exists => write!(f, "It exists already."),
            StoreError::NotOff => write!(f, "Turn the setup off first."),
            StoreError::HoldsCopied => {
                write!(f, "Exit what is copied first, or choose \"Done\" for it.")
            }
            StoreError::NotBegun => write!(f, "The setup has no new book to begin with."),
            StoreError::OtherLead => write!(f, "The saved state is about another lead."),
            StoreError::OtherUser => write!(f, "The setup belongs to another user."),
            StoreError::AccountInUse => write!(f, "An account is already used in another setup."),
            StoreError::Invalid(error) => error.fmt(f),
            StoreError::BadAddress => write!(f, "The MongoDB address is not valid."),
            StoreError::Unavailable => write!(f, "The database did not answer in time."),
            StoreError::Database(reason) => write!(f, "The database refused: {reason}."),
        }
    }
}

impl std::error::Error for StoreError {}

/// The driver's text is dropped, because it can hold addresses and contents.
impl From<Error> for StoreError {
    fn from(error: Error) -> Self {
        if error.contains_label(RETRYABLE_WRITE_ERROR) {
            return StoreError::Unavailable;
        }
        let reason = match (&*error.kind, code(&error)) {
            (ErrorKind::Write(WriteFailure::WriteConcernError(_)), _) => {
                return StoreError::Unavailable
            }
            (_, Some(DOCUMENT_TOO_LARGE)) => return StoreError::TooLarge,
            (_, Some(code)) => format!("error {code}"),
            (ErrorKind::Bson(_), _) => "a document cannot be read or written".to_string(),
            (ErrorKind::Authentication { .. }, _) => "login failed".to_string(),
            (ErrorKind::InvalidTlsConfig { .. }, _) => "bad TLS settings".to_string(),
            (ErrorKind::InvalidArgument { .. }, _) => "bad argument".to_string(),
            _ => return StoreError::Unavailable,
        };
        StoreError::Database(reason)
    }
}

/// The code MongoDB gave, if it answered at all.
pub(super) fn code(error: &Error) -> Option<i32> {
    match &*error.kind {
        ErrorKind::Command(error) => Some(error.code),
        ErrorKind::Write(WriteFailure::WriteError(error)) => Some(error.code),
        ErrorKind::InsertMany(error) => {
            let first = error
                .write_errors
                .as_ref()
                .and_then(|errors| errors.first());
            first.map(|error| error.code)
        }
        _ => None,
    }
}
