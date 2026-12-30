//! What is said about sold options without the cover that the lead has.

use tradinx_core::{AccountId, PositionKey, WhyBare};

use super::units_at;
use crate::alerts::{Alert, AlertKind};

/// `sold` are the contracts of one series and their units, never empty. "Exit now" is
/// for one position, so it is for `key`, which is one of them.
pub fn cover_missing(
    (setup_id, account): (&str, &AccountId),
    key: &PositionKey,
    (sold, why): (&[(PositionKey, i64)], WhyBare),
) -> Alert {
    let named = |(key, units): &(PositionKey, i64)| units_at(account, key, -units);
    let all: Vec<String> = sold.iter().map(named).collect();
    let own = sold.iter().find(|(other, _)| other == key);
    let units = own.map_or(0, |(_, units)| *units);
    let which = match sold.len() {
        1 => "to buy the sold units back".to_string(),
        _ => format!(
            "to buy back the units of {}, after which this alert names the others",
            key.instrument.0
        ),
    };
    let text = format!(
        "Nothing limits the loss of {}: {}. Nothing is exited because of that. Buy the cover in \
         your broker's app: as many units of an option of the same kind, underlying and expiry. Or \
         choose \"Exit now\" {which}. This alert closes by itself once they are covered or gone. \
         What you buy yourself is yours, and nothing here exits it.",
        all.join(" and "),
        reason(why)
    );
    Alert {
        kind: AlertKind::CoverMissing,
        setup_id: Some(setup_id.to_string()),
        account: Some(account.clone()),
        key: Some(key.clone()),
        copy_id: None,
        text,
        units: Some(units),
        is_sold: true,
        lead_holds: None,
        uncounted: 0,
        cause: None,
        unsaved: Vec::new(),
    }
}

fn reason(why: WhyBare) -> &'static str {
    match why {
        WhyBare::Missed => {
            "the lead has also bought options of this series, and the account did not get all of them"
        }
        WhyBare::Size => {
            "the lead's sold options of this series are covered, but the account has bought too few \
             for those that it has sold. This comes from the size of this account: each order of \
             the lead is rounded to it on its own. With a whole multiplier nothing is rounded"
        }
        WhyBare::AsTheLead => {
            "the account has sold more options of this series than it has bought"
        }
    }
}
