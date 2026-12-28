//! Finds the smallest history that still fails in the same way.

use std::collections::BTreeSet;

use tradinx_core::LeadOrder;

use crate::history::{Arrival, Told};

/// `fails` says how a history fails. Whole orders go first, then what came at
/// one moment, then single rows.
pub fn smallest<T: PartialEq>(told: &Told, fails: impl Fn(&Told) -> Option<T>) -> Told {
    let failure = fails(told);
    let mut told = told.clone();
    loop {
        let before = size(&told);
        for smaller_by in [without_an_order, without_an_arrival, without_a_row] {
            let mut place = 0;
            while let Some(smaller) = smaller_by(&told, place) {
                // The next one moves to this place.
                match size(&smaller) < size(&told) && fails(&smaller) == failure {
                    true => told = smaller,
                    false => place += 1,
                }
            }
        }
        if size(&told) == before {
            return told;
        }
    }
}

fn size(told: &Told) -> usize {
    let rows = told.arrivals.iter().map(|arrival| 1 + arrival.orders.len());
    told.earlier.len() + rows.sum::<usize>()
}

fn without_an_order(told: &Told, place: usize) -> Option<Told> {
    let rows = told.arrivals.iter().flat_map(|arrival| &arrival.orders);
    let ids: BTreeSet<_> = rows.chain(&told.earlier).map(|row| &row.order_id).collect();
    let id = ids.into_iter().nth(place)?;
    Some(only(told, |_, order| order.order_id != *id))
}

fn without_an_arrival(told: &Told, place: usize) -> Option<Told> {
    let mut smaller = told.clone();
    (place < told.arrivals.len()).then(|| smaller.arrivals.remove(place))?;
    Some(smaller)
}

fn without_a_row(told: &Told, place: usize) -> Option<Told> {
    let rows = told.arrivals.iter().flat_map(|arrival| &arrival.orders);
    let count = told.earlier.len() + rows.count();
    (place < count).then(|| only(told, |row, _| row != place))
}

/// `is_kept` gets the place of a row among all of them.
fn only(told: &Told, is_kept: impl Fn(usize, &LeadOrder) -> bool) -> Told {
    let mut place = 0;
    let mut kept = |orders: &[LeadOrder]| -> Vec<LeadOrder> {
        let first = place;
        place += orders.len();
        let orders = (first..).zip(orders);
        let orders = orders.filter(|(place, order)| is_kept(*place, order));
        orders.map(|(_, order)| order.clone()).collect()
    };
    let earlier = kept(&told.earlier);
    let arrivals = told.arrivals.iter().map(|arrival| Arrival {
        orders: kept(&arrival.orders),
        ..arrival.clone()
    });
    let arrivals = arrivals.filter(|arrival| !arrival.orders.is_empty());
    Told {
        arrivals: arrivals.collect(),
        earlier,
    }
}
