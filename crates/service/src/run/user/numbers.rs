//! What an account holds, beside what the setups count there. When the two do not fit,
//! the user decides with these numbers in front of them.

use std::fmt;

use tradinx_core::{AccountId, PositionKey};

/// What an account holds of a position, with its sign.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unfit {
    pub account: AccountId,
    pub key: PositionKey,
    pub holds: i64,
    /// What all setups count there: for "Done" without the units that are done, and for
    /// "Exit now" with those that are to be exited.
    pub would_count: i64,
    /// Only for "Exit now": units that orders which TradinX has not placed have closed
    /// today since these were to be exited. They can be the same ones.
    pub closed_by_others: i64,
}

/// "75 units", "75 sold units" or "no units".
pub(super) fn in_words(units: i64) -> String {
    let name = match units.abs() {
        1 => "unit",
        _ => "units",
    };
    match units {
        0 => "no units".to_string(),
        1.. => format!("{units} {name}"),
        _ => format!("{} sold {name}", units.abs()),
    }
}

/// One sentence or two for each position.
pub(super) fn list<'a>(
    f: &mut fmt::Formatter<'_>,
    places: impl IntoIterator<Item = &'a Unfit>,
    counted: impl Fn(&Unfit) -> String,
) -> fmt::Result {
    for place in places {
        write!(
            f,
            "Account {} holds {} of {}, but {}. ",
            place.account.0,
            in_words(place.holds),
            place.key.instrument.0,
            counted(place)
        )?;
        if place.closed_by_others != 0 {
            write!(
                f,
                "Since these were to be exited, orders that TradinX has not placed have closed {} \
                 there. ",
                in_words(place.closed_by_others)
            )?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sold_units_are_named_in_words() {
        let words = [75, 1, 0, -1, -150].map(in_words);
        let expected = [
            "75 units",
            "1 unit",
            "no units",
            "1 sold unit",
            "150 sold units",
        ];
        assert_eq!(words, expected);
    }
}
