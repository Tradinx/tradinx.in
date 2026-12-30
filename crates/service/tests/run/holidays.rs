//! Days on which a market is closed or open out of its usual hours.

use tradinx::alerts::AlertKind;
use tradinx_core::{CopyState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeInstrument};

use crate::exit_now::refused;
use crate::house::*;
use crate::world::{DAY, HOUR, MINUTE};

const CALENDAR: &str = "/v2/market/calendar";
/// The first day after the weekend.
const MONDAY: &str = "2027-01-18";
const SATURDAY: &str = "2027-01-16";

/// Both contracts are stocks of NSE.
fn on_nse(house: &House) {
    for name in [INSTRUMENT, OTHER] {
        house
            .fake()
            .change_instrument(name, |found: &mut FakeInstrument| {
                found.exchange = "NSE".into();
                found.kind = Some("EQUITY".into());
            });
    }
}

async fn until_read(house: &House, times: usize) {
    house
        .until("the calendar was not read", || async {
            house.requests_to("GET", CALENDAR).len() == times
        })
        .await;
}

/// F1 holds 75 on Friday, and the service has read that Monday is a holiday. Then it
/// stops, and the lead sells. It is started on Monday at 10:30, when Cirrus does not
/// give the calendar. The broker refuses every exit until then.
async fn owed_on_a_holiday(name: &str) -> (House, Service) {
    let house = House::new(name, &["F1"]).await;
    on_nse(&house);
    house
        .fake()
        .add_market_day(MONDAY, "holiday", &["NSE", "BSE"]);
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    let user = crate::world::USER;
    house
        .until("the calendar was not saved", || async {
            house.store().calendar(user).await.unwrap().is_some()
        })
        .await;
    service.stop().await;
    house.lead(Side::Sell, 75);
    house.fake().lose_calendar(true);
    house.world.time.pass(3 * DAY);
    house.fake().script(refused());
    let service = house.start().await;
    in_charge(&service).await;
    house
        .pass_until("the exit was not refused", || async {
            house.alert(AlertKind::ExitNeeded).await.is_some()
                && house.open_copies().await.is_empty()
        })
        .await;
    house.pass(MINUTE).await;
    house.fake().clear_script();
    (house, service)
}

#[tokio::test]
async fn an_exit_that_failed_on_a_holiday_is_sent_again_after_it() {
    let (house, _service) = owed_on_a_holiday("holiday_owed").await;
    let sent = house.sends();
    house.looked_at().await;
    assert_eq!((house.sends(), house.position("F1")), (sent, 75));

    house.world.time.pass(DAY);

    house
        .pass_until("the exit was not sent", || async {
            house.position("F1") == 0
        })
        .await;
    house.until_held("F1", 0).await;
}

/// The calendar can be wrong. The lead trades another contract on that market.
#[tokio::test]
async fn a_fill_of_the_lead_on_a_holiday_lets_the_owed_exit_go() {
    let (house, _service) = owed_on_a_holiday("holiday_proof").await;
    assert_eq!(house.position("F1"), 75);

    house.lead_of("L1", OTHER, Side::Buy, 75);

    house
        .pass_until("the exit was not sent", || async {
            house.position("F1") == 0 && house.open_copies().await.is_empty()
        })
        .await;
    let held = house.book().await.unwrap().held;
    let left: Vec<_> = held.iter().filter(|row| row.units != 0).collect();
    assert_eq!((left.len(), &left[0].key), (1, &key(OTHER)));
    let entry = house.entries("F1").await.pop().unwrap();
    assert_eq!((entry.key, entry.state), (key(OTHER), CopyState::Copied));
}

/// Nobody knows its hours, but the lead has just traded in it.
#[tokio::test]
async fn a_session_on_a_saturday_is_copied() {
    let house = House::new("saturday", &["F1"]).await;
    on_nse(&house);
    house
        .fake()
        .add_market_day(SATURDAY, "special_session", &["NSE", "BSE"]);
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    house.until_tomorrow().await;
    house.world.time.pass(18 * HOUR + 10 * MINUTE);
    in_charge(&service).await;
    house.looked_at().await;
    house.new_stream().await;

    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;

    assert_eq!(house.sends(), 2);
    assert!(house.alert(AlertKind::ExitNeeded).await.is_none());
}

#[tokio::test]
async fn the_calendar_is_read_once_a_day_and_again_after_a_failure() {
    let house = House::new("calendar", &["F1"]).await;
    house.fake().lose_calendar(true);
    let _service = house.start().await;
    until_read(&house, 1).await;
    house.looked_at().await;
    until_read(&house, 1).await;

    house.fake().lose_calendar(false);
    house.pass(5 * MINUTE).await;
    until_read(&house, 2).await;
    house.pass(6 * MINUTE).await;
    house.looked_at().await;
    until_read(&house, 2).await;

    house.until_tomorrow().await;
    until_read(&house, 3).await;
}

/// It is read beside the loop, and until then every day is like any other.
#[tokio::test]
async fn an_exit_does_not_need_the_calendar() {
    let house = House::new("no_calendar", &["F1"]).await;
    house.fake().lose_calendar(true);
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.fake().script(Behaviour::RefuseTimes {
        code: "service_unavailable",
        times: 1,
    });

    house.lead(Side::Sell, 75);

    house
        .pass_until("the exit was not sent", || async {
            house.position("F1") == 0
        })
        .await;
}
