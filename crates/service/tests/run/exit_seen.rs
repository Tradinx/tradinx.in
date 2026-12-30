//! "Exit now" and "Done" go by what the user has read. When it is something else by
//! then, or when the account does not have what the setups count, they are asked again.

use tradinx::alerts::AlertKind;
use tradinx::run::{Done, DoneError, ExitNowError, Says, Seen};
use tradinx_core::{Book, OrderState, Setup, SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, Settlement};

use crate::done::{click, done, seen};
use crate::exit_now::{
    confirmed, exit_seen, pressed, refused, to_exit, unfit, units, until_position,
};
use crate::house::*;
use crate::repeats::{turn_off, GIVEN_UP};
use crate::taking_over::by_hand;
use crate::unreadable::until_open;
use crate::world::USER;

const SIDES: [Side; 2] = [Side::Buy, Side::Sell];

fn against(side: Side) -> Side {
    match side {
        Side::Buy => Side::Sell,
        Side::Sell => Side::Buy,
    }
}

async fn counted(house: &House) -> i64 {
    house.held("F1").await + by_hand(house).await
}

async fn until_counted(house: &House, units: i64) {
    let what = format!("{units} are not counted");
    let is_so = || async { counted(house).await == units && house.open_copies().await.is_empty() };
    house.pass_until(&what, is_so).await;
}

/// F1 has 150 units copied on this side, beside `own` ones of the user's own with their
/// sign. Those on the other side come later: with them nothing would have been copied.
async fn copied(name: &str, side: Side, own: i64) -> (House, Service) {
    let (house, service) = House::on(name, &["F1"]).await;
    let of_own = if own > 0 { Side::Buy } else { Side::Sell };
    let is_before = own != 0 && of_own == side;
    if is_before {
        has_traded(&house, of_own, own.abs()).await;
    }
    house.lead(side, 150);
    until_counted(&house, 150 * side.sign()).await;
    if own != 0 && !is_before {
        has_traded(&house, of_own, own.abs()).await;
    }
    (house, service)
}

/// The user, two minutes ago.
async fn has_traded(house: &House, side: Side, units: i64) {
    house.lead_of("F1", INSTRUMENT, side, units);
    house.looked_at().await;
    house.pass_with_looks(120).await;
}

/// The same, and the exit of 75 of them was refused a while ago.
async fn one_due(name: &str, side: Side, own: i64) -> (House, Service) {
    let (house, service) = copied(name, side, own).await;
    house.fake().script(refused());
    house.lead(against(side), 75);
    until_open(&house, AlertKind::ExitNeeded, true).await;
    house.fake().clear_script();
    house.pass_with_looks(120).await;
    (house, service)
}

/// The user reads that 75 have no known result and that 75 others are open. They exit
/// the first ones, and then it turns out that these had never been closed.
#[tokio::test]
async fn no_more_is_exited_than_the_user_has_read() {
    for side in SIDES {
        let name = format!("seen_more_{side:?}");
        let (house, service) = copied(&name, side, 75 * side.sign()).await;
        let state = OrderState::Unknown;
        house.fake().script(Behaviour::UnknownSlice { state });
        house.lead(against(side), 75);
        let lost = seen(&house, AlertKind::UnknownResult).await;
        house.fake().clear_script();
        let orders = house.orders_of("F1");
        let tag = orders.last().unwrap().order_tag.clone();
        turn_off(&house).await;
        house.lead(against(side), 75);
        let due = seen(&house, AlertKind::ExitNeeded).await;
        assert_eq!(due.units, Some(75));
        house.lead_of("F1", INSTRUMENT, against(side), 75);
        house.fake().settle(&tag, Settlement::Rejected);
        let is_more = || async { to_exit(&house).await.units == Some(150) };
        house.pass_until("no more is named", is_more).await;
        let sent = house.sends();

        let answer = house.answered(exit_seen(&service, &due, Vec::new())).await;
        // An alert of another kind names all of them now.
        assert_eq!(answer, Err(ExitNowError::NotFound));
        let answer = house.answered(click(&service, &lost, Says::Gone)).await;
        assert_eq!(answer, Err(DoneError::NotFound));
        for text in [
            DoneError::NotFound.to_string(),
            ExitNowError::NotFound.to_string(),
        ] {
            assert!(text.contains("other alerts of this position"), "{text}");
        }

        house.pass(GIVEN_UP).await;
        assert_eq!(house.sends(), sent, "{side:?}");
        assert_eq!(house.position("F1"), 150 * side.sign());
        assert_eq!(counted(&house).await, 150 * side.sign());
    }
}

/// The same alert names more than it did when the user read it.
#[tokio::test]
async fn an_alert_that_has_changed_is_read_again_first() {
    for side in SIDES {
        let (house, service) = one_due(&format!("seen_changed_{side:?}"), side, 0).await;
        let read = to_exit(&house).await;
        house.fake().script(refused());
        house.lead(against(side), 75);
        let is_more = || async { to_exit(&house).await.units == Some(150) };
        house.pass_until("no more is named", is_more).await;
        house.fake().clear_script();
        let sent = house.sends();

        let answer = house.answered(exit_seen(&service, &read, Vec::new())).await;

        assert_eq!(answer, Err(ExitNowError::Changed));
        house.pass(GIVEN_UP).await;
        assert_eq!(house.sends(), sent, "{side:?}");
        let answer = pressed(&house, &service).await;
        assert_eq!(units(&answer), Some(150 * side.sign()));
        until_position(&house, 0).await;
    }
}

/// The user's own units on the other side hide copied ones that are still open.
#[tokio::test]
async fn units_that_the_account_does_not_show_are_asked_about() {
    for side in SIDES {
        for (own, is_off) in [(75, false), (75, true), (30, false)] {
            let name = format!("seen_hidden_{side:?}_{own}_{is_off}");
            let (house, service) = one_due(&name, side, -own * side.sign()).await;
            if is_off {
                turn_off(&house).await;
            }

            let numbers = ((150 - own) * side.sign(), 150 * side.sign(), 0);
            let answer = confirmed(&house, &service, numbers).await;

            assert_eq!(units(&answer), Some(75 * side.sign()), "{name}");
            until_position(&house, (75 - own) * side.sign()).await;
            until_counted(&house, 75 * side.sign()).await;
            assert_eq!(house.alerts().await, [], "{name}");
        }
    }
}

/// Then nothing can go, and all of them stay named.
#[tokio::test]
async fn less_than_a_lot_is_not_exited() {
    let (house, service) = one_due("seen_no_lot", Side::Buy, -120).await;
    let sent = house.sends();

    let answer = confirmed(&house, &service, (30, 150, 0)).await;

    assert_eq!(units(&answer), Some(0));
    let is_told = || async {
        let told = house.alert(AlertKind::ExitNeeded).await;
        told.is_some_and(|told| told.alert.text.contains("less than one lot"))
    };
    house.pass_until("nobody says why not", is_told).await;
    assert_eq!(to_exit(&house).await.units, Some(75));
    house.pass(GIVEN_UP).await;
    assert_eq!((house.sends(), house.position("F1")), (sent, 30));
    assert_eq!(counted(&house).await, 150);
}

/// The lead closes all in two orders. The second exit finds nothing, because 75 units
/// have gone without an order, or because the user has closed them.
#[tokio::test]
async fn units_that_an_exit_of_the_lead_does_not_find_are_told() {
    for side in SIDES {
        for is_closed_by_hand in [false, true] {
            let name = format!("seen_rules_{side:?}_{is_closed_by_hand}");
            let (house, _service) = copied(&name, side, 0).await;
            let product = key(INSTRUMENT).product;
            let gone = -75 * side.sign();
            match is_closed_by_hand {
                true => drop(house.lead_of("F1", INSTRUMENT, against(side), 75)),
                false => house
                    .fake()
                    .change_position("F1", INSTRUMENT, product, gone),
            }
            house.looked_at().await;
            house.lead(against(side), 75);
            until_position(&house, 0).await;
            until_counted(&house, 75 * side.sign()).await;
            assert_eq!(house.alerts().await, []);
            // A flat account is not believed so soon after a fill.
            house.pass_with_looks(120).await;

            house.lead(against(side), 75);

            until_counted(&house, 0).await;
            assert_eq!(house.position("F1"), 0);
            let [told] = <[_; 1]>::try_from(house.alerts().await).unwrap();
            let (kind, part) = match is_closed_by_hand {
                true => (AlertKind::ClosedElsewhere, "closed by an order in"),
                false => (AlertKind::HeldFewer, "they are still open"),
            };
            assert_eq!((told.alert.kind, told.alert.units), (kind, None));
            let units = match side {
                Side::Buy => "75 units of I1 in account F1",
                Side::Sell => "75 units of I1 in account F1 (sold, to be bought back)",
            };
            let text = &told.alert.text;
            assert!(text.contains(units) && text.contains(part), "{text}");
        }
    }
}

/// F1 has left the setup of L1 with 75 copied units, which are to be exited. In another
/// setup it has copied 150 of L2.
pub async fn in_another_setup(name: &str, side: Side) -> (House, Service) {
    let house = House::new(name, &["F1", "F3"]).await;
    house.add(&setup("S2", "L2", &["F2"])).await;
    let service = house.start().await;
    in_charge(&service).await;
    for id in ["S1", "S2"] {
        house.turn_on(&service, id).await;
    }
    house.lead(side, 75);
    until_counted(&house, 75 * side.sign()).await;
    let copying = house.setup().await.followers;
    let leave = |setup: &mut Setup| setup.followers.retain(|row| row.account.0 != "F1");
    house.change_setup(leave).await;
    let before = house.store().setup(USER, "S2").await.unwrap().unwrap();
    let after = Setup {
        followers: copying[..1].to_vec(),
        ..before.clone()
    };
    let changed = house.store().change_setup(USER, &before, &after).await;
    changed.unwrap();
    house.looked_at().await;
    house.lead_of("L2", INSTRUMENT, side, 150);
    until_position(&house, 225 * side.sign()).await;
    house.lead(against(side), 75);
    until_open(&house, AlertKind::ExitNeeded, true).await;
    let is_over = || async { house.position("F3") == 0 && house.open_copies().await.is_empty() };
    house.pass_until("the others are not done", is_over).await;
    (house, service)
}

/// The user has exited the 75 in the app of the broker, and chooses "Exit now" instead of
/// "Done". What is there was copied by the other setup, and its lead still holds it.
#[tokio::test]
async fn units_of_another_setup_are_not_exited() {
    for side in SIDES {
        let name = format!("seen_other_{side:?}");
        let (house, service) = in_another_setup(&name, side).await;
        house.lead_of("F1", INSTRUMENT, against(side), 75);
        house.looked_at().await;
        let sent = house.sends();

        let numbers = (150 * side.sign(), 225 * side.sign(), 75);
        let answer = confirmed(&house, &service, numbers).await;

        assert_eq!(units(&answer), Some(0), "{side:?}");
        let is_told = || async {
            let told = house.alert(AlertKind::ExitNeeded).await;
            told.is_some_and(|told| told.alert.text.contains("copied by another setup"))
        };
        house.pass_until("nobody says why not", is_told).await;
        house.pass(GIVEN_UP).await;
        let is = (house.sends(), house.position("F1"));
        assert_eq!(is, (sent, 150 * side.sign()));
        let answer = done(&house, &service, AlertKind::ExitNeeded, Says::Gone).await;
        assert_eq!(answer, Ok(Done::default()));
        assert_eq!(counted(&house).await, 0);
    }
}

/// Both setups have 75 to exit, and one alert names them.
#[tokio::test]
async fn each_setup_exits_only_its_own_part() {
    for side in SIDES {
        let (house, service) = in_another_setup(&format!("seen_two_{side:?}"), side).await;
        house.fake().script(refused());
        house.lead_of("L2", INSTRUMENT, against(side), 75);
        let is_both = || async { to_exit(&house).await.units == Some(150) };
        house.pass_until("not both are named", is_both).await;
        house.fake().clear_script();

        let answer = pressed(&house, &service).await.unwrap();

        let asked = answer.iter().map(|one| (one.setup_id.as_str(), one.units));
        let mut asked: Vec<_> = asked.collect();
        asked.sort();
        assert_eq!(asked, [("S1", 75), ("S2", 75)], "{side:?}");
        until_position(&house, 75 * side.sign()).await;
        until_counted(&house, 0).await;
        let held = |book: Book| book.held.iter().map(|row| row.units).sum::<i64>();
        let other = house.store().book(USER, "S2").await.unwrap().map(held);
        assert_eq!(other, Some(75 * side.sign()));
        house.looked_at().await;
        assert_eq!(house.alert(AlertKind::ExitNeeded).await, None);
    }
}

/// The user has exited them in the app, and chooses "Exit now" all the same. The
/// others are their own, and only the orders can tell that.
#[tokio::test]
async fn orders_that_the_user_has_placed_since_are_asked_about() {
    for side in SIDES {
        let name = format!("seen_orders_{side:?}");
        let (house, service) = one_due(&name, side, 75 * side.sign()).await;
        house.lead_of("F1", INSTRUMENT, against(side), 75);
        house.looked_at().await;
        let sent = house.sends();

        let read = to_exit(&house).await;
        let answer = house.answered(exit_seen(&service, &read, Vec::new())).await;

        let first = unfit((150 * side.sign(), 150 * side.sign(), 75));
        assert_eq!(answer, Err(ExitNowError::DoesNotFit(first.clone())));
        // The numbers that they say yes to are not the ones of now.
        house.lead_of("F1", INSTRUMENT, against(side), 75);
        house.looked_at().await;
        let answer = house.answered(exit_seen(&service, &read, first)).await;
        let now = unfit((75 * side.sign(), 150 * side.sign(), 150));
        assert_eq!(answer, Err(ExitNowError::DoesNotFit(now)));
        house.pass(GIVEN_UP).await;
        let is = (house.sends(), house.position("F1"));
        assert_eq!(is, (sent, 75 * side.sign()));
        assert_eq!(to_exit(&house).await, read);
    }
}

/// They had closed units of their own before these were to be exited.
#[tokio::test]
async fn orders_from_before_that_are_no_reason_to_ask() {
    let (house, service) = copied("seen_before", Side::Buy, 150).await;
    house.lead_of("F1", INSTRUMENT, Side::Sell, 75);
    house.looked_at().await;
    house.pass_with_looks(120).await;
    house.fake().script(refused());
    house.lead(Side::Sell, 75);
    until_open(&house, AlertKind::ExitNeeded, true).await;
    house.fake().clear_script();

    let answer = pressed(&house, &service).await;

    assert_eq!(units(&answer), Some(75));
    until_position(&house, 150).await;
    until_counted(&house, 75).await;
}

/// The user says yes to numbers, and the account holds something else by then.
#[tokio::test]
async fn done_is_asked_again_when_the_numbers_have_changed() {
    for side in SIDES {
        let name = format!("seen_done_{side:?}");
        let (house, service) = one_due(&name, side, 75 * side.sign()).await;
        let kind = AlertKind::ExitNeeded;
        let does_not_fit = |holds: i64| {
            let numbers = unfit((holds * side.sign(), 75 * side.sign(), 0));
            Err(DoneError::DoesNotFit(numbers))
        };
        let answer = done(&house, &service, kind, Says::Gone).await;
        assert_eq!(answer, does_not_fit(225));
        house.lead_of("F1", INSTRUMENT, against(side), 75);

        let sure = Says::GoneForSure(unfit((225 * side.sign(), 75 * side.sign(), 0)));
        let answer = done(&house, &service, kind, sure).await;

        assert_eq!(answer, does_not_fit(150));
        assert_eq!(counted(&house).await, 150 * side.sign());
        let sure = Says::GoneForSure(unfit((150 * side.sign(), 75 * side.sign(), 0)));
        let answer = done(&house, &service, kind, sure).await;
        assert_eq!(answer, Ok(Done::default()));
        assert_eq!(counted(&house).await, 75 * side.sign());
    }
}

/// It is what the user wanted, and no order that was too late.
#[tokio::test]
async fn an_exit_that_was_asked_for_with_the_setup_off_leaves_no_alert() {
    let (house, service) = one_due("seen_quiet", Side::Buy, 0).await;
    turn_off(&house).await;

    pressed(&house, &service).await.unwrap();

    until_position(&house, 75).await;
    until_counted(&house, 75).await;
    house.pass(GIVEN_UP).await;
    assert_eq!(house.alerts().await, []);
    assert_eq!(house.setup().await.state, SetupState::Off);
    let gone = Seen {
        units: Some(75),
        ..to_exit(&house).await
    };
    let answer = house.answered(exit_seen(&service, &gone, Vec::new())).await;
    assert_eq!(answer, Err(ExitNowError::NotFound));
}
