//! Decimals as JSON numbers, written and read as their decimal text. They never
//! pass through a binary float.
//!
//! Cirrus counts in doubles, so a number can have any size. No size makes an
//! answer unreadable: decimals that do not fit are rounded, and a number that
//! is too large for any price is not known.

use rust_decimal::Decimal;
use serde::de::Error;
use serde::ser::Error as _;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

/// Above this it is no price and no amount. Products with units still fit.
const LARGEST: i64 = 1_000_000_000_000_000;
/// The most decimals that one step can move the point by.
const MOST_DECIMALS: u32 = Decimal::MAX_SCALE;

struct NotANumber;

/// `value` with its point moved by `places`. None when it is too large.
fn moved(value: Decimal, places: i32) -> Option<Decimal> {
    if value.is_zero() || places == 0 {
        return Some(value);
    }
    let step = places.unsigned_abs().min(MOST_DECIMALS);
    let factor = Decimal::from(10_i128.pow(step));
    if places > 0 {
        let is_all = places.unsigned_abs() == step;
        return value.checked_mul(factor).filter(|_| is_all);
    }
    moved(value / factor, places.saturating_add_unsigned(step))
}

/// None when it is too large.
fn parse(text: &str) -> Result<Option<Decimal>, NotANumber> {
    // Only a number starts like this in JSON.
    if !text.starts_with(|first: char| first == '-' || first.is_ascii_digit()) {
        return Err(NotANumber);
    }
    let (digits, places) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
    let Ok(digits) = digits.parse::<Decimal>() else {
        return Ok(None);
    };
    let places = match places.parse() {
        Ok(places) => places,
        Err(_) if places.starts_with('-') => i32::MIN,
        Err(_) => i32::MAX,
    };
    Ok(moved(digits, places).filter(|value| value.abs() <= LARGEST.into()))
}

fn read<E: Error>(raw: &RawValue) -> Result<Option<Decimal>, E> {
    parse(raw.get()).map_err(|NotANumber| E::custom("not a number"))
}

pub fn serialize<S: Serializer>(value: &Decimal, serializer: S) -> Result<S::Ok, S::Error> {
    RawValue::from_string(value.to_string())
        .map_err(S::Error::custom)?
        .serialize(serializer)
}

/// 0 when it is too large, which means not known for every price.
pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Decimal, D::Error> {
    let raw = Box::<RawValue>::deserialize(deserializer)?;
    Ok(read::<D::Error>(&raw)?.unwrap_or_default())
}

/// The same for a number that may be null or left out. None when it is too
/// large.
pub mod option {
    use super::*;

    pub fn serialize<S: Serializer>(
        value: &Option<Decimal>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        match value {
            Some(value) => super::serialize(value, serializer),
            None => serializer.serialize_none(),
        }
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Decimal>, D::Error> {
        match Option::<Box<RawValue>>::deserialize(deserializer)? {
            Some(raw) => read(&raw),
            None => Ok(None),
        }
    }
}

/// For money that is only shown or added up. Whatever cannot be read is not
/// known, and the rest of the answer still counts.
pub mod shown {
    use super::*;

    pub use super::option::serialize;

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Decimal>, D::Error> {
        let raw = Option::<Box<RawValue>>::deserialize(deserializer)?;
        Ok(raw.and_then(|raw| parse(raw.get()).ok().flatten()))
    }
}

#[cfg(test)]
mod tests {
    use rust_decimal_macros::dec;

    use super::*;

    #[derive(Debug, Deserialize)]
    struct Row {
        #[serde(with = "super")]
        price: Decimal,
        #[serde(default, with = "option")]
        tick: Option<Decimal>,
        #[serde(default, with = "shown")]
        pnl: Option<Decimal>,
    }

    fn read(number: &str) -> Result<Row, serde_json::Error> {
        let row = format!(r#"{{"price":{number},"tick":{number},"pnl":{number}}}"#);
        serde_json::from_str(&row)
    }

    #[test]
    fn a_number_of_any_size_is_read() {
        let thirty_decimals = "0.123456789012345678901234567890";
        for (text, wanted) in [
            ("103.35", dec!(103.35)),
            ("-0.0", dec!(0)),
            ("1.5e2", dec!(150)),
            ("1E-2", dec!(0.01)),
            (
                "-1.1368683772161603e-13",
                dec!(-0.0000000000001136868377216160),
            ),
            ("5e-324", dec!(0)),
            ("1e-99999999999", dec!(0)),
            ("0e99999999999", dec!(0)),
            (thirty_decimals, dec!(0.1234567890123456789012345679)),
        ] {
            let row = read(text).unwrap_or_else(|error| panic!("{text}: {error}"));
            assert_eq!(row.price, wanted, "{text}");
            assert_eq!((row.tick, row.pnl), (Some(wanted), Some(wanted)), "{text}");
        }
    }

    /// No price and no profit is that large, and sums with it would overflow.
    #[test]
    fn a_number_that_is_too_large_is_not_known() {
        for text in [
            "1.7e308",
            "-1e28",
            "1e99999999999",
            "9999999999999999999999",
        ] {
            let row = read(text).unwrap_or_else(|error| panic!("{text}: {error}"));
            assert_eq!(
                (row.price, row.tick, row.pnl),
                (dec!(0), None, None),
                "{text}"
            );
        }
    }

    #[test]
    fn what_is_no_number_is_only_taken_where_it_is_just_shown() {
        for text in [r#""1.5""#, "true", "[1]", "{}", r#""NaN""#] {
            assert!(read(text).is_err(), "{text}");
            let row = format!(r#"{{"price":1,"pnl":{text}}}"#);
            assert_eq!(serde_json::from_str::<Row>(&row).unwrap().pnl, None);
        }
        let row: Row = serde_json::from_str(r#"{"price":1,"tick":null,"pnl":null}"#).unwrap();
        assert_eq!((row.tick, row.pnl), (None, None));
    }
}
