//! What a user is told of copied units before they exit any by hand. Whoever
//! exits units that an exit has closed already trades units of their own.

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
/// As long as the setup is on, no alert tells of an exit that has worked.
const WAIT_ON: &str = "before this line is gone from `tradinx setups`";
const WAIT_OFF: &str = "before an alert says what became of the exit";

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
        for (what, wait) in [
            (Ask::Setups, WAIT_ON),
            (turn_off(false), WAIT_ON),
            (turn_off(true), WAIT_OFF),
            (turn_off(false), WAIT_OFF),
            (Ask::Setups, WAIT_OFF),
        ] {
            let text = said(&office, what).await;
            let line = part(&text, LEFT);
            assert!(line.contains(&units), "{text}");
            assert!(line.contains("Do not exit them by hand"), "{text}");
            assert!(line.contains(wait), "{text}");
            assert_eq!(text.matches("75 units").count(), 1, "{text}");
            for wrong in [NOBODY, "do it yourself", "count as open"] {
                assert!(!text.contains(wrong), "{text}");
            }
        }
        assert_eq!(house.setup().await.state, SetupState::Off);
    }
}

/// The exit is still on its way, so the position shows all units, and it closes them
/// after the user has looked. Whoever waits as told keeps their own.
#[tokio::test]
async fn who_waits_as_told_keeps_their_own_units() {
    for (name, is_off, (open, close)) in [
        ("ctl_own_off_long", true, (Side::Buy, Side::Sell)),
        ("ctl_own_off_short", true, (Side::Sell, Side::Buy)),
        ("ctl_own_on_long", false, (Side::Buy, Side::Sell)),
        ("ctl_own_on_short", false, (Side::Sell, Side::Buy)),
    ] {
        let (house, service) = House::on(name, &["F1"]).await;
        house.lead(open, 75);
        house.until_held("F1", 75 * open.sign()).await;
        house.lead_of("F1", INSTRUMENT, open, 75);
        house.looked_at().await;
        let gate = Gate::new();
        house.fake().script(Behaviour::HoldRequest(gate.clone()));
        house.lead(close, 75);
        gate.reached().await;
        let office = Office::open(&house, &service);

        let (ask, wait) = match is_off {
            true => (turn_off(true), WAIT_OFF),
            false => (Ask::Setups, WAIT_ON),
        };
        let text = said(&office, ask).await;
        assert!(part(&text, LEFT).contains(wait), "{text}");
        assert_eq!(house.position("F1"), 150 * open.sign());
        assert!(house.alerts().await.is_empty());

        gate.open();
        let is_told = || async {
            match is_off {
                true => house.alert(AlertKind::LeftBehindClosed).await.is_some(),
                false => !said(&office, Ask::Setups).await.contains(LEFT),
            }
        };
        house.pass_until("the user waits for ever", is_told).await;
        let shown = said(&office, Ask::Setups).await;
        assert!(!shown.contains("75 units"), "{shown}");
        assert_eq!(house.position("F1"), 75 * open.sign());
    }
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
