//! What the user can do about copied units that are under another product now.

use tradinx::alerts::{AlertKind, SavedAlert};
use tradinx::run::{Done, ExitNowError, Says};
use tradinx_core::{PositionKey, Product, Side};

use crate::done::done;
use crate::exit_now::{refused, Answer};
use crate::house::*;
use crate::world::USER;

const OTHER_PRODUCT: Product = Product::Carryforward;

fn moved() -> PositionKey {
    PositionKey {
        product: OTHER_PRODUCT,
        ..key(INSTRUMENT)
    }
}

fn there(house: &House) -> i64 {
    house.fake().position("F1", INSTRUMENT, OTHER_PRODUCT)
}

/// The user converts what F1 has copied, and the lead sells.
async fn convert_and_close(house: &House) -> SavedAlert {
    let fake = house.fake();
    fake.change_position("F1", INSTRUMENT, Product::Mis, -75);
    fake.change_position("F1", INSTRUMENT, OTHER_PRODUCT, 75);
    house.lead(Side::Sell, 75);
    let is_told = || async { house.alert(AlertKind::ExitNeeded).await.is_some() };
    house.pass_until("nobody was told", is_told).await;
    house.alert(AlertKind::ExitNeeded).await.unwrap()
}

async fn press(house: &House, service: &Service) -> Answer {
    let runner = service.runner.clone();
    let asked = tokio::spawn(async move {
        let account = account("F1");
        runner.exit_now(USER, "S1", &account, &moved()).await
    });
    house.answered(asked).await
}

#[tokio::test]
async fn neither_button_sells_units_that_were_converted() {
    let (house, service) = House::holding("converted", &["F1"], 75).await;
    let alert = convert_and_close(&house).await;
    assert_eq!(alert.alert.key, Some(moved()));
    let sent = house.sends();

    let answer = press(&house, &service).await;
    assert!(
        matches!(answer, Err(ExitNowError::NothingOpen)),
        "{answer:?}"
    );
    // It stays until the user has looked.
    house.looked_at().await;
    assert!(house.alert(AlertKind::ExitNeeded).await.is_some());
    let answer = done(&house, &service, AlertKind::ExitNeeded, Says::Gone).await;

    assert_eq!(answer, Ok(Done::default()));
    house.looked_at().await;
    assert_eq!(house.alerts().await, []);
    assert_eq!((house.sends(), there(&house)), (sent, 75));
}

/// The setup copies the contract under both products, and the exit of the other one
/// is refused. Both alerts are about the same position.
#[tokio::test]
async fn a_refused_exit_beside_them_sells_its_own_units_only() {
    let (house, service) = House::holding("converted_beside", &["F1"], 75).await;
    let lead = |side| {
        let fake = house.fake();
        fake.lead_fill("L1", INSTRUMENT, OTHER_PRODUCT, side, 75, PRICE);
    };
    lead(Side::Buy);
    let is_copied = || async { there(&house) == 75 && house.open_copies().await.is_empty() };
    house.pass_until("it was not copied", is_copied).await;
    convert_and_close(&house).await;
    house.fake().script(refused());
    lead(Side::Sell);
    let parts = || async {
        let alert = house.alert(AlertKind::ExitNeeded).await;
        let parts = alert.map(|row| row.parts).unwrap_or_default();
        parts.iter().map(|part| part.units).collect::<Vec<_>>()
    };
    let are_both = || async { parts().await.len() == 2 };
    house.pass_until("both are not told", are_both).await;
    house.fake().clear_script();

    let answer = press(&house, &service).await;

    assert_eq!(answer.unwrap().units, 75);
    let is_one = || async { parts().await == [None] };
    house.pass_until("the other alert is gone", is_one).await;
    let is_sold = || async { there(&house) == 75 && house.open_copies().await.is_empty() };
    house
        .pass_until("its own units are not sold", is_sold)
        .await;
    let sent = house.sends();
    house.looked_at().await;
    assert_eq!((house.sends(), there(&house)), (sent, 75));
    assert_eq!(parts().await, [None]);
}
