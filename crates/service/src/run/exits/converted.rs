//! Units that are not flat but somewhere else. The user or the broker can move a
//! position to another product. The exit then finds nothing to close, and what was
//! copied leaves the book, although the account still holds it. Nobody can tell
//! such units from the user's own, so they are only told and never sold.

use tradinx_core::{Book, Copy, PositionKey, Product, Side};

use super::super::known::Nets;
use super::super::texts::alert;
use super::super::Ctx;
use super::ending::Ending;
use super::position::nets_since_try;
use crate::alerts::{Alert, AlertKind};
use crate::open::{copied_units, units_at};

/// What an account that holds nothing of a position holds beside it.
pub enum Beside {
    /// Nobody asked, because the account is not flat.
    NotAsked,
    /// All its positions. None when they could not be read.
    Read(Option<Nets>),
}

/// Asked before the end of the exit is saved, so that the alert is saved with it.
pub async fn look_beside(ctx: &Ctx, copy: &Copy, ending: &Ending) -> Beside {
    match ending {
        Ending::Flat => Beside::Read(nets_since_try(ctx, copy).await),
        _ => Beside::NotAsked,
    }
}

impl Beside {
    /// `book` is the one before the end of the exit, None when it knows nothing of
    /// it.
    pub fn alerts(&self, copy: &Copy, book: Option<&Book>) -> Vec<Alert> {
        let missing = book.map_or(copy.units - copy.filled_units, |book| {
            copied_units(book, &copy.follower, &copy.key).abs()
        });
        match self {
            Beside::Read(_) if missing <= 0 => Vec::new(),
            Beside::NotAsked => Vec::new(),
            Beside::Read(None) => vec![not_read(copy, missing)],
            Beside::Read(Some(nets)) => {
                let found = elsewhere(copy, book, nets).into_iter();
                let found = found.map(|(key, units)| converted(copy, missing, &key, units));
                found.collect()
            }
        }
    }
}

/// The same contract on the same side under other products, without what the setup
/// counts there itself.
fn elsewhere(copy: &Copy, book: Option<&Book>, nets: &Nets) -> Vec<(PositionKey, i64)> {
    // An exit is on the other side of what it closes.
    let side = -copy.side.sign();
    let is_beside = |key: &PositionKey| {
        key.instrument == copy.key.instrument && key.product != copy.key.product
    };
    let beside = nets.iter().filter(|(key, _)| is_beside(key));
    let left = beside.map(|(key, net)| {
        let counted = book.map_or(0, |book| copied_units(book, &copy.follower, key));
        (key.clone(), (net - counted) * side)
    });
    left.filter(|(_, units)| *units > 0).collect()
}

/// Without a number of units: these are in no book, so nothing works the alert out
/// anew, and neither button takes them out of one.
fn converted(copy: &Copy, missing: i64, key: &PositionKey, units: i64) -> Alert {
    let (exits, exit) = acts(copy);
    let text = format!(
        "{} But the account holds {} as {}. They can be the copied ones, if they were converted, \
         or units of your own. Nothing {exits} them, and \"Exit now\" does not either. Look at \
         them in your broker's app, {exit} there what you do not want to keep, and then choose \
         \"Done\".",
        not_found(copy, missing),
        of_side(copy, key, units),
        name_of(key.product),
    );
    Alert {
        key: Some(key.clone()),
        ..told(copy, text)
    }
}

fn not_read(copy: &Copy, missing: i64) -> Alert {
    let (exits, exit) = acts(copy);
    let text = format!(
        "{} If they were converted to another product, the account still holds them, but its \
         positions could not be read. Nothing {exits} them then, and \"Exit now\" does not either. \
         Look for them in your broker's app, {exit} there what you do not want to keep, and then \
         choose \"Done\".",
        not_found(copy, missing),
    );
    told(copy, text)
}

fn told(copy: &Copy, text: String) -> Alert {
    Alert {
        is_sold: copy.side == Side::Buy,
        ..alert(copy, AlertKind::ExitNeeded, text)
    }
}

fn not_found(copy: &Copy, missing: i64) -> String {
    format!(
        "An exit found no position any more for {} as {}, so the setup does not count them now.",
        of_side(copy, &copy.key, missing),
        name_of(copy.key.product)
    )
}

fn of_side(copy: &Copy, key: &PositionKey, units: i64) -> String {
    units_at(&copy.follower, key, -copy.side.sign() * units)
}

fn acts(copy: &Copy) -> (&'static str, &'static str) {
    match copy.side {
        Side::Sell => ("exits", "exit"),
        Side::Buy => ("buys back", "buy back"),
    }
}

/// With the short name that apps of brokers use.
fn name_of(product: Product) -> &'static str {
    match product {
        Product::Mis => "an intraday position (MIS)",
        Product::Carryforward => "an overnight position (NRML)",
        Product::Delivery => "a delivery position (CNC)",
        Product::Mtf => "a position with margin funding (MTF)",
    }
}

#[cfg(test)]
mod tests {
    use super::super::samples::exit;
    use super::*;
    use crate::samples::held;

    /// The setup copies the contract under both products.
    #[test]
    fn units_that_the_setup_counts_there_are_not_missing() {
        let copy = exit();
        let other = PositionKey {
            product: Product::Carryforward,
            ..copy.key.clone()
        };
        let row = |key: &PositionKey, units| tradinx_core::Held {
            key: key.clone(),
            ..held(&copy.follower.0, "I1", units)
        };
        let book = Book {
            held: vec![row(&copy.key, 75), row(&other, 75)],
            ..Book::begin("S1", &[], &[])
        };
        let units = |net: i64| {
            let nets = Nets::from([(other.clone(), net)]);
            let found = elsewhere(&copy, Some(&book), &nets);
            found.first().map(|(_, units)| *units)
        };
        assert_eq!([units(75), units(150)], [None, Some(75)]);
    }
}
