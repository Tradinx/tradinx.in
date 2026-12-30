//! "Done": the user has taken care of units that an alert names. Nothing exits them
//! again, whatever happens next, and what they have not taken care of stays named.

use tradinx::alerts::AlertKind;
use tradinx::run::{Done, DoneError, Says, Seen};
use tradinx_core::{CopyState, NotYet, OrderState, SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, Gate, Settlement};

use crate::access_back::{remove, until_text, BACK};
use crate::exit_now::{all_is_over, one_refused, refused, unfit, until_position};
use crate::house::*;
use crate::repeats::{sell_by_hand, turn_off, GIVEN_UP};
use crate::unreadable::until_open;
use crate::world::USER;

type Answer = Result<Done, DoneError>;

pub async fn seen(house: &House, kind: AlertKind) -> Seen {
    let what = format!("no alert {kind:?}");
    let is_told = || async { house.alert(kind).await.is_some() };
    house.pass_until(&what, is_told).await;
    Seen::from(&house.alert(kind).await.unwrap())
}

pub fn click(service: &Service, seen: &Seen, says: Says) -> tokio::task::JoinHandle<Answer> {
    let (runner, seen) = (service.runner.clone(), seen.clone());
    tokio::spawn(async move { runner.done(USER, seen, says).await })
}

/// The user chooses "Done" for the open alert of this kind.
pub async fn done(house: &House, service: &Service, kind: AlertKind, says: Says) -> Answer {
    let seen = seen(house, kind).await;
    house.answered(click(service, &seen, says)).await
}

/// The same, and the user says yes to the numbers that they are asked with.
pub async fn done_for_sure(house: &House, service: &Service, kind: AlertKind) -> Answer {
    let numbers = match done(house, service, kind, Says::Gone).await {
        Err(DoneError::DoesNotFit(numbers)) => numbers,
        Err(DoneError::PositionUnknown) => Vec::new(),
        answer => return answer,
    };
    done(house, service, kind, Says::GoneForSure(numbers)).await
}

fn does_not_fit(holds: i64, would_count: i64) -> Answer {
    Err(DoneError::DoesNotFit(unfit((holds, would_count, 0))))
}

/// The user also has 75 units of their own, and has exited in the app what the alert
/// names.
#[tokio::test]
async fn units_that_the_user_has_exited_are_not_exited_again() {
    let (house, service) = one_refused("done_exited").await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    sell_by_hand(&house);
    house.looked_at().await;

    // Nobody can see that the others are their own.
    let kind = AlertKind::ExitNeeded;
    let answer = done(&house, &service, kind, Says::Gone).await;
    assert_eq!(answer, does_not_fit(150, 75));
    assert_eq!(house.until_alert(kind).await.alert.units, Some(75));
    assert_eq!(house.held("F1").await, 150);
    let sure = Says::GoneForSure(unfit((150, 75, 0)));
    let answer = done(&house, &service, kind, sure).await;

    assert_eq!(answer, Ok(Done::default()));
    all_is_over(&house, 75, 150).await;
    // The lead closes the rest.
    house.lead(Side::Sell, 75);
    until_position(&house, 75).await;
    all_is_over(&house, 0, 75).await;
}

#[tokio::test]
async fn units_that_are_still_there_stay_named() {
    let (house, service) = one_refused("done_there").await;
    let kind = AlertKind::ExitNeeded;
    let told = house.until_alert(kind).await;

    let answer = done(&house, &service, kind, Says::Gone).await;

    assert_eq!(answer, does_not_fit(150, 75));
    assert_eq!(house.until_alert(kind).await, told);
    let answer = done(&house, &service, kind, Says::StillThere).await;
    assert_eq!(answer, Err(DoneError::StillOpen));
    // The user exits them now, and needs to say nothing about numbers.
    sell_by_hand(&house);
    let answer = done(&house, &service, kind, Says::Gone).await;
    assert_eq!(answer, Ok(Done::default()));
    all_is_over(&house, 75, 75).await;
}

/// Turning on again names what the old book still counted.
#[tokio::test]
async fn units_of_a_setup_that_is_off_are_named_by_no_later_alert() {
    let (house, service) = one_refused("done_off").await;
    turn_off(&house).await;
    house.lead(Side::Sell, 75);
    let kind = AlertKind::ExitNeeded;
    let is_named = || async { house.alert(kind).await.unwrap().alert.units == Some(150) };
    house.pass_until("the others are not named", is_named).await;
    house.lead_of("F1", INSTRUMENT, Side::Sell, 150);

    let answer = done(&house, &service, kind, Says::Gone).await;

    assert_eq!(answer, Ok(Done::default()));
    house.answered(service.begin(false)).await.unwrap();
    house.looked_at().await;
    assert_eq!(house.alerts().await, []);
    assert_eq!((house.held("F1").await, house.position("F1")), (0, 0));
}

/// F1 holds 150, and Cirrus does not know what became of the exit of 75.
async fn one_lost(name: &str) -> (House, Service, String) {
    let (house, service) = House::holding(name, &["F1"], 150).await;
    let state = OrderState::Unknown;
    house.fake().script(Behaviour::UnknownSlice { state });
    house.lead(Side::Sell, 75);
    until_open(&house, AlertKind::UnknownResult, true).await;
    house.fake().clear_script();
    let tag = house.orders_of("F1")[1].order_tag.clone();
    (house, service, tag)
}

/// The user has exited them, and only then it becomes clear what the order did.
#[tokio::test]
async fn an_exit_that_is_done_sells_nothing_whatever_became_of_it() {
    for (name, end, position) in [
        ("rejected", Settlement::Rejected, 75),
        ("filled", Settlement::Filled, 0),
    ] {
        let (house, service, tag) = one_lost(&format!("done_{name}")).await;
        sell_by_hand(&house);
        let kind = AlertKind::UnknownResult;

        let answer = done(&house, &service, kind, Says::Gone).await;

        assert_eq!(answer, Ok(Done::default()), "{name}");
        let sent = house.sends();
        assert_eq!(house.held("F1").await, 75, "{name}");
        house.fake().settle(&tag, end);
        house.pass(GIVEN_UP).await;
        house.looked_at().await;
        assert_eq!((house.sends(), house.position("F1")), (sent, position));
        let closed = house.alert(AlertKind::LeftBehindClosed).await;
        let too_much = house.alert(AlertKind::ExitedTooMuch).await;
        let is_told = (closed.is_some(), too_much.is_some());
        assert_eq!(is_told, (position == 0, position == 0), "{name}");
        if let Some(closed) = closed {
            let text = closed.alert.text;
            assert!(
                text.contains("after you had chosen \"Done\" for it"),
                "{text}"
            );
        }
        // The setup counts them until the user says what the order has sold.
        assert_eq!(house.held("F1").await, 75, "{name}");
        if let Some(told) = too_much {
            assert_eq!(told.alert.uncounted, 75);
            let kind = AlertKind::ExitedTooMuch;
            let answer = done(&house, &service, kind, Says::Gone).await;
            assert_eq!(answer, Ok(Done::default()));
            assert_eq!(house.held("F1").await, 0);
            let kind = AlertKind::LeftBehindClosed;
            let answer = done(&house, &service, kind, Says::Gone).await;
            assert_eq!(answer, Ok(Done::default()));
        }
        assert_eq!(house.alerts().await, [], "{name}");
        house.lead(Side::Sell, 75);
        house.until_held("F1", 0).await;
        house.pass(GIVEN_UP).await;
        assert_eq!(house.position("F1"), 0, "{name}");
    }
}

/// The user has seen units go, and it was the lost order that had sold them. Nobody has
/// exited any by hand, so the setup still has the right number.
#[tokio::test]
async fn units_that_no_order_has_closed_twice_stay_in_the_book() {
    let (house, service, tag) = one_lost("done_same").await;
    let kind = AlertKind::UnknownResult;
    let answer = done_for_sure(&house, &service, kind).await;
    assert_eq!(answer, Ok(Done::default()));
    house.fake().settle(&tag, Settlement::Filled);

    let told = done(&house, &service, AlertKind::ExitedTooMuch, Says::StillThere).await;

    assert_eq!(told, Ok(Done::default()));
    assert_eq!((house.held("F1").await, house.position("F1")), (75, 75));
    let kind = AlertKind::LeftBehindClosed;
    let answer = done(&house, &service, kind, Says::Gone).await;
    assert_eq!(answer, Ok(Done::default()));
    house.looked_at().await;
    assert_eq!(house.alerts().await, []);
    house.lead(Side::Sell, 75);
    until_position(&house, 0).await;
    all_is_over(&house, 0, 0).await;
}

/// The alert about one exit is done, and nobody knows what became of another.
#[tokio::test]
async fn units_that_another_exit_may_have_sold_are_named_in_the_answer() {
    let (house, service, _) = one_lost("done_both").await;
    house.fake().script(refused());
    house.lead(Side::Sell, 75);
    let kind = AlertKind::ExitNeeded;
    seen(&house, kind).await;
    house.fake().clear_script();
    sell_by_hand(&house);

    let answer = done(&house, &service, kind, Says::Gone).await.unwrap();

    let [left] = answer.in_doubt.as_slice() else {
        panic!("{answer:?}");
    };
    let lost = house.exits("F1").await.remove(0);
    assert_eq!(lost.state, CopyState::Unknown);
    assert_eq!((&left.copy_id, left.units), (&lost.id, 75));
    let told = house.until_alert(AlertKind::UnknownResult).await.alert;
    assert_eq!(told.units, Some(75));
    sell_by_hand(&house);
    let kind = AlertKind::UnknownResult;
    let answer = done(&house, &service, kind, Says::Gone).await;
    assert_eq!(answer, Ok(Done::default()));
    all_is_over(&house, 0, 0).await;
}

#[tokio::test]
async fn two_clicks_and_an_alert_that_has_changed() {
    let (house, service) = one_refused("done_twice").await;
    let kind = AlertKind::ExitNeeded;
    let first = seen(&house, kind).await;
    house.fake().script(refused());
    house.lead(Side::Sell, 75);
    let is_more = || async {
        let told = house.alert(kind).await;
        told.is_some_and(|told| told.alert.units == Some(150))
    };
    house.pass_until("no more is named", is_more).await;
    house.fake().clear_script();
    let answer = house.answered(click(&service, &first, Says::Gone));
    assert_eq!(answer.await, Err(DoneError::Changed));

    let now = seen(&house, kind).await;
    house.lead_of("F1", INSTRUMENT, Side::Sell, 150);
    let clicks = [Says::Gone, Says::Gone].map(|says| click(&service, &now, says));
    let mut answers = Vec::new();
    for click in clicks {
        answers.push(house.answered(click).await);
    }

    let expected = [Ok(Done::default()), Err(DoneError::NotFound)];
    assert!(
        expected.iter().all(|one| answers.contains(one)),
        "{answers:?}"
    );
    all_is_over(&house, 0, 0).await;
}

/// Nobody knows yet what the account will hold.
#[tokio::test]
async fn nothing_is_done_while_an_order_is_on_its_way() {
    let (house, service, _) = one_lost("done_waits").await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRequest(gate.clone()));
    house.lead(Side::Sell, 75);
    house.until_reached(&gate).await;
    let kind = AlertKind::UnknownResult;

    let answer = done(&house, &service, kind, Says::GoneForSure(Vec::new())).await;

    assert_eq!(answer, Err(DoneError::NotYet(NotYet::OnItsWay)));
    gate.open();
    house
        .pass_until("the exit is not over", || async {
            house.open_copies().await.is_empty()
        })
        .await;
    assert_eq!(house.until_alert(kind).await.alert.units, Some(75));
}

/// The service is killed while it reads the position. Whoever asks again gets the same
/// answer as before, also on another day.
#[tokio::test]
async fn a_restart_does_not_do_half_of_it() {
    let (house, service) = one_refused("done_killed").await;
    sell_by_hand(&house);
    let kind = AlertKind::ExitNeeded;
    let told = seen(&house, kind).await;
    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRead(gate.clone()));
    let asked = click(&service, &told, Says::Gone);
    house.until_reached(&gate).await;
    service.kill();
    asked.abort();
    house.fake().clear_script();
    // What is owed is asked for again after a start.
    house.fake().script(refused());
    gate.open();
    house.world.time.pass(LEASE);
    let service = house.start().await;
    in_charge(&service).await;
    assert_eq!(house.held("F1").await, 150);
    house.world.time.pass(house.until_midnight() + 60);
    house.looked_at().await;
    house
        .pass_until("the exit was not refused again", || async {
            house.alert(kind).await.is_some() && house.open_copies().await.is_empty()
        })
        .await;

    let answer = done(&house, &service, kind, Says::Gone).await;

    assert_eq!(answer, Ok(Done::default()));
    house.looked_at().await;
    assert_eq!((house.held("F1").await, house.position("F1")), (75, 75));
    assert!(house.alert(kind).await.is_none());
}

/// The broker needs a login, so nobody can say what the account holds.
#[tokio::test]
async fn the_user_can_be_sure_when_the_position_cannot_be_read() {
    let (house, service) = one_refused("done_away").await;
    house.change_account("F1", |row| row.status = "login_required");
    house.looked_at().await;
    let kind = AlertKind::ExitNeeded;

    let answer = done(&house, &service, kind, Says::Gone).await;
    assert_eq!(answer, Err(DoneError::PositionUnknown));

    sell_by_hand(&house);
    let answer = done(&house, &service, kind, Says::GoneForSure(Vec::new())).await;
    assert_eq!(answer, Ok(Done::default()));
    house.change_account("F1", |row| row.status = "ready");
    house.looked_at().await;
    all_is_over(&house, 75, 75).await;
}

/// The setups were turned off with the old login, and the alert names all they count.
#[tokio::test]
async fn everything_is_done_after_the_access_was_removed() {
    let (house, service) = one_refused("done_access").await;
    remove(&house).await;
    let kind = AlertKind::AccessRemoved;
    let answer = done(&house, &service, kind, Says::GoneForSure(Vec::new())).await;
    assert_eq!(answer, Err(DoneError::ClosesItself));
    house.world.logged_in(USER).await;
    until_text(&house, BACK).await;
    let answer = done(&house, &service, kind, Says::Gone).await;
    assert_eq!(answer, does_not_fit(150, 0));
    house.lead_of("F1", INSTRUMENT, Side::Sell, 150);

    let answer = done(&house, &service, kind, Says::Gone).await;

    assert_eq!(answer, Ok(Done::default()));
    house.looked_at().await;
    assert_eq!(house.alerts().await, []);
    assert_eq!(house.setup().await.state, SetupState::Off);
    house.answered(service.begin(false)).await.unwrap();
    assert_eq!(house.alerts().await, []);
}

/// F1 has 150 units copied as sold ones, and 300 of the user's own. The lead buys back
/// 75 of its own 150. No exit can tell the copied ones from the others, so none is sent,
/// also not later. The text names all that the setup counts no more, and the user who
/// does what it says has their own units afterwards.
#[tokio::test]
async fn everything_is_named_that_leaves_the_book_when_the_position_has_turned() {
    let (house, service) = House::on("done_turned", &["F1"]).await;
    house.lead(Side::Sell, 150);
    house.until_held("F1", -150).await;
    house.lead_of("F1", INSTRUMENT, Side::Buy, 300);
    house.looked_at().await;
    let sent = house.sends();

    house.lead(Side::Buy, 75);

    let kind = AlertKind::PositionTurned;
    let text = {
        until_open(&house, kind, true).await;
        house.alert(kind).await.unwrap().alert.text
    };
    let named = "150 units of I1 in account F1 (sold, to be bought back)";
    for part in [
        named,
        "nothing buys back any of them",
        "together with units of your own",
    ] {
        assert!(text.contains(part), "{part}: {text}");
    }
    assert_eq!((house.held("F1").await, house.sends()), (0, sent));
    house.lead_of("F1", INSTRUMENT, Side::Buy, 150);
    let answer = done(&house, &service, kind, Says::Gone).await;
    assert_eq!(answer, Ok(Done::default()));
    house.lead(Side::Buy, 75);
    house.looked_at().await;
    assert_eq!((house.position("F1"), house.sends()), (300, sent));
    assert_eq!(house.alerts().await, []);
}

/// Such an alert names nothing that a book counts, so no position is needed.
#[tokio::test]
async fn an_alert_without_units_of_a_book_is_done_without_an_access() {
    let (house, service) = House::holding("done_closes", &["F1"], 75).await;
    turn_off(&house).await;
    house.answered(service.begin(true)).await.unwrap();
    until_open(&house, AlertKind::LeftBehind, true).await;
    remove(&house).await;

    let answer = done(&house, &service, AlertKind::LeftBehind, Says::Gone).await;

    assert_eq!(answer, Ok(Done::default()));
    assert!(house.alert(AlertKind::LeftBehind).await.is_none());
}
