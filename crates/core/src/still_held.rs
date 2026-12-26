//! How much of an entry the lead still holds, for units of it that fill after
//! it was given up.
//!
//! Each entry has its own part, because the same lead order can open units,
//! have them closed, and open more. Closes take from it exactly what they take
//! from a share: an entry that had filled in time and one that fills late end
//! with the same units.

use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};

use crate::book::Book;
use crate::copy::Copy;
use crate::exit::share_left;
use crate::layers::Part;
use crate::step::with_last;
use crate::types::{AccountId, PositionKey};

/// An entry of which the lead still holds something. An entry without a row has
/// filled completely, or the lead has closed all of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct StillHeld {
    pub copy_id: String,
    pub account: AccountId,
    pub lead_order_id: String,
    pub key: PositionKey,
    /// 1 when the entry is given. Each close takes its part.
    pub part: Decimal,
    /// Closes that are not in `part`, each with the exit it was given for. That
    /// exit takes them from the shares when it is worked out.
    pub to_come: Vec<(String, Part)>,
}

impl StillHeld {
    /// None when nothing is left.
    fn after(&self, close: &Part) -> Option<StillHeld> {
        Some(StillHeld {
            part: share_left(self.part, close)?,
            ..self.clone()
        })
    }
}

impl Book {
    pub(crate) fn with_entry_given(&self, entry: &Copy) -> Book {
        let row = StillHeld {
            copy_id: entry.id.clone(),
            account: entry.follower.clone(),
            lead_order_id: entry.lead_order_id.clone(),
            key: entry.key.clone(),
            part: Decimal::ONE,
            to_come: Vec::new(),
        };
        self.with_still_held(self.still_held.iter().cloned().chain([row]))
    }

    /// The lead closed `parts` of a key. `exits` are those that were given for
    /// it.
    pub(crate) fn with_closed(&self, key: &PositionKey, parts: &[Part], exits: &[Copy]) -> Book {
        self.with_still_held(self.still_held.iter().filter_map(|row| {
            let mut own = parts.iter();
            let close = own.find(|part| part.order_id == row.lead_order_id && row.key == *key);
            let Some(close) = close else {
                return Some(row.clone());
            };
            match exits.iter().find(|exit| exit.follower == row.account) {
                Some(exit) => Some(StillHeld {
                    to_come: with_last(&row.to_come, (exit.id.clone(), close.clone())),
                    ..row.clone()
                }),
                None => row.after(close),
            }
        }))
    }

    /// The exit is worked out, or it has ended and never will be.
    pub(crate) fn with_exit_taken(&self, exit_id: &str) -> Book {
        self.with_still_held(self.still_held.iter().filter_map(|row| {
            let Some((_, close)) = row.to_come.iter().find(|(id, _)| id == exit_id) else {
                return Some(row.clone());
            };
            let to_come = row.to_come.iter().filter(|(id, _)| id != exit_id);
            row.after(close).map(|left| StillHeld {
                to_come: to_come.cloned().collect(),
                ..left
            })
        }))
    }

    pub(crate) fn with_entry_filled(&self, copy_id: &str) -> Book {
        let rows = self.still_held.iter();
        self.with_still_held(rows.filter(|row| row.copy_id != copy_id).cloned())
    }

    /// `units` of this entry without what the lead has closed of them.
    pub(crate) fn still_held_of(&self, copy_id: &str, units: i64) -> Decimal {
        let found = self.still_held.iter().find(|row| row.copy_id == copy_id);
        found.map_or(Decimal::ZERO, |row| row.part * Decimal::from(units))
    }

    fn with_still_held(&self, rows: impl Iterator<Item = StillHeld>) -> Book {
        Book {
            still_held: rows.collect(),
            ..self.clone()
        }
    }
}
