//! The followers, and the ways in which each history is played.

use std::collections::BTreeSet;

use rust_decimal_macros::dec;
use tradinx_core::{Follower, Setup, Size};

use crate::checks::Failure;
use crate::common::{follower, setup, times};
use crate::history::{Feed, Told};
use crate::player::{play, Fills, Outcome};

pub const MOST_FOLLOWERS: usize = 4;

/// The first `count` of a half, the same, double and three lots.
pub fn followers(count: usize) -> Setup {
    let sizes = [
        ("half", times(dec!(0.5))),
        ("same", times(dec!(1))),
        ("double", times(dec!(2))),
        ("fixed", Size::FixedLots(3)),
    ];
    let rows = sizes.into_iter().take(count).map(|(name, size)| Follower {
        max_lots: Some(u32::MAX),
        ..follower(name, size)
    });
    setup(&rows.collect::<Vec<_>>())
}

pub type Way = (Feed, Fills);

/// The plain way comes first.
pub fn ways(seed: u64) -> [Way; 4] {
    let (breaks, rough) = (Feed::WithBreaks(seed), Fills::Rough(seed));
    [
        (Feed::Live, Fills::AtOnce),
        (breaks, Fills::AtOnce),
        (Feed::Live, rough),
        (breaks, rough),
    ]
}

/// Plays what the feed of this way has told. Twice with all followers, and
/// the plain way also with fewer of them.
pub fn play_way(told: &Told, (feed, fills): Way) -> Result<Outcome, Failure> {
    let all = play(told, &followers(MOST_FOLLOWERS), fills)?;
    let failed = |check, detail| Failure { check, detail };
    if play(told, &followers(MOST_FOLLOWERS), fills)? != all {
        return Err(failed("two runs differ", String::new()));
    }
    if (feed, fills) != (Feed::Live, Fills::AtOnce) {
        return Ok(all);
    }
    for count in 1..MOST_FOLLOWERS {
        let few = play(told, &followers(count), fills)?;
        if !is_part_of(&few, &all, count) {
            let detail = format!("with {count} followers");
            return Err(failed("followers change each other", detail));
        }
    }
    Ok(all)
}

/// Whether the followers of `few` got the same as in `all`.
fn is_part_of(few: &Outcome, all: &Outcome, count: usize) -> bool {
    let setup = followers(count);
    let names: BTreeSet<_> = setup.followers.iter().map(|row| &row.account).collect();
    let given = all.given.iter();
    let given = given.filter(|copy| names.contains(&copy.follower));
    let held = all.held.iter();
    let held = held.filter(|((name, _), _)| names.contains(name));
    let trades = all.trades.iter();
    let trades = trades.filter(|(name, _, _)| names.contains(name));
    given.eq(few.given.iter()) && held.eq(few.held.iter()) && trades.eq(few.trades.iter())
}
