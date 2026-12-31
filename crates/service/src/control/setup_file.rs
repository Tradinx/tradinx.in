//! A setup as the user writes it down, in JSON.
//!
//! Every mistake names its field. What is left out of a follower has its
//! starting value, which for a limit is none, also when the setup exists already.

use std::collections::BTreeSet;
use std::fmt;

use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer};
use tradinx_core::{
    validate, AccountId, Follower, Product, Segment, Setup, SetupError, SetupState, Size,
};

/// So that an ID is easy to write in a command.
const LONGEST_ID: usize = 40;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileError {
    /// For example `followers[0].max_lots`. None when it is about no single field.
    pub field: Option<String>,
    pub text: String,
}

impl FileError {
    fn at(field: impl Into<String>, text: impl ToString) -> FileError {
        FileError {
            field: Some(field.into()),
            text: text.to_string(),
        }
    }
}

impl fmt::Display for FileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.field {
            Some(field) => write!(f, "{field}: {}", self.text),
            None => f.write_str(&self.text),
        }
    }
}

impl std::error::Error for FileError {}

/// What the user wrote, before it is checked. The site fills one too, so that both
/// are checked in the same way.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct File {
    pub id: String,
    pub lead: String,
    pub followers: Vec<Row>,
    /// None: each order of the lead is copied on its own.
    #[serde(default)]
    pub combine_ms: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Row {
    pub account: String,
    pub multiplier: Option<Decimal>,
    pub fixed_lots: Option<u32>,
    pub segments: Option<Vec<SegmentName>>,
    pub products: Option<Vec<ProductName>>,
    /// `null` means no limit. The same for the next three.
    #[serde(default, deserialize_with = "given")]
    pub max_lots: Option<Option<u32>>,
    #[serde(default, deserialize_with = "given")]
    pub daily_loss: Option<Option<Decimal>>,
    #[serde(default, deserialize_with = "given")]
    pub max_delay_secs: Option<Option<u32>>,
    #[serde(default, deserialize_with = "given")]
    pub max_gap_pct: Option<Option<Decimal>>,
}

/// Tells a `null` from a field that was left out.
fn given<'de, D, T>(from: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::deserialize(from).map(Some)
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SegmentName {
    IntradayStocks,
    Futures,
    Options,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ProductName {
    Mis,
    Carryforward,
    Delivery,
    Mtf,
}

/// Checks all that the store checks. `others` are the other setups of the user;
/// the saved copy of this one may be among them.
pub fn read(user: &str, text: &str, others: &[Setup]) -> Result<Setup, FileError> {
    check(user, parse(text)?, others)
}

/// The same for what was read elsewhere.
pub(crate) fn check(user: &str, file: File, others: &[Setup]) -> Result<Setup, FileError> {
    if !is_id(&file.id) {
        return Err(FileError::at(
            "id",
            format!("Use 1 to {LONGEST_ID} letters, digits, - or _."),
        ));
    }
    let followers = file.followers.iter().enumerate();
    let followers = followers.map(|(index, row)| follower(row, &format!("followers[{index}]")));
    let setup = Setup {
        id: file.id,
        user: user.to_string(),
        lead: account("lead", &file.lead)?,
        followers: followers.collect::<Result<_, _>>()?,
        state: SetupState::Off,
        combine_ms: file.combine_ms,
    };
    validate(&setup, others).map_err(|error| of_the_whole(&setup, &error))?;
    Ok(setup)
}

fn parse(text: &str) -> Result<File, FileError> {
    let mut json = serde_json::Deserializer::from_str(text);
    let file = serde_path_to_error::deserialize(&mut json).map_err(|error| {
        let path = error.path().to_string();
        FileError {
            // A dot stands for the whole file.
            field: Some(path).filter(|path| path != "." && path != "?"),
            text: format!("{}.", error.inner()),
        }
    })?;
    json.end().map_err(|error| FileError {
        field: None,
        text: format!("{error}."),
    })?;
    Ok(file)
}

fn is_id(id: &str) -> bool {
    let is_plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    (1..=LONGEST_ID).contains(&id.len()) && id.chars().all(is_plain)
}

fn account(field: &str, id: &str) -> Result<AccountId, FileError> {
    match id.is_empty() || id.trim() != id {
        true => Err(FileError::at(field, "This is not an account id.")),
        false => Ok(AccountId(id.to_string())),
    }
}

fn follower(row: &Row, path: &str) -> Result<Follower, FileError> {
    let at = |field: &str| format!("{path}.{field}");
    let account = account(&at("account"), &row.account)?;
    let (field, size) = match (row.multiplier, row.fixed_lots) {
        (Some(multiplier), None) => ("multiplier", Size::Multiplier(multiplier)),
        (None, Some(lots)) => ("fixed_lots", Size::FixedLots(lots)),
        _ => {
            let text = "Give either multiplier or fixed_lots, and not both.";
            return Err(FileError::at(path, text));
        }
    };
    let start = Follower::new(account, size);
    let segments = chosen(&row.segments, segment, &start.segments);
    let products = chosen(&row.products, product, &start.products);
    // One field at a time, so that the one that is wrong is known.
    let one = |field, follower: Follower| match alone(&follower) {
        Ok(()) => Ok(()),
        Err(error) => Err(FileError::at(at(field), error)),
    };
    let all = Follower {
        segments: some(segments, &at("segments"))?,
        products: some(products, &at("products"))?,
        max_lots: row.max_lots.unwrap_or(start.max_lots),
        daily_loss: row.daily_loss.unwrap_or(start.daily_loss),
        max_delay_secs: row.max_delay_secs.unwrap_or(start.max_delay_secs),
        max_gap_pct: row.max_gap_pct.unwrap_or(start.max_gap_pct),
        ..start.clone()
    };
    one(field, start.clone())?;
    let products = all.products.clone();
    #[rustfmt::skip]
    let changed = [
        ("products", Follower { products, ..start.clone() }),
        ("max_lots", Follower { max_lots: all.max_lots, ..start.clone() }),
        ("daily_loss", Follower { daily_loss: all.daily_loss, ..start.clone() }),
        ("max_delay_secs", Follower { max_delay_secs: all.max_delay_secs, ..start.clone() }),
        ("max_gap_pct", Follower { max_gap_pct: all.max_gap_pct, ..start.clone() }),
    ];
    for (field, follower) in changed {
        one(field, follower)?;
    }
    Ok(all)
}

/// Checks what does not depend on any other account.
fn alone(follower: &Follower) -> Result<(), SetupError> {
    let setup = Setup {
        id: String::new(),
        user: String::new(),
        // No account has this ID.
        lead: AccountId(String::new()),
        followers: vec![follower.clone()],
        state: SetupState::Off,
        combine_ms: None,
    };
    validate(&setup, &[])
}

fn chosen<N: Copy, T: Ord + Clone>(
    names: &Option<Vec<N>>,
    value: fn(N) -> T,
    start: &BTreeSet<T>,
) -> BTreeSet<T> {
    match names {
        Some(names) => names.iter().copied().map(value).collect(),
        None => start.clone(),
    }
}

/// A follower with none of them would never copy anything.
fn some<T>(values: BTreeSet<T>, field: &str) -> Result<BTreeSet<T>, FileError> {
    match values.is_empty() {
        true => Err(FileError::at(field, "Give at least one, or leave it out.")),
        false => Ok(values),
    }
}

fn segment(name: SegmentName) -> Segment {
    match name {
        SegmentName::IntradayStocks => Segment::IntradayStocks,
        SegmentName::Futures => Segment::Futures,
        SegmentName::Options => Segment::Options,
    }
}

fn product(name: ProductName) -> Product {
    match name {
        ProductName::Mis => Product::Mis,
        ProductName::Carryforward => Product::Carryforward,
        ProductName::Delivery => Product::Delivery,
        ProductName::Mtf => Product::Mtf,
    }
}

/// The field behind an error about more than one follower, or about another
/// setup.
fn of_the_whole(setup: &Setup, error: &SetupError) -> FileError {
    let place_of = |account: &AccountId| {
        let mut followers = setup.followers.iter();
        // Of two that are the same, the second is the one too many.
        let index = followers.rposition(|row| row.account == *account);
        index.map_or("lead".to_string(), |index| {
            format!("followers[{index}].account")
        })
    };
    let field = match error {
        SetupError::LeadIsFollower(account) | SetupError::AlreadyFollows(account) => {
            place_of(account)
        }
        SetupError::LeadInUse(_) => "lead".to_string(),
        SetupError::BadCombineTime => "combine_ms".to_string(),
        _ => "followers".to_string(),
    };
    FileError::at(field, error)
}
