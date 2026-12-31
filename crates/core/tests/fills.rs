use chrono::{DateTime, TimeDelta, Utc};
use rust_decimal_macros::dec;
use tradinx_core::{
    late_price, see, AccountId, Book, Fill, InstrumentId, LeadOrder, LeadProgress, OrderState,
    PositionKey, Product, Seen, Side,
};
use Side::{Buy, Sell};

const OWN_APP: &str = "app-1";

fn now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000, 0).unwrap()
}

fn key() -> PositionKey {
    PositionKey {
        instrument: InstrumentId("I1".to_string()),
        product: Product::Mis,
    }
}

fn order(id: &str, side: Side, filled: i64, average: &str) -> LeadOrder {
    LeadOrder {
        order_id: Some(id.to_string()),
        key: key(),
        side,
        state: OrderState::PartiallyFilled,
        filled_units: filled,
        average_price: Some(average.parse().unwrap()),
        broker_updated_at: None,
        lot_size: 1,
        segment: None,
        client_tag: None,
        partner_client_id: None,
    }
}

fn unpriced(id: &str, side: Side, filled: i64) -> LeadOrder {
    LeadOrder {
        average_price: None,
        ..order(id, side, filled, "0")
    }
}

fn empty() -> Book {
    Book::begin("S1", &[], &[])
}

fn holding(net: i64) -> Book {
    Book::begin("S1", &[], &[(key(), net)])
}

fn see_as(book: &Book, order: &LeadOrder, seen: Seen) -> (Book, Option<Fill>) {
    let lead = AccountId("L".to_string());
    see(book, &lead, order, OWN_APP, seen, now())
}

fn see_live(book: &Book, order: &LeadOrder) -> (Book, Option<Fill>) {
    see_as(book, order, Seen::Live)
}

fn progress<'a>(book: &'a Book, id: &str) -> &'a LeadProgress {
    &book.lead_orders.iter().find(|(o, _)| o == id).unwrap().1
}

fn split(fill: &Fill) -> (i64, i64, i64, i64) {
    (fill.closes, fill.opens, fill.net_before, fill.net_after)
}

#[test]
fn price_of_each_fill_comes_from_the_change_in_average() {
    let (book, first) = see_live(&empty(), &order("A1", Buy, 50, "100"));
    let (_, second) = see_live(&book, &order("A1", Buy, 100, "101"));
    assert_eq!(first.unwrap().price, Some(dec!(100)));
    let second = second.unwrap();
    assert_eq!(
        (second.units, second.price, second.id.as_str()),
        (50, Some(dec!(102)), "L:A1:100")
    );
}

#[test]
fn a_fill_carries_the_order_and_moves_the_lead_net() {
    let start = empty();
    let (book, fill) = see_live(&start, &order("A1", Sell, 50, "100"));
    let fill = fill.unwrap();
    assert_eq!(
        (fill.order_id.as_str(), fill.key, fill.side),
        ("A1", key(), Sell)
    );
    assert_eq!(book.lead_net, vec![(key(), -50)]);
    assert_eq!((book.version, book.setup_id.as_str()), (0, "S1"));
    assert_eq!(start, empty());
}

#[test]
fn same_update_twice_is_one_fill() {
    let update = order("A1", Buy, 50, "100");
    let (book, _) = see_live(&empty(), &update);
    let (again, fill) = see_live(&book, &update);
    assert_eq!(fill, None);
    assert_eq!(again, book);
}

#[test]
fn a_lower_filled_total_is_ignored() {
    let (book, _) = see_live(&empty(), &order("A1", Buy, 100, "100"));
    let (after, fill) = see_live(&book, &order("A1", Buy, 50, "90"));
    assert_eq!(fill, None);
    assert_eq!(after, book);
    assert_eq!(progress(&after, "A1").filled_units, 100);
}

#[test]
fn orders_from_before_the_start_are_not_fills() {
    let book = Book::begin("S1", &[order("A1", Buy, 50, "100")], &[(key(), 50)]);
    assert_eq!(
        *progress(&book, "A1"),
        LeadProgress {
            filled_units: 50,
            value: dec!(5000),
            priced_units: 50,
            net_at_start: 50,
            opened_units: 0,
            closed_units: 0,
            is_done: false,
            counts_as: None,
        }
    );
    let (_, fill) = see_live(&book, &order("A1", Buy, 80, "103"));
    let fill = fill.unwrap();
    assert_eq!((fill.units, fill.price), (30, Some(dec!(108))));
    assert_eq!(split(&fill), (0, 30, 50, 80));
}

#[test]
fn begin_saves_unpriced_and_finished_orders() {
    let done = LeadOrder {
        state: OrderState::Filled,
        ..unpriced("A1", Buy, 50)
    };
    let without_id = LeadOrder {
        order_id: None,
        ..order("A2", Buy, 10, "100")
    };
    let book = Book::begin("S1", &[done, without_id], &[]);
    assert_eq!(book.lead_orders.len(), 1);
    let saved = progress(&book, "A1");
    assert_eq!(
        (saved.value, saved.priced_units, saved.net_at_start),
        (dec!(0), 0, 0)
    );
    assert!(saved.is_done);
}

#[test]
fn an_order_without_an_id_waits() {
    let waiting = LeadOrder {
        order_id: None,
        ..order("A1", Buy, 50, "100")
    };
    let (book, fill) = see_live(&empty(), &waiting);
    assert_eq!(fill, None);
    assert_eq!(book, empty());
    let (_, fill) = see_live(&book, &order("A1", Buy, 50, "100"));
    assert_eq!(fill.unwrap().units, 50);
}

#[test]
fn own_orders_are_never_lead_fills() {
    let tagged = LeadOrder {
        client_tag: Some("tdx-7".to_string()),
        ..order("A1", Buy, 50, "100")
    };
    let from_app = LeadOrder {
        partner_client_id: Some(OWN_APP.to_string()),
        ..order("A2", Buy, 50, "100")
    };
    for own in [tagged, from_app] {
        let (book, fill) = see_live(&empty(), &own);
        assert_eq!(fill, None);
        assert_eq!(book, empty());
    }
}

#[test]
fn an_empty_own_app_matches_no_order() {
    let other = LeadOrder {
        partner_client_id: Some(String::new()),
        client_tag: Some("mine".to_string()),
        ..order("A1", Buy, 50, "100")
    };
    let lead = AccountId("L".to_string());
    let (_, fill) = see(&empty(), &lead, &other, "", Seen::Live, now());
    assert_eq!(fill.unwrap().units, 50);
}

#[test]
fn buy_from_flat_opens() {
    let (_, fill) = see_live(&empty(), &order("A1", Buy, 75, "100"));
    assert_eq!(split(&fill.unwrap()), (0, 75, 0, 75));
}

#[test]
fn sell_against_long_closes() {
    let (book, fill) = see_live(&holding(150), &order("A1", Sell, 75, "100"));
    assert_eq!(split(&fill.unwrap()), (75, 0, 150, 75));
    assert_eq!(book.lead_net, vec![(key(), 75)]);
}

#[test]
fn sell_from_flat_opens_a_short() {
    let (_, fill) = see_live(&empty(), &order("A1", Sell, 75, "100"));
    assert_eq!(split(&fill.unwrap()), (0, 75, 0, -75));
}

#[test]
fn buy_against_short_closes() {
    let (_, fill) = see_live(&holding(-100), &order("A1", Buy, 150, "100"));
    assert_eq!(split(&fill.unwrap()), (100, 50, -100, 50));
}

#[test]
fn crossing_zero_closes_then_opens() {
    let (_, fill) = see_live(&holding(225), &order("A1", Sell, 375, "100"));
    assert_eq!(split(&fill.unwrap()), (225, 150, 225, -150));
}

#[test]
fn opened_and_closed_units_add_up_over_an_orders_fills() {
    let (book, _) = see_live(&holding(75), &order("A1", Sell, 50, "100"));
    let (book, _) = see_live(&book, &order("A1", Sell, 125, "100"));
    let saved = progress(&book, "A1");
    assert_eq!((saved.closed_units, saved.opened_units), (75, 50));
    assert_eq!(saved.net_at_start, 75);
}

#[test]
fn net_at_start_is_the_net_when_the_order_started_filling() {
    let waiting = unpriced("A1", Sell, 0);
    let (book, fill) = see_live(&empty(), &waiting);
    assert_eq!((fill, progress(&book, "A1").net_at_start), (None, 0));
    let (book, _) = see_live(&book, &order("B1", Buy, 40, "100"));
    let (refreshed, _) = see_live(&book, &waiting);
    assert_eq!(progress(&refreshed, "A1").net_at_start, 40);
    let (book, _) = see_live(&refreshed, &order("B2", Buy, 10, "100"));
    let (book, _) = see_live(&book, &order("A1", Sell, 20, "100"));
    assert_eq!(progress(&book, "A1").net_at_start, 50);
}

#[test]
fn an_order_from_before_the_start_with_nothing_filled_takes_the_later_net() {
    let book = Book::begin("S1", &[unpriced("A1", Buy, 0)], &[(key(), 10)]);
    let (book, _) = see_live(&book, &order("B1", Buy, 30, "100"));
    let (book, _) = see_live(&book, &order("A1", Buy, 5, "100"));
    assert_eq!(progress(&book, "A1").net_at_start, 40);
}

#[test]
fn an_order_that_ends_without_new_fills_is_done_for_good() {
    let (book, _) = see_live(&empty(), &order("A1", Buy, 50, "100"));
    let cancelled = LeadOrder {
        state: OrderState::Cancelled,
        ..order("A1", Buy, 0, "0")
    };
    let (book, fill) = see_live(&book, &cancelled);
    assert_eq!(fill, None);
    assert!(progress(&book, "A1").is_done);
    assert_eq!(progress(&book, "A1").filled_units, 50);
    let (book, fill) = see_live(&book, &order("A1", Buy, 80, "100"));
    assert_eq!(fill.unwrap().units, 30);
    assert!(progress(&book, "A1").is_done);
}

#[test]
fn zero_or_negative_totals_are_never_fills() {
    for total in [0, -5] {
        let (book, fill) = see_live(&empty(), &order("A1", Buy, total, "100"));
        assert_eq!(fill, None);
        assert_eq!(progress(&book, "A1").filled_units, 0);
        assert_eq!(book.lead_net, vec![]);
    }
}

#[test]
fn live_fill_time_is_the_earlier_of_arrival_and_broker_time() {
    let earlier = now() - TimeDelta::seconds(3);
    let later = now() + TimeDelta::seconds(3);
    for (broker, expected) in [
        (Some(earlier), earlier),
        (Some(later), now()),
        (None, now()),
    ] {
        let update = LeadOrder {
            broker_updated_at: broker,
            ..order("A1", Buy, 50, "100")
        };
        let (_, fill) = see_live(&empty(), &update);
        assert_eq!(fill.unwrap().at, Some(expected));
    }
}

#[test]
fn after_reconnect_the_broker_time_is_used_up_to_now() {
    let earlier = now() - TimeDelta::seconds(60);
    let later = now() + TimeDelta::seconds(3);
    for (broker, expected) in [(earlier, earlier), (later, now())] {
        let update = LeadOrder {
            broker_updated_at: Some(broker),
            ..order("A1", Buy, 50, "100")
        };
        let (_, fill) = see_as(&empty(), &update, Seen::AfterReconnect);
        assert_eq!(fill.unwrap().at, Some(expected));
    }
}

/// Some brokers have sent times that were 5.5 hours ahead. A fill with such a
/// time can be of any moment.
#[test]
fn a_broker_time_far_ahead_is_not_a_time() {
    for seen in [Seen::Live, Seen::AfterReconnect] {
        for (ahead, expected) in [(60, Some(now())), (61, None), (19_800, None)] {
            let update = LeadOrder {
                broker_updated_at: Some(now() + TimeDelta::seconds(ahead)),
                ..order("A1", Buy, 50, "100")
            };
            let (_, fill) = see_as(&empty(), &update, seen);
            assert_eq!(fill.unwrap().at, expected, "{seen:?}, {ahead}");
        }
    }
}

#[test]
fn after_reconnect_without_broker_time_is_unknown() {
    let (_, fill) = see_as(&empty(), &order("A1", Buy, 50, "100"), Seen::AfterReconnect);
    assert_eq!(fill.unwrap().at, None);
}

#[test]
fn a_missing_average_price_gives_no_price() {
    let (book, fill) = see_live(&empty(), &unpriced("A1", Buy, 50));
    let fill = fill.unwrap();
    assert_eq!((fill.units, fill.price), (50, None));
    let saved = progress(&book, "A1");
    assert_eq!(
        (saved.filled_units, saved.value, saved.priced_units),
        (50, dec!(0), 0)
    );
}

#[test]
fn the_next_price_covers_all_units_since_the_last_known_value() {
    let (book, _) = see_live(&empty(), &order("A1", Buy, 50, "100"));
    let (book, _) = see_live(&book, &unpriced("A1", Buy, 75));
    let (book, fill) = see_live(&book, &order("A1", Buy, 100, "101"));
    let fill = fill.unwrap();
    assert_eq!((fill.units, fill.price), (25, Some(dec!(102))));
    assert_eq!(progress(&book, "A1").priced_units, 100);
}

#[test]
fn an_average_of_zero_counts_as_missing() {
    let (book, fill) = see_live(&empty(), &order("A1", Buy, 50, "0"));
    assert_eq!(fill.unwrap().price, None);
    let (_, fill) = see_live(&book, &order("A1", Buy, 100, "101"));
    assert_eq!(fill.unwrap().price, Some(dec!(101)));
}

#[test]
fn a_derived_price_of_zero_or_less_is_not_known() {
    for (first, total, average) in [(100, 101, "98"), (1, 2, "50")] {
        let (book, _) = see_live(&empty(), &order("A1", Buy, first, "100"));
        let (book, fill) = see_live(&book, &order("A1", Buy, total, average));
        let fill = fill.unwrap();
        assert_eq!((fill.units, fill.price), (total - first, None));
        let saved = progress(&book, "A1");
        assert_eq!(
            (saved.filled_units, saved.value, saved.priced_units),
            (total, dec!(100) * rust_decimal::Decimal::from(first), first)
        );
    }
}

#[test]
fn begin_keeps_the_most_filled_row_of_a_repeated_order() {
    let stale = order("A1", Buy, 20, "99");
    let latest = order("A1", Buy, 50, "100");
    let finished = LeadOrder {
        state: OrderState::Cancelled,
        ..stale.clone()
    };
    for rows in [
        [latest.clone(), finished.clone()],
        [finished, latest.clone()],
    ] {
        let book = Book::begin("S1", &rows, &[(key(), 50)]);
        assert_eq!(book.lead_orders.len(), 1);
        let saved = progress(&book, "A1");
        assert_eq!(
            (saved.filled_units, saved.value, saved.is_done),
            (50, dec!(5000), true)
        );
        assert_eq!(see_live(&book, &latest).1, None);
    }
}

#[test]
fn begin_prefers_the_priced_row_when_repeated_rows_filled_the_same() {
    let priced = order("A1", Buy, 50, "100");
    let bare = unpriced("A1", Buy, 50);
    for rows in [[priced.clone(), bare.clone()], [bare, priced]] {
        let book = Book::begin("S1", &rows, &[]);
        assert_eq!(progress(&book, "A1").priced_units, 50);
    }
}

/// 50 units priced at 100, then 50 more without a price.
fn half_priced() -> Book {
    let (book, _) = see_live(&empty(), &order("A1", Buy, 50, "100"));
    see_live(&book, &unpriced("A1", Buy, 100)).0
}

#[test]
fn a_late_price_covers_exactly_the_unpriced_units() {
    let book = half_priced();
    let update = order("A1", Buy, 100, "101");
    assert_eq!(see_live(&book, &update), (book.clone(), None));
    let (priced, price) = late_price(&book, &update, OWN_APP).unwrap();
    assert_eq!(price, dec!(102));
    let expected = LeadProgress {
        value: dec!(10100),
        priced_units: 100,
        ..progress(&book, "A1").clone()
    };
    assert_eq!(*progress(&priced, "A1"), expected);
    assert_eq!(priced.lead_net, book.lead_net);
    assert_eq!(late_price(&priced, &update, OWN_APP), None);
}

#[test]
fn a_late_price_works_for_an_order_that_never_had_one() {
    let (book, _) = see_live(&empty(), &unpriced("A1", Buy, 50));
    let (_, price) = late_price(&book, &order("A1", Buy, 50, "100"), OWN_APP).unwrap();
    assert_eq!(price, dec!(100));
}

#[test]
fn there_is_no_late_price_without_a_matching_saved_order() {
    let book = half_priced();
    let unknown = order("B1", Buy, 100, "101");
    let without_id = LeadOrder {
        order_id: None,
        ..order("A1", Buy, 100, "101")
    };
    let own = LeadOrder {
        client_tag: Some("tdx-1".to_string()),
        ..order("A1", Buy, 100, "101")
    };
    let higher = order("A1", Buy, 120, "101");
    let lower = order("A1", Buy, 80, "101");
    let still_unpriced = unpriced("A1", Buy, 100);
    for update in [unknown, without_id, own, higher, lower, still_unpriced] {
        assert_eq!(late_price(&book, &update, OWN_APP), None, "{update:?}");
    }
}

#[test]
fn a_late_price_of_zero_or_less_is_not_known() {
    let (book, _) = see_live(&empty(), &order("A1", Buy, 100, "100"));
    let (book, _) = see_live(&book, &unpriced("A1", Buy, 101));
    assert_eq!(
        late_price(&book, &order("A1", Buy, 101, "98"), OWN_APP),
        None
    );
}

#[test]
fn begin_adds_up_repeated_position_rows() {
    let book = Book::begin("S1", &[], &[(key(), 50), (key(), 25)]);
    assert_eq!(book.lead_net, vec![(key(), 75)]);
    let (_, fill) = see_live(&book, &order("A1", Sell, 75, "100"));
    assert_eq!(split(&fill.unwrap()), (75, 0, 75, 0));
}

#[test]
fn nets_are_kept_apart_per_product_and_instrument() {
    let other_product = PositionKey {
        product: Product::Carryforward,
        ..key()
    };
    let other_instrument = PositionKey {
        instrument: InstrumentId("I2".to_string()),
        ..key()
    };
    for other in [other_product, other_instrument] {
        let sell = LeadOrder {
            key: other.clone(),
            ..order("A1", Sell, 50, "100")
        };
        let (book, fill) = see_live(&holding(100), &sell);
        assert_eq!(split(&fill.unwrap()), (0, 50, 0, -50));
        assert_eq!(book.lead_net, vec![(key(), 100), (other, -50)]);
    }
}

fn layers(book: &Book) -> Vec<(&str, i64)> {
    let layers = book.lead_layers.iter();
    layers
        .map(|layer| (layer.order_id.as_str(), layer.units))
        .collect()
}

fn parts(fill: &Fill) -> Vec<(&str, i64, i64)> {
    let parts = fill.parts.iter();
    parts
        .map(|part| (part.order_id.as_str(), part.closes, part.units_before))
        .collect()
}

fn see_all(book: &Book, orders: &[LeadOrder]) -> Book {
    let next = |book: Book, order: &LeadOrder| see_live(&book, order).0;
    orders.iter().fold(book.clone(), next)
}

#[test]
fn the_position_from_before_the_start_is_one_layer_without_an_order() {
    let rows = [(key(), 50), (key(), -80)];
    assert_eq!(layers(&Book::begin("S1", &[], &rows)), [("", 30)]);
    assert_eq!(layers(&holding(0)), []);
    let running = order("A1", Buy, 50, "100");
    let book = Book::begin("S1", &[running], &[(key(), 50)]);
    let (book, _) = see_live(&book, &order("A1", Buy, 80, "100"));
    assert_eq!(layers(&book), [("", 50), ("A1", 30)]);
}

#[test]
fn an_open_adds_to_the_layer_of_its_order() {
    let orders = [
        order("A1", Buy, 10, "100"),
        order("A2", Buy, 5, "100"),
        order("A1", Buy, 30, "100"),
    ];
    assert_eq!(
        layers(&see_all(&holding(4), &orders)),
        [("", 4), ("A1", 30), ("A2", 5)]
    );
}

#[test]
fn a_close_takes_from_the_top_down() {
    let orders = [order("A1", Buy, 10, "100"), order("A2", Buy, 5, "100")];
    let book = see_all(&holding(4), &orders);
    let (book, fill) = see_live(&book, &order("A3", Sell, 8, "100"));
    assert_eq!(layers(&book), [("", 4), ("A1", 7)]);
    assert_eq!(parts(&fill.unwrap()), [("A2", 5, 5), ("A1", 3, 10)]);
    let (book, fill) = see_live(&book, &order("A3", Sell, 17, "100"));
    assert_eq!(layers(&book), [("", 2)]);
    assert_eq!(parts(&fill.unwrap()), [("A1", 7, 7)]);
}

#[test]
fn crossing_zero_starts_a_new_stack() {
    let book = see_all(&holding(4), &[order("A1", Buy, 3, "100")]);
    let (book, fill) = see_live(&book, &order("A2", Sell, 9, "100"));
    assert_eq!(layers(&book), [("A2", 2)]);
    assert_eq!(parts(&fill.unwrap()), [("A1", 3, 3)]);
}

#[test]
fn a_close_leaves_the_layers_of_other_keys_alone() {
    let other = PositionKey {
        instrument: InstrumentId("I2".to_string()),
        ..key()
    };
    let elsewhere = LeadOrder {
        key: other,
        ..order("A2", Buy, 5, "100")
    };
    let book = see_all(&empty(), &[order("A1", Buy, 3, "100"), elsewhere]);
    let (book, fill) = see_live(&book, &order("A3", Sell, 2, "100"));
    assert_eq!(layers(&book), [("A1", 1), ("A2", 5)]);
    assert_eq!(parts(&fill.unwrap()), [("A1", 2, 3)]);
}

#[test]
fn an_empty_order_id_counts_as_missing() {
    let update = order("", Buy, 50, "100");
    assert_eq!(see_live(&empty(), &update), (empty(), None));
}
