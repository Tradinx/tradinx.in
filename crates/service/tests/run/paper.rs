//! Copying to paper accounts only.

use tradinx::run::TurnOnError;
use tradinx_core::{CopyState, SetupState, Side, SkipReason};

use crate::house::*;

/// A real one, one that nobody knows, almost the right word, and none at all.
const NOT_PAPER: [Option<&str>; 5] = [
    Some("some-broker"),
    Some("new_kind"),
    Some("Paper"),
    Some(""),
    None,
];

fn use_broker(house: &House, name: &str, broker: Option<&str>) {
    house.change_account(name, |row| row.broker = broker.map(String::from));
}

#[tokio::test]
async fn a_real_follower_is_not_turned_on() {
    let mut house = House::new("paper_real", &["F1", "F2"]).await;
    house.paper_only = true;
    let service = house.start().await;
    in_charge(&service).await;
    for broker in NOT_PAPER {
        // What was read before does not count.
        use_broker(&house, "F2", Some("paper"));
        house.looked_at().await;
        use_broker(&house, "F2", broker);
        let error = TurnOnError::OnlyPaper(account("F2"));
        assert_eq!(service.refusal("S1").await, error, "{broker:?}");
    }
    assert_eq!(house.setup().await.state, SetupState::Off);
    assert_eq!(house.book().await, None);

    use_broker(&house, "F2", Some("paper"));
    house.turn_on(&service, "S1").await;
    house.lead(Side::Buy, 75);
    house.until_held("F2", 75).await;
}

/// Nothing is sent for the lead.
#[tokio::test]
async fn the_lead_may_be_a_real_account() {
    let mut house = House::new("paper_lead", &["F1"]).await;
    house.paper_only = true;
    use_broker(&house, "L1", Some("some-broker"));
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
}

/// The setup was turned on while real accounts were allowed.
#[tokio::test]
async fn a_setting_changed_while_the_setup_is_on_stops_real_entries() {
    for (index, broker) in NOT_PAPER.into_iter().enumerate() {
        let name = format!("paper_changed_{index}");
        let (mut house, service) = House::holding(&name, &["F1", "F2"], 75).await;
        service.stop().await;
        use_broker(&house, "F1", broker);
        house.paper_only = true;
        let service = house.start().await;
        in_charge(&service).await;
        let before = house.orders_of("F1").len();

        house.lead(Side::Buy, 75);
        house.until_held("F2", 150).await;
        house
            .until("the entry has not ended", || async {
                house.open_copies().await.is_empty()
            })
            .await;

        let entry = house.entries("F1").await.remove(1);
        let why = (entry.state, entry.reason);
        assert_eq!(why, (CopyState::Skipped, Some(SkipReason::OnlyPaper)));
        assert_eq!(house.orders_of("F1").len(), before);
        // What it holds from before is still closed with the lead.
        house.lead(Side::Sell, 150);
        for follower in ["F1", "F2"] {
            house.until_held(follower, 0).await;
        }
    }
}
