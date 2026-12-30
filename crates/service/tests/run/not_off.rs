//! The access is removed, and a setup cannot be saved as off then, or the alert
//! about it cannot be saved. The user is told what is so, and nothing copies or
//! exits for such a setup until it is off, whatever happens in between.

use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx::run::{
    Applied, ChangeError, DeleteError, ExitNowError, NotReady, StateError, TakeLeadError,
    TurnOnError,
};
use tradinx_core::{Setup, SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::access_back::{remove, until_text, BACK};
use crate::exit_now::{one_refused, pressed};
use crate::failing::two_setups;
use crate::house::*;
use crate::leaving::all_pressed;
use crate::repeats::{asked_once, no_answer, sell_by_hand, GIVEN_UP};
use crate::taking_over;
use crate::unreadable::{is_marked_as_done, until_open};
use crate::world::{DAY, USER};

const UNITS: &str = "75 units of I1 in account F1";
const UNITS_SOLD: &str = "it has sold 75 units of I1 in account F1";
const NOT_OFF: &str = "could not be saved as turned off: the one of lead account L1.";

async fn cannot_be_saved(house: &House, is_refused: bool) {
    let id = is_refused.then_some("S1");
    house.world.db.refuse_setup("setups", id).await;
}

async fn state_of(house: &House, id: &str) -> SetupState {
    let setup: Option<Setup> = house.store().setup(USER, id).await.unwrap();
    setup.unwrap().state
}

async fn until_off(house: &House, id: &str) {
    house
        .pass_until("the setup is still on", || async {
            state_of(house, id).await == SetupState::Off
        })
        .await;
}

async fn until_all_are_off(house: &House) {
    house
        .pass_until("the alert still names a setup", || async {
            let alert = house.alert(AlertKind::AccessRemoved).await;
            alert.is_some_and(|row| !row.alert.text.contains("could not be saved"))
        })
        .await;
}

/// How far the exit had come when the access was removed.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Exit {
    /// Nobody has answered it.
    Asked,
    /// It waits for the login at the broker, so nothing was sent.
    Waits,
}

async fn begun(name: &str, exit: Exit) -> (House, Service) {
    if exit == Exit::Asked {
        return asked_once(name, no_answer(1)).await;
    }
    let (house, service) = House::holding(name, &["F1"], 75).await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    house.looked_at().await;
    house.change_account("F1", |row| row.status = "login_required");
    house.lead(Side::Sell, 75);
    house
        .pass_until("the exit does not wait", || async {
            house.alert(AlertKind::LoginNeeded).await.is_some()
        })
        .await;
    (house, service)
}

/// The user sells what the alert names, and logs in soon after.
#[tokio::test]
async fn an_exit_does_not_leave_for_a_setup_that_could_not_be_turned_off() {
    for (name, exit) in [("off_asked", Exit::Asked), ("off_waits", Exit::Waits)] {
        let (house, service) = begun(name, exit).await;
        cannot_be_saved(&house, true).await;
        remove(&house).await;
        let text = until_text(&house, NOT_OFF).await;
        assert!(!text.contains("all setups were turned off"), "{text}");
        assert!(text.contains(UNITS), "{text}");
        sell_by_hand(&house);
        let sends = house.sends();

        house.world.logged_in(USER).await;
        house.change_account("F1", |_| {});

        let text = until_text(&house, BACK).await;
        assert!(text.contains(NOT_OFF), "{text}");
        house.pass(GIVEN_UP).await;
        assert_eq!((house.position("F1"), house.sends()), (75, sends), "{name}");
        let kind = match exit {
            Exit::Asked => AlertKind::UnknownResult,
            Exit::Waits => AlertKind::ExitNeeded,
        };
        let text = house.until_alert(kind).await.alert.text;
        assert!(text.contains("nothing exits them now"), "{text}");
        assert_eq!(state_of(&house, "S1").await, SetupState::On);
        let refused = house.answered(service.begin(true)).await;
        let away = TurnOnError::NotReady(NotReady::BeingTurnedOff);
        assert_eq!(refused, Err(away));
        let refused = in_time(service.runner.delete_setup(USER, "S1", true)).await;
        assert_eq!(refused, Err(DeleteError::NotOffYet));
        let text = DeleteError::NotOffYet.to_string();
        assert!(
            text.contains("Ask again") && !text.contains("Turn"),
            "{text}"
        );

        cannot_be_saved(&house, false).await;
        until_off(&house, "S1").await;
        until_all_are_off(&house).await;
        assert_eq!((house.position("F1"), house.sends()), (75, sends), "{name}");
    }
}

/// It counts as off and is saved as on, so an answer to either would be wrong.
#[tokio::test]
async fn no_command_changes_a_setup_that_is_still_being_turned_off() {
    let (house, service) = House::holding("off_commands", &["F1"], 75).await;
    cannot_be_saved(&house, true).await;
    remove(&house).await;
    until_text(&house, NOT_OFF).await;
    let mut other = house.setup().await;
    other.followers[0].max_lots = Some(3);

    let away = ChangeError::NotReady(NotReady::BeingTurnedOff);
    let off = in_time(service.runner.turn_off(USER, "S1", true)).await;
    assert_eq!(off, Err(away.clone()));
    let changed = in_time(service.runner.apply(USER, &other)).await;
    assert_eq!(changed, Err(away));

    cannot_be_saved(&house, false).await;
    until_off(&house, "S1").await;
    let is_changed = || async {
        let done = service.runner.apply(USER, &other).await;
        matches!(done, Ok(Applied::Changed | Applied::Same))
    };
    house.pass_until("it cannot be changed", is_changed).await;
    let off = in_time(service.runner.turn_off(USER, "S1", true)).await;
    assert!(!off.unwrap().was_on);
}

/// The book begins a new day. S1 is still saved as on, but nothing exits its units.
#[tokio::test]
async fn a_new_day_changes_nothing_that_was_told_of_a_setup_that_is_not_off() {
    let (house, _service) = begun("off_new_day", Exit::Waits).await;
    cannot_be_saved(&house, true).await;
    remove(&house).await;
    house.world.logged_in(USER).await;
    until_text(&house, BACK).await;
    let before = house.until_alert(AlertKind::ExitNeeded).await.alert.text;
    assert!(before.contains("nothing exits them now"), "{before}");

    house.world.time.pass(DAY);
    house.price(dec!(99));
    house.looked_at().await;
    house.looked_at().await;

    let after = house.until_alert(AlertKind::ExitNeeded).await.alert.text;
    assert_eq!(after, before);
}

/// The order is at the broker when the access is removed, and nobody has seen it. The
/// user sells the units, and the next login shows that it had sold them too.
#[tokio::test]
async fn an_exit_that_fills_after_the_access_was_removed_is_told() {
    for (name, is_refused) in [("late_off", false), ("late_not_off", true)] {
        let (house, _service) = asked_once(name, Behaviour::PlaceUnseen).await;
        cannot_be_saved(&house, is_refused).await;
        remove(&house).await;
        sell_by_hand(&house);

        house.fake().show_orders();
        house.world.logged_in(USER).await;

        let alert = house.until_alert(AlertKind::LeftBehindClosed).await.alert;
        assert_eq!(house.position("F1"), 0);
        for part in [UNITS_SOLD, "had already left", "units of your own"] {
            assert!(alert.text.contains(part), "{}", alert.text);
        }
    }
}

/// L1 sells while nobody can see it, and the next day no order book has that sale.
/// Only what was saved can tell the next task that S1 must be off.
#[tokio::test]
async fn a_setup_that_could_not_be_turned_off_is_turned_off_by_the_next_task() {
    for (name, is_login_first) in [("off_next_day", true), ("off_next_start", false)] {
        let (house, service) = two_setups(name).await;
        cannot_be_saved(&house, true).await;
        remove(&house).await;
        until_off(&house, "S2").await;
        until_text(&house, NOT_OFF).await;
        if is_login_first {
            house.world.logged_in(USER).await;
            until_text(&house, BACK).await;
        }
        service.kill();
        house.world.logged_in(USER).await;
        house.lead(Side::Sell, 75);
        house.world.time.pass(DAY);

        let service = house.start().await;
        in_charge(&service).await;
        let text = until_text(&house, BACK).await;
        for part in [NOT_OFF, UNITS, "75 units of I1 in account F2"] {
            assert!(text.contains(part), "{text}");
        }
        house.lead_of("L1", OTHER, Side::Buy, 75);
        house.pass(20).await;
        cannot_be_saved(&house, false).await;

        until_off(&house, "S1").await;
        until_all_are_off(&house).await;
        let text = until_text(&house, BACK).await;
        assert!(text.contains(UNITS), "{text}");
        assert_eq!(house.entries("F1").await.len(), 1, "{name}");

        // Once it was off, no later task turns it off again.
        house.answered(service.begin(true)).await.unwrap();
        service.stop().await;
        let service = house.start().await;
        in_charge(&service).await;
        house.looked_at().await;
        assert_eq!(state_of(&house, "S1").await, SetupState::On);
    }
}

/// The alert says that S1 must be off, and the next service believes it. So nobody
/// can turn S1 on before the alert is closed.
#[tokio::test]
async fn a_setup_is_not_on_again_while_an_open_alert_says_that_it_must_be_off() {
    let (house, service) = House::on("off_unclosed", &["F1"]).await;
    cannot_be_saved(&house, true).await;
    remove(&house).await;
    until_text(&house, NOT_OFF).await;
    house.world.logged_in(USER).await;
    until_text(&house, BACK).await;

    let db = &house.world.db;
    db.refuse_inserts("alerts", true).await;
    cannot_be_saved(&house, false).await;
    until_off(&house, "S1").await;
    house.looked_at().await;
    let refused = house.answered(service.begin(true)).await;
    let away = TurnOnError::NotReady(NotReady::BeingTurnedOff);
    assert_eq!(refused, Err(away));

    db.refuse_inserts("alerts", false).await;
    until_open(&house, AlertKind::AccessRemoved, false).await;
    house.turn_on(&service, "S1").await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    service.stop().await;
    let service = house.start().await;
    in_charge(&service).await;
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
}

/// It copies and exits nothing, although it is saved as on. So nothing is done for it.
#[tokio::test]
async fn a_setup_that_is_not_off_yet_does_nothing_that_the_user_asks_for() {
    let (house, service) = one_refused("off_user_asks").await;
    cannot_be_saved(&house, true).await;
    remove(&house).await;
    until_text(&house, NOT_OFF).await;
    house.world.logged_in(USER).await;
    until_text(&house, BACK).await;
    house.looked_at().await;
    let sent = house.sends();

    let away = NotReady::BeingTurnedOff;
    let asked = pressed(&house, &service).await;
    assert_eq!(asked, Err(ExitNowError::NotReady(away)));
    let asked = taking_over::done(&house, &service, 75).await;
    assert_eq!(asked, Err(TakeLeadError::NotReady(away)));
    let asked = all_pressed(&house, &service).await;
    assert_eq!(asked, Err(StateError::NotReady(away)));

    assert_eq!((house.held("F1").await, house.sends()), (150, sent));
}

/// The alert is what the next task knows of it.
#[tokio::test]
async fn an_alert_that_names_a_setup_comes_back_until_that_is_off() {
    let (house, service) = two_setups("off_done").await;
    cannot_be_saved(&house, true).await;
    remove(&house).await;
    until_text(&house, NOT_OFF).await;

    is_marked_as_done(&house, AlertKind::AccessRemoved).await;

    until_text(&house, NOT_OFF).await;
    cannot_be_saved(&house, false).await;
    until_all_are_off(&house).await;
    is_marked_as_done(&house, AlertKind::AccessRemoved).await;
    house.pass(10).await;
    assert!(house.alert(AlertKind::AccessRemoved).await.is_none());
    drop(service);
}

/// It is told once, whenever it can be saved.
#[tokio::test]
async fn an_alert_about_the_access_that_was_refused_is_saved_later() {
    for (name, is_login_first) in [("refused_out", false), ("refused_login", true)] {
        let (house, mut service) = two_setups(name).await;
        service.told();
        let db = &house.world.db;
        db.refuse_inserts("alerts", true).await;
        house.fake().script(Behaviour::RevokeAccess);
        for id in ["S1", "S2"] {
            until_off(&house, id).await;
        }
        house.pass(10).await;
        assert!(house.alert(AlertKind::AccessRemoved).await.is_none());
        if is_login_first {
            house.world.logged_in(USER).await;
            house.pass(20).await;
        }

        db.refuse_inserts("alerts", false).await;

        let begin = if is_login_first {
            BACK
        } else {
            "Cirrus does not accept the login any more"
        };
        let text = until_text(&house, begin).await;
        for part in [UNITS, "75 units of I1 in account F2"] {
            assert!(text.contains(part), "{text}");
        }
        house.pass(20).await;
        let told = service.told().into_iter();
        let told = told.filter(|kind| *kind == AlertKind::AccessRemoved);
        assert_eq!(told.count(), 1, "{name}");
        let raised = house.alert(AlertKind::AccessRemoved).await.unwrap().count;
        assert_eq!(raised, 1, "{name}");
        // The user has looked, and nothing brings it back.
        is_marked_as_done(&house, AlertKind::AccessRemoved).await;
        house.pass(10).await;
        assert!(house.alert(AlertKind::AccessRemoved).await.is_none());
    }
}
