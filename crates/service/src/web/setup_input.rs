//! A setup as the page sends it. It is checked like a setup file.

use rust_decimal::Decimal;
use serde::{Deserialize, Deserializer, Serialize};
use tradinx_core::{AccountId, Product, Segment, Setup};

use super::errors::ApiError;
use super::numbers::Numbers;
use crate::control::setup_file::{self, File, FileError, Row};

const LONGEST_NAME: usize = 40;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SetupInput {
    pub name: String,
    pub lead: String,
    pub followers: Vec<FollowerInput>,
    /// Null: each order of the lead is copied on its own. None when nothing is said: a
    /// page from before this could be chosen is still open, and must not turn it off.
    #[serde(default, deserialize_with = "said")]
    pub combine_ms: Option<Option<u32>>,
    /// Which one the user has seen. Only for a change.
    #[serde(default)]
    pub version: Option<String>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FollowerInput {
    pub account: String,
    pub size: Size,
    /// None: no limit. It must be said, so that nobody loses a limit by leaving it out.
    /// The same for the next three.
    #[serde(deserialize_with = "Option::deserialize")]
    pub max_lots: Option<u32>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub daily_loss: Option<Decimal>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub max_delay_secs: Option<u32>,
    #[serde(deserialize_with = "Option::deserialize")]
    pub max_gap_pct: Option<Decimal>,
    pub segments: Vec<SegmentName>,
    pub products: Vec<ProductName>,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Size {
    Multiplier(Decimal),
    FixedLots(u32),
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum SegmentName {
    Options,
    Futures,
    Stocks,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProductName {
    Intraday,
    CarryForward,
}

impl From<Segment> for SegmentName {
    fn from(segment: Segment) -> SegmentName {
        match segment {
            Segment::Options => SegmentName::Options,
            Segment::Futures => SegmentName::Futures,
            Segment::IntradayStocks => SegmentName::Stocks,
        }
    }
}

impl ProductName {
    /// None for one that nobody can choose.
    pub fn of(product: &Product) -> Option<ProductName> {
        match product {
            Product::Mis => Some(ProductName::Intraday),
            Product::Carryforward => Some(ProductName::CarryForward),
            // For a stock, carrying it forward is a delivery.
            Product::Delivery => Some(ProductName::CarryForward),
            Product::Mtf => None,
        }
    }
}

fn said<'de, D: Deserializer<'de>>(value: D) -> Result<Option<Option<u32>>, D::Error> {
    Option::deserialize(value).map(Some)
}

impl SetupInput {
    /// True when each account in it is known, so that nobody else must be asked.
    pub fn is_known_to(&self, numbers: &Numbers) -> bool {
        let followers = self.followers.iter().map(|row| &row.account);
        let mut ids = followers.chain([&self.lead]);
        ids.all(|id| numbers.find(id).is_some())
    }

    /// `others` are the other setups of the user, and `saved` is this one before a change.
    pub fn checked(
        &self,
        (user, setup_id): (&str, &str),
        numbers: &Numbers,
        (others, saved): (&[Setup], Option<&Setup>),
    ) -> Result<(Setup, String), ApiError> {
        let name = name(&self.name)?;
        let lead = account(numbers, "lead".to_string(), &self.lead)?;
        let followers = self.followers.iter().enumerate();
        let followers = followers.map(|(index, row)| row.as_row(numbers, index));
        let file = File {
            id: setup_id.to_string(),
            lead: lead.0,
            followers: followers.collect::<Result<_, _>>()?,
            combine_ms: self
                .combine_ms
                .unwrap_or_else(|| saved.and_then(|setup| setup.combine_ms)),
        };
        let setup = setup_file::check(user, file, others).map_err(|error| shown(numbers, error))?;
        Ok((setup, name))
    }
}

impl FollowerInput {
    fn as_row(&self, numbers: &Numbers, index: usize) -> Result<Row, ApiError> {
        let at = |field: &str| format!("followers[{index}].{field}");
        const NONE: &str = "Choose at least one.";
        if self.segments.is_empty() {
            return Err(ApiError::bad_setup(at("segments"), NONE));
        }
        if self.products.is_empty() {
            return Err(ApiError::bad_setup(at("products"), NONE));
        }
        let (multiplier, fixed_lots) = match self.size {
            Size::Multiplier(multiplier) => (Some(multiplier), None),
            Size::FixedLots(lots) => (None, Some(lots)),
        };
        let segments = self.segments.iter().map(|name| match name {
            SegmentName::Options => setup_file::SegmentName::Options,
            SegmentName::Futures => setup_file::SegmentName::Futures,
            SegmentName::Stocks => setup_file::SegmentName::IntradayStocks,
        });
        let products = self.products.iter().map(|name| match name {
            ProductName::Intraday => setup_file::ProductName::Mis,
            ProductName::CarryForward => setup_file::ProductName::Carryforward,
        });
        Ok(Row {
            account: account(numbers, at("account"), &self.account)?.0,
            multiplier,
            fixed_lots,
            segments: Some(segments.collect()),
            products: Some(products.collect()),
            max_lots: Some(self.max_lots),
            daily_loss: Some(self.daily_loss),
            max_delay_secs: Some(self.max_delay_secs),
            max_gap_pct: Some(self.max_gap_pct),
        })
    }
}

fn account(numbers: &Numbers, field: String, id: &str) -> Result<AccountId, ApiError> {
    let found = numbers.find(id).cloned();
    found.ok_or_else(|| ApiError::bad_setup(field, "You have no such account."))
}

fn name(name: &str) -> Result<String, ApiError> {
    let name = name.trim();
    let is_short = (1..=LONGEST_NAME).contains(&name.chars().count());
    if !is_short || name.chars().any(char::is_control) {
        let text = format!("Give the setup a name of 1 to {LONGEST_NAME} characters.");
        return Err(ApiError::bad_setup("name", text));
    }
    Ok(name.to_string())
}

/// A mistake with the field as the page calls it.
fn shown(numbers: &Numbers, error: FileError) -> ApiError {
    let text = numbers.hide(&error.text);
    let error = error.field.map(|field| {
        let (place, name) = match field.rsplit_once('.') {
            Some((place, name)) => (format!("{place}."), name),
            None => (String::new(), field.as_str()),
        };
        let name = match name {
            "multiplier" => "size.multiplier",
            "fixed_lots" => "size.fixedLots",
            "max_lots" => "maxLots",
            "daily_loss" => "dailyLoss",
            "max_delay_secs" => "maxDelaySecs",
            "max_gap_pct" => "maxGapPct",
            "combine_ms" => "combineMs",
            other => other,
        };
        format!("{place}{name}")
    });
    ApiError::of_setup(error, text)
}
