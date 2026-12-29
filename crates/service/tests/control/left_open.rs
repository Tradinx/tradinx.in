//! What a user is told of copied units before they exit any by hand. Whoever
//! exits units that an exit has closed already trades units of their own.

use std::time::Duration;

use mongodb::bson::{doc, Document};
use tradinx::alerts::AlertKind;
use tradinx::control::print::answer;
use tradinx::control::wire::{Ask, Reason};
use tradinx_core::{SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::house::{House, Service, INSTRUMENT};
use crate::world::USER;
use crate::{turn_off, turn_on, Office};

const NOBODY: &str = "nobody exits them for you";
const LEFT: &str = "may have closed them already, or may still do so";
/// As long as the setup is on, TradinX exits the units itself, and tries again.
const OFF_FIRST: &str = "urn the setup off first, and then do what that answer says";
/// No new try leaves then. An exit that ends at the same moment makes no alert.
const WAIT: &str =
    "before an alert says what became of the exit or this line is gone from `tradinx setups`";

const BEFORE_THE_SECOND_TRY: Duration = Duration::from_secs(2);

async fn said(office: &Office, what: Ask) -> String {
    answer(&office.ask(what).await)
}

/// The line, or the part of it, that says this.
fn part<'a>(text: &'a str, words: &str) -> &'a str {
    let line = text.lines().find(|line| line.contains(words));
    line.unwrap_or_else(|| panic!("nothing says {words}: {text}"))
}

/// F1 has got `opened` units, and the lead closes `closed` of them. The broker has
/// carried the exit out, and nobody has said so yet.
async fn exit_has_left(
    name: &str,
    (open, close): (Side, Side),
    (opened, closed): (i64, i64),
) -> (House, Service, Office) {
    let (house, service) = House::on(name, &["F1"]).await;
    house.lead(open, opened);
    house.until_held("F1", opened * open.sign()).await;
    house.fake().script(Behaviour::PlaceUnseen);
    house.lead(close, closed);
    let left = (opened - closed) * open.sign();
    let is_sold = || async { house.position("F1") == left };
    house.until("the exit was not carried out", is_sold).await;
    let office = Office::open(&house, &service);
    (house, service, office)
}

#[tokio::test]
async fn units_whose_exit_has_left_are_never_to_be_exited_by_hand() {
    for (name, sides, of) in [
        ("ctl_left_long", (Side::Buy, Side::Sell), "account F1"),
        (
            "ctl_left_short",
            (Side::Sell, Side::Buy),
            "account F1 (sold, to be bought back)",
        ),
    ] {
        let (house, _service, office) = exit_has_left(name, sides, (75, 75)).await;
        let units = format!("75 units of I1 in {of}");
        for (what, [told, not_told]) in [
            (Ask::Setups, [OFF_FIRST, WAIT]),
            (turn_off(false), [OFF_FIRST, WAIT]),
            (turn_off(true), [WAIT, OFF_FIRST]),
            (turn_off(false), [WAIT, OFF_FIRST]),
            (Ask::Setups, [WAIT, OFF_FIRST]),
        ] {
            let text = said(&office, what).await;
            let line = part(&text, LEFT);
            assert!(line.contains(&units), "{text}");
            assert!(text.contains("by hand"), "{text}");
            assert_eq!(text.matches(told).count(), 1, "{text}");
            assert!(!text.contains(not_told), "{text}");
            assert_eq!(text.matches("75 units").count(), 1, "{text}");
            for wrong in [NOBODY, "do it yourself", "count as open"] {
                assert!(!text.contains(wrong), "{text}");
            }
        }
        assert_eq!(house.setup().await.state, SetupState::Off);
    }
}

const BOTH_WAYS: [(&str, Side, Side); 2] = [
    ("long", Side::Buy, Side::Sell),
    ("short", Side::Sell, Side::Buy),
];

/// F1 has `units` copied ones and 75 of the user's own. The lead closes 75, and the
/// exit is on its way to Cirrus until the gate is opened.
async fn with_own_units(
    name: &str,
    units: i64,
    (open, close): (Side, Side),
) -> (House, Service, Gate) {
    let (house, service) = House::on(name, &["F1"]).await;
    house.lead(open, units);
    house.until_held("F1", units * open.sign()).await;
    house.lead_of("F1", INSTRUMENT, open, 75);
    house.looked_at().await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRequest(gate.clone()));
    house.lead(close, 75);
    gate.reached().await;
    (house, service, gate)
}

/// The position shows all units, and the exit closes them after the user has looked.
/// Whoever waits as told keeps their own.
#[tokio::test]
async fn who_waits_as_told_keeps_their_own_units() {
    for (way, open, close) in BOTH_WAYS {
        let name = format!("ctl_own_off_{way}");
        let (house, service, gate) = with_own_units(&name, 75, (open, close)).await;
        let office = Office::open(&house, &service);

        let text = said(&office, turn_off(true)).await;
        assert!(part(&text, LEFT).contains(WAIT), "{text}");
        assert_eq!(house.position("F1"), 150 * open.sign());
        assert!(house.alerts().await.is_empty());

        gate.open();
        let is_told = || async { house.alert(AlertKind::LeftBehindClosed).await.is_some() };
        house.pass_until("the user waits for ever", is_told).await;
        let shown = said(&office, Ask::Setups).await;
        assert!(!shown.contains("75 units"), "{shown}");
        assert_eq!(house.position("F1"), 75 * open.sign());
    }
}

/// Cirrus refuses the first try, and the next one comes some seconds later. Nothing
/// is on its way between them, but it is TradinX that exits the units.
#[tokio::test]
async fn while_the_setup_is_on_nobody_is_sent_to_exit_by_hand() {
    for (way, open, close) in BOTH_WAYS {
        let name = format!("ctl_own_on_{way}");
        let (house, service, gate) = with_own_units(&name, 75, (open, close)).await;
        let office = Office::open(&house, &service);
        house.world.time.hold_wait(Some(BEFORE_THE_SECOND_TRY));
        let code = "stale_quote";
        house
            .fake()
            .script(Behaviour::RefuseTimes { code, times: 1 });
        let text = said(&office, Ask::Setups).await;
        assert!(part(&text, LEFT).contains("75 units"), "{text}");
        assert!(text.contains(OFF_FIRST) && !text.contains(WAIT), "{text}");

        gate.open();
        let is_refused = || async { !said(&office, Ask::Setups).await.contains(LEFT) };
        house.until("the try is not refused", is_refused).await;
        let text = said(&office, Ask::Setups).await;
        assert!(part(&text, "count as open").contains("75 units"), "{text}");
        assert!(text.contains(OFF_FIRST), "{text}");
        assert_eq!(house.position("F1"), 150 * open.sign());

        // The user does what it says.
        let off = said(&office, turn_off(true)).await;
        assert!(part(&off, NOBODY).contains("75 units"), "{off}");
        assert!(!off.contains(LEFT) && !off.contains(OFF_FIRST), "{off}");
        house.lead_of("F1", INSTRUMENT, close, 75);
        house.world.time.hold_wait(None);
        house.pass(60).await;
        house.looked_at().await;
        assert_eq!(house.position("F1"), 75 * open.sign());
    }
}

/// Everything of the exit is counted, and it is still in the book for a moment.
#[tokio::test]
async fn an_exit_with_nothing_left_takes_no_other_units() {
    let sides = (Side::Buy, Side::Sell);
    let (house, service, _gate) = with_own_units("ctl_none_left", 150, sides).await;
    let office = Office::open(&house, &service);
    let books = house.world.db.raw.collection::<Document>("books");
    let counted = doc! { "$set": { "book.held.0.units": 75_i64, "book.exiting.0.units": 0_i64 } };
    let done = books.update_one(doc! { "setup_id": "S1" }, counted).await;
    assert_eq!(done.unwrap().modified_count, 1);

    let off = said(&office, turn_off(true)).await;

    assert!(part(&off, NOBODY).contains("75 units of I1"), "{off}");
    assert!(!off.contains(LEFT), "{off}");
}

#[tokio::test]
async fn units_that_no_exit_takes_are_named_apart() {
    let sides = (Side::Buy, Side::Sell);
    let (_house, _service, office) = exit_has_left("ctl_left_part", sides, (225, 75)).await;
    let shown = said(&office, Ask::Setups).await;
    let refused = said(&office, turn_off(false)).await;
    let off = said(&office, turn_off(true)).await;
    for (text, words) in [
        (shown, "count as open"),
        (refused, "do it yourself"),
        (off, NOBODY),
    ] {
        assert!(part(&text, words).contains("150 units of I1"), "{text}");
        assert!(part(&text, LEFT).contains("75 units of I1"), "{text}");
    }
}

/// Nothing has left for the second exit, and nothing will once the setup is off.
#[tokio::test]
async fn an_exit_that_only_waits_leaves_its_units_open() {
    let (house, service) = House::holding("ctl_left_waits", &["F1"], 150).await;
    let gate = house.exit_behind_an_exit().await;
    let office = Office::open(&house, &service);

    let off = said(&office, turn_off(true)).await;

    let units = "75 units of I1 in account F1";
    assert!(part(&off, NOBODY).contains(units), "{off}");
    assert!(part(&off, LEFT).contains(units), "{off}");
    gate.open();
    let is_over = || async { house.open_copies().await.is_empty() };
    house.pass_until("an exit is still open", is_over).await;
    assert_eq!(house.position("F1"), 75);
    let shown = said(&office, Ask::Setups).await;
    assert!(part(&shown, "count as open").contains(units), "{shown}");
    assert!(!shown.contains(LEFT), "{shown}");
}

/// The answer to the first may have been lost.
#[tokio::test]
async fn a_second_off_names_the_open_units_in_the_same_words() {
    let (house, service) = House::holding("ctl_off_twice", &["F1", "F2"], 75).await;
    let office = Office::open(&house, &service);
    let first = said(&office, turn_off(true)).await;
    let second = said(&office, turn_off(false)).await;
    let open = part(&first, NOBODY);
    for follower in ["F1", "F2"] {
        let units = format!("75 units of {INSTRUMENT} in account {follower}");
        assert!(open.contains(&units), "{first}");
    }
    assert!(second.contains("off already"), "{second}");
    assert_eq!(part(&second, NOBODY), open);
}

async fn break_row(house: &House, collection: &str, field: &str) {
    let rows = house.world.db.raw.collection::<Document>(collection);
    let change = doc! { "$set": { field: "broken" } };
    let done = rows.update_one(doc! { "setup_id": "S1" }, change).await;
    assert_eq!(done.unwrap().modified_count, 1);
}

#[tokio::test]
async fn a_setup_that_cannot_be_read_is_named() {
    let (house, service) = House::holding("ctl_unread", &["F1"], 75).await;
    let office = Office::open(&house, &service);
    break_row(&house, "setups", "setup.followers").await;

    let shown = said(&office, Ask::Setups).await;
    let file = r#"{"id":"S1","lead":"L1","followers":[{"account":"F1","multiplier":1}]}"#;
    let apply = Ask::Apply { file: file.into() };
    let refusals = [
        said(&office, turn_off(true)).await,
        said(&office, turn_on()).await,
        said(&office, apply).await,
    ];

    assert!(
        shown.contains("Setup S1") && shown.contains("L1"),
        "{shown}"
    );
    assert!(shown.contains("cannot be read"), "{shown}");
    assert!(shown.contains("not known"), "{shown}");
    for text in refusals {
        assert!(text.contains("Setup S1 cannot be read"), "{text}");
        assert!(text.contains("not known"), "{text}");
    }
}

#[tokio::test]
async fn a_book_that_cannot_be_read_is_not_taken_for_an_empty_one() {
    let (house, service) = House::holding("ctl_unread_book", &["F1"], 75).await;
    let office = Office::open(&house, &service);
    break_row(&house, "books", "book.held").await;

    let shown = said(&office, Ask::Setups).await;
    let refusal = office.refusal(turn_off(false)).await;
    let off = said(&office, turn_off(true)).await;
    let again = said(&office, turn_off(true)).await;

    assert_eq!(refusal.reason, Reason::HoldsCopied, "{}", refusal.text);
    for text in [shown, refusal.text, off, again] {
        assert!(text.contains("not known"), "{text}");
    }
    assert_eq!(house.setup().await.state, SetupState::Off);
}

/// The access was removed, and the setup could not be saved as off.
#[tokio::test]
async fn a_setup_that_is_still_being_turned_off_is_shown_as_that() {
    let (house, service) = House::holding("ctl_not_off", &["F1"], 75).await;
    let office = Office::open(&house, &service);
    house.world.db.refuse_setup("setups", Some("S1")).await;
    house.fake().script(Behaviour::RevokeAccess);
    let is_told = || async {
        let shown = said(&office, Ask::Setups).await;
        shown.contains("Setup S1: is being turned off")
    };
    house.pass_until("it is shown as on", is_told).await;
    let saved = house.store().setup(USER, "S1").await.unwrap().unwrap();
    assert_eq!(saved.state, SetupState::On);

    for what in [turn_off(true), turn_off(false)] {
        let refusal = office.refusal(what).await;
        assert_eq!(refusal.reason, Reason::NotReady);
        assert!(refusal.text.contains("tried again"), "{}", refusal.text);
        assert!(!refusal.text.contains("database"), "{}", refusal.text);
    }

    house.world.db.refuse_setup("setups", None).await;
    let is_off = || async { said(&office, Ask::Setups).await.contains("Setup S1: off") };
    house.pass_until("it is not off", is_off).await;
}
