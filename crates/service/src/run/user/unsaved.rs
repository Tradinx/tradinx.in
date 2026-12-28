//! Which orders of a lead a book does not have. Orders are only listed on their
//! day, so one that could not be saved by then is known to its alert alone.

use std::collections::BTreeMap;

use chrono::{DateTime, Utc};
use tradinx_core::{see, AccountId, Book, LeadOrder, Seen};

/// The IDs of the orders, each with its filled units.
pub type Unsaved = Vec<(String, i64)>;

/// Those of `orders` with a fill that this book does not have, and those of
/// `before`. Without a book it is each one that has filled.
pub fn with_new(
    before: &Unsaved,
    orders: &[LeadOrder],
    book: Option<&Book>,
    (lead, own_app): (&AccountId, &str),
    now: DateTime<Utc>,
) -> Unsaved {
    let empty = Book::begin("", &[], &[]);
    let book = book.unwrap_or(&empty);
    let is_new = |order: &&LeadOrder| {
        let (_, fill) = see(book, lead, order, own_app, Seen::AfterReconnect, now);
        fill.is_some()
    };
    let new = orders.iter().filter(is_new);
    let new = new.filter_map(|order| Some((order.order_id.clone()?, order.filled_units)));
    let all = before.iter().cloned().chain(new);
    let most = all.fold(BTreeMap::new(), |mut most, (id, units)| {
        let known: &mut i64 = most.entry(id).or_default();
        *known = units.max(*known);
        most
    });
    most.into_iter().collect()
}

/// Those that are still not in this book.
pub fn not_in(book: &Book, unsaved: &Unsaved) -> Unsaved {
    let counted = |id: &str| {
        let mut orders = book.lead_orders.iter();
        orders
            .find(|(saved, _)| saved == id)
            .map_or(0, |(_, row)| row.filled_units)
    };
    let left = unsaved.iter().filter(|(id, units)| counted(id) < *units);
    left.cloned().collect()
}

#[cfg(test)]
mod tests {
    use tradinx_core::{InstrumentId, OrderState, PositionKey, Product, Side};

    use super::*;

    fn order(id: &str, filled_units: i64) -> LeadOrder {
        LeadOrder {
            order_id: Some(id.into()),
            key: PositionKey {
                instrument: InstrumentId("I1".into()),
                product: Product::Mis,
            },
            side: Side::Buy,
            state: OrderState::Open,
            filled_units,
            average_price: None,
            broker_updated_at: None,
            lot_size: 75,
            segment: None,
            client_tag: None,
            partner_client_id: None,
        }
    }

    fn names(rows: &[(&str, i64)]) -> Unsaved {
        let rows = rows.iter().map(|(id, units)| (id.to_string(), *units));
        rows.collect()
    }

    /// A has more fills than the book knows, B is as the book knows it, C is new
    /// and D has not filled. One of our own is never copied.
    #[test]
    fn only_fills_that_the_book_does_not_have_are_unsaved() {
        let lead = AccountId("L1".into());
        let book = Book::begin("S1", &[order("A", 75), order("B", 75)], &[]);
        let own = LeadOrder {
            partner_client_id: Some("app".into()),
            ..order("E", 75)
        };
        let orders = [
            order("A", 150),
            order("B", 75),
            order("C", 75),
            order("D", 0),
            own,
        ];
        let new = |book, before: &[(&str, i64)]| {
            with_new(&names(before), &orders, book, (&lead, "app"), Utc::now())
        };
        assert_eq!(new(Some(&book), &[]), names(&[("A", 150), ("C", 75)]));
        let all = names(&[("A", 150), ("B", 75), ("C", 75)]);
        assert_eq!(new(None, &[]), all);
        let before = [("A", 225), ("C", 25), ("F", 75)];
        let joined = names(&[("A", 225), ("C", 75), ("F", 75)]);
        assert_eq!(new(Some(&book), &before), joined);
    }

    #[test]
    fn an_order_is_saved_when_the_book_has_all_of_its_fills() {
        let book = Book::begin("S1", &[order("A", 75), order("B", 75)], &[]);
        let unsaved = names(&[("A", 75), ("B", 150), ("C", 75)]);
        assert_eq!(not_in(&book, &unsaved), names(&[("B", 150), ("C", 75)]));
    }
}
