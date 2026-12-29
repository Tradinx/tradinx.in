//! From which price the loss of a day counts, for units that were bought before.
//! Until the first price of a day, Cirrus still sends the close of the day
//! before the last one.

use rust_decimal::Decimal;
use rust_decimal_macros::dec;
use tradinx::alerts::AlertKind;
use tradinx_core::{CopyState, FollowerState, Side};

use crate::daily_loss::{limited, until_paused};
use crate::house::*;
use crate::kept_prices::until_saved;
use crate::world::{DAY, HOUR, MINUTE};

/// Friday, 23:50: F1 has bought 75 at 100, and the last price of the day is 101.
/// The rows have this close of Thursday.
pub async fn on_friday(name: &str, thursday: Decimal) -> (House, Service) {
    let (house, service) = House::at_night(name, &["F1"]).await;
    house.change_setup(limited).await;
    house
        .fake()
        .change_instrument(INSTRUMENT, |found| found.prev_close = thursday);
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    house.price(dec!(101));
    house.looked_at().await;
    assert_eq!(state(&house).await, FollowerState::On);
    until_saved(&house, dec!(101)).await;
    (house, service)
}

/// Monday, about 08:30, and the feed has connected again.
async fn on_monday(house: &House) {
    house.until_tomorrow().await;
    house.world.time.pass(2 * DAY + 8 * HOUR + 30 * MINUTE);
    house.looked_at().await;
    house.new_stream().await;
    house.looked_at().await;
}

/// 10:00. The market has opened, and there was no price yet.
async fn at_ten(house: &House) {
    house.world.time.pass(HOUR + 30 * MINUTE);
    house.looked_at().await;
}

async fn state(house: &House) -> FollowerState {
    house.state_of("S1", "F1").await
}

async fn base(house: &House) -> Decimal {
    house.book().await.unwrap().held[0].day_base_price
}

/// The close of Thursday is no price from which anything was lost today.
#[tokio::test]
async fn nobody_is_stopped_for_the_close_of_two_days_ago() {
    let (house, mut service) = on_friday("close_old", dec!(115)).await;
    on_monday(&house).await;
    assert_eq!(
        (state(&house).await, base(&house).await),
        (FollowerState::On, dec!(101))
    );
    at_ten(&house).await;
    assert_eq!(state(&house).await, FollowerState::On);

    // The official close is not the last price.
    house.fake().first_price(INSTRUMENT, dec!(100), dec!(102));

    house.looked_at().await;
    assert_eq!(
        (state(&house).await, base(&house).await),
        (FollowerState::On, dec!(102))
    );
    let told = service.told();
    assert!(!told.contains(&AlertKind::DailyLoss), "{told:?}");
    house.lead(Side::Buy, 75);
    house.until_held("F1", 150).await;
}

#[tokio::test]
async fn a_loss_is_seen_whatever_the_close_of_two_days_ago_was() {
    let (house, _service) = on_friday("close_low", dec!(90)).await;
    on_monday(&house).await;
    at_ten(&house).await;
    house.fake().first_price(INSTRUMENT, dec!(86), dec!(101));
    until_paused(&house, "S1", "F1").await;
}

/// It was lost on Friday, and nothing on Monday.
#[tokio::test]
async fn a_follower_stopped_for_a_real_loss_goes_on_the_next_day() {
    let (house, _service) = on_friday("close_stopped", dec!(115)).await;
    house.price(dec!(80));
    until_paused(&house, "S1", "F1").await;

    on_monday(&house).await;

    assert_eq!(state(&house).await, FollowerState::On);
    at_ten(&house).await;
    house.fake().first_price(INSTRUMENT, dec!(79), dec!(80));
    house.looked_at().await;
    assert_eq!(
        (state(&house).await, base(&house).await),
        (FollowerState::On, dec!(80))
    );
}

/// The last price of Friday is all that is known then.
#[tokio::test]
async fn a_close_without_a_time_does_not_count() {
    let (house, _service) = on_friday("close_no_time", dec!(115)).await;
    house
        .fake()
        .change_instrument(INSTRUMENT, |found| found.ltp_at = None);
    on_monday(&house).await;
    at_ten(&house).await;
    assert_eq!(
        (state(&house).await, base(&house).await),
        (FollowerState::On, dec!(101))
    );
    house.price(dec!(86));
    until_paused(&house, "S1", "F1").await;
}

/// A late price of the night has the date of Monday and the close of Thursday.
#[tokio::test]
async fn a_price_from_before_the_opening_brings_no_close() {
    let (house, _service) = on_friday("close_midnight", dec!(115)).await;
    house.until_tomorrow().await;
    house.world.time.pass(2 * DAY + 5 * MINUTE);
    house.price(dec!(101));
    house.looked_at().await;
    house.world.time.pass(10 * HOUR);
    house.looked_at().await;
    assert_eq!(
        (state(&house).await, base(&house).await),
        (FollowerState::On, dec!(101))
    );

    house.fake().first_price(INSTRUMENT, dec!(86), dec!(101));

    until_paused(&house, "S1", "F1").await;
}

/// It has the date of Monday and is far below the last one of Friday.
#[tokio::test]
async fn nobody_is_stopped_by_a_price_from_before_the_opening() {
    let (house, _service) = on_friday("close_early", dec!(101)).await;
    on_monday(&house).await;

    house.price(dec!(80));

    house.looked_at().await;
    assert_eq!(state(&house).await, FollowerState::On);
    at_ten(&house).await;
    until_paused(&house, "S1", "F1").await;
}

/// The service was down over the weekend and has kept no price.
#[tokio::test]
async fn after_a_start_the_last_price_of_friday_is_the_base() {
    let (house, service) = on_friday("close_start", dec!(115)).await;
    service.stop().await;
    house.world.time.pass(2 * DAY + 8 * HOUR + 40 * MINUTE);
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    assert_eq!(
        (state(&house).await, base(&house).await),
        (FollowerState::On, dec!(101))
    );
    at_ten(&house).await;
    house.fake().first_price(INSTRUMENT, dec!(86), dec!(101));
    until_paused(&house, "S1", "F1").await;
}

/// F1 sells after the opening and before the right close is known. What it lost
/// with these units counts from the right close too.
#[tokio::test]
async fn units_sold_before_the_first_price_count_from_the_right_close() {
    let (house, _service) = on_friday("close_sold", dec!(90)).await;
    on_monday(&house).await;
    house.world.time.pass(HOUR + 30 * MINUTE);
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;
    let exit = house.exits("F1").await.remove(0);
    assert_eq!(exit.state, CopyState::Copied);

    // Sold at 101, and 116 was the close: 1125 were lost.
    house.fake().first_price(INSTRUMENT, dec!(101), dec!(116));

    until_paused(&house, "S1", "F1").await;
}

/// What the service does between Friday and the first price of Monday.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Down {
    Never,
    /// It starts again before the opening.
    OverNight,
    /// It hears the first price of Monday only at its start.
    OverTheOpening,
}

/// Monday, 10:00. The first price has come with the close of Thursday, which no
/// feed has cleared.
async fn with_a_kept_close(name: &str, thursday: Decimal, price: Decimal, down: Down) -> Monday {
    let (house, service) = on_friday(&format!("{name}_{down:?}"), thursday).await;
    let running = match down {
        Down::Never => {
            on_monday(&house).await;
            at_ten(&house).await;
            house.price(price);
            service
        }
        Down::OverNight => {
            house.until_tomorrow().await;
            service.stop().await;
            house.world.time.pass(2 * DAY + 8 * HOUR + 30 * MINUTE);
            let service = house.start().await;
            in_charge(&service).await;
            house.looked_at().await;
            at_ten(&house).await;
            house.price(price);
            service
        }
        Down::OverTheOpening => {
            service.stop().await;
            house.world.time.pass(2 * DAY + 10 * HOUR + 10 * MINUTE);
            house.price(price);
            let service = house.start().await;
            in_charge(&service).await;
            service
        }
    };
    house.looked_at().await;
    (house, running)
}

type Monday = (House, Service);
const ALL: [Down; 3] = [Down::Never, Down::OverNight, Down::OverTheOpening];

/// Some feeds send a price without a close, and the one of an earlier day stays.
#[tokio::test]
async fn nobody_is_stopped_for_an_old_close_that_comes_with_a_new_price() {
    for down in ALL {
        let monday = with_a_kept_close("kept_high", dec!(115), dec!(101), down);
        let (house, mut service) = monday.await;
        assert_eq!(
            (state(&house).await, base(&house).await),
            (FollowerState::On, dec!(101)),
            "{down:?}"
        );

        // The right one comes with a later price.
        house.fake().first_price(INSTRUMENT, dec!(101), dec!(102));

        house.looked_at().await;
        assert_eq!(
            (state(&house).await, base(&house).await),
            (FollowerState::On, dec!(102)),
            "{down:?}"
        );
        let told = service.told();
        assert!(!told.contains(&AlertKind::DailyLoss), "{told:?}");
    }
}

#[tokio::test]
async fn a_loss_is_seen_although_an_old_close_comes_with_a_new_price() {
    for down in ALL {
        let monday = with_a_kept_close("kept_low", dec!(90), dec!(86), down);
        let (house, _service) = monday.await;
        until_paused(&house, "S1", "F1").await;
    }
}

/// Monday, 10:00. A price of 08:30 has come with the right close too, or not.
async fn seen_early(name: &str, friday: Decimal, close: Decimal) -> [(FollowerState, Decimal); 2] {
    let mut seen = Vec::new();
    for is_early in [false, true] {
        let (house, _service) = on_friday(&format!("{name}_{is_early}"), dec!(115)).await;
        house.price(friday);
        house.looked_at().await;
        house.until_tomorrow().await;
        house.world.time.pass(2 * DAY + 8 * HOUR + 30 * MINUTE);
        house.looked_at().await;
        if is_early {
            house.fake().first_price(INSTRUMENT, dec!(101), close);
        }
        house.looked_at().await;
        // The first price after the opening comes before the next look.
        house.world.time.pass(HOUR + 30 * MINUTE);
        house.fake().first_price(INSTRUMENT, dec!(101), close);
        house.looked_at().await;
        house.looked_at().await;
        seen.push((state(&house).await, base(&house).await));
    }
    seen.try_into().unwrap()
}

/// Exchanges have a session before the opening. What it brings changes nothing.
#[tokio::test]
async fn a_close_counts_although_it_came_first_before_the_opening() {
    let nothing_lost = seen_early("early_high", dec!(116), dec!(101)).await;
    let is_on = |seen: (FollowerState, Decimal)| seen == (FollowerState::On, dec!(101));
    assert!(
        nothing_lost.clone().into_iter().all(is_on),
        "{nothing_lost:?}"
    );

    let lost = seen_early("early_low", dec!(101), dec!(116)).await;
    let until = "2027-01-19".parse().ok();
    let is_paused = |seen| seen == (FollowerState::Paused { until }, dec!(116));
    assert!(lost.clone().into_iter().all(is_paused), "{lost:?}");
}

/// The new close is listed next to the price of Friday first, and the service looks at
/// both before the first price of Monday comes.
#[tokio::test]
async fn a_close_counts_although_it_was_listed_before_its_price() {
    let (house, _service) = on_friday("close_alone", dec!(115)).await;
    house.until_tomorrow().await;
    house.world.time.pass(2 * DAY + 10 * HOUR);
    house.looked_at().await;
    house
        .fake()
        .change_instrument(INSTRUMENT, |found| found.prev_close = dec!(116));
    house.looked_at().await;
    assert_eq!(state(&house).await, FollowerState::On);

    house.price(dec!(101));

    until_paused(&house, "S1", "F1").await;
    assert_eq!(base(&house).await, dec!(116));
}

/// On Friday no close came. The one of Thursday comes for the first time with a price
/// of Monday, 08:30, and nobody can say that it is an old one.
#[tokio::test]
async fn an_old_close_that_comes_first_before_the_opening_is_not_taken() {
    let (house, mut service) = on_friday("early_old", dec!(0)).await;
    on_monday(&house).await;

    house.fake().first_price(INSTRUMENT, dec!(101), dec!(115));

    house.looked_at().await;
    let expected = (FollowerState::On, dec!(101));
    assert_eq!((state(&house).await, base(&house).await), expected);
    // The first price after the opening has the right one.
    house.world.time.pass(HOUR + 30 * MINUTE);
    house.fake().first_price(INSTRUMENT, dec!(100), dec!(102));
    house
        .pass_until("the right close is not taken", || async {
            base(&house).await == dec!(102)
        })
        .await;
    house.looked_at().await;
    assert_eq!(state(&house).await, FollowerState::On);
    let told = service.told();
    assert!(!told.contains(&AlertKind::DailyLoss), "{told:?}");
}

/// The first price that the service hears is of 08:50, far below the close.
#[tokio::test]
async fn a_gap_at_the_opening_is_seen_after_a_start_before_it() {
    let (house, service) = on_friday("early_start", dec!(115)).await;
    service.stop().await;
    house.world.time.pass(2 * DAY + 9 * HOUR);
    house.fake().first_price(INSTRUMENT, dec!(86), dec!(101));
    house.world.time.pass(5 * MINUTE);
    let service = house.start().await;
    in_charge(&service).await;
    house.looked_at().await;
    assert_eq!(state(&house).await, FollowerState::On);
    house.world.time.pass(HOUR);

    house.price(dec!(86));

    until_paused(&house, "S1", "F1").await;
}
