//! That a stop for the daily loss is neither forgotten nor left untold.

use mongodb::bson::doc;
use rust_decimal_macros::dec;
use tradinx_core::Side;

use crate::daily_loss::{holding, limited, turn_off, turn_on_again, until_paused};
use crate::house::*;
use crate::world::USER;

/// The results of F1 cannot be saved, or can again.
async fn refuse_f1(house: &House, is_refused: bool) {
    let validator = match is_refused {
        true => doc! { "day.account": { "$ne": "F1" } },
        false => doc! {},
    };
    let command = doc! { "collMod": "days", "validator": validator };
    house.world.db.raw.run_command(command).await.unwrap();
}

/// F1 has lost 600 with an earlier book and loses 450 with this one. The save of
/// that fails while F2 of another setup is stopped in the same look.
#[tokio::test]
async fn a_save_that_fails_makes_nobody_forget_a_loss() {
    let (house, service) = holding("stop_save", &["F1"]).await;
    house.price(dec!(92));
    house.looked_at().await;
    turn_off(&house).await;
    turn_on_again(&house, &service).await;
    let mut next = setup("S2", "L2", &["F2"]);
    limited(&mut next);
    next.followers[0].daily_loss = dec!(400);
    house.add(&next).await;
    house.turn_on(&service, "S2").await;
    house.lead_of("L1", OTHER, Side::Buy, 75);
    house.lead_of("L2", OTHER, Side::Buy, 75);
    house
        .until("the new units are not held", || async {
            let both = [house.entries("F1").await, house.entries("F2").await];
            let last = both.iter().filter_map(|entries| entries.last());
            last.filter(|entry| entry.key == key(OTHER) && entry.filled_units == 75)
                .count()
                == 2
        })
        .await;
    house.looked_at().await;
    refuse_f1(&house, true).await;

    house.fake().move_price(OTHER, dec!(94));

    until_paused(&house, "S2", "F2").await;
    house.looked_at().await;
    refuse_f1(&house, false).await;
    until_paused(&house, "S1", "F1").await;
    let days = house.store().days(USER, house.day()).await.unwrap();
    assert_eq!(days.stopped(), [account("F1"), account("F2")].into());
}
