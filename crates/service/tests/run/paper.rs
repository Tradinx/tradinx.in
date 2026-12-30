//! Copying to paper accounts only.

use std::time::Duration;

use tradinx::run::TurnOnError;
use tradinx_core::{Copy, CopyState, SetupState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, Gate};

use crate::house::*;
use crate::logs;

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

/// Only paper accounts may follow, and these have one.
async fn on_paper(name: &str, followers: &[&str]) -> House {
    let mut house = House::new(name, followers).await;
    house.paper_only = true;
    for follower in followers {
        use_broker(&house, follower, Some("paper"));
    }
    house
}

#[tokio::test]
async fn a_real_follower_is_not_turned_on() {
    let house = on_paper("paper_real", &["F1", "F2"]).await;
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
    let house = on_paper("paper_lead", &["F1"]).await;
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
        use_broker(&house, "F2", Some("paper"));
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

async fn paper_house(name: &str) -> (House, Service) {
    let house = on_paper(name, &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    (house, service)
}

/// The second entry, once it has ended.
async fn second_entry(house: &House) -> Copy {
    let is_there = || async { house.entries("F1").await.len() == 2 };
    house.until("there is no second entry", is_there).await;
    let is_over = || async { house.open_copies().await.is_empty() };
    house.pass_until("the entry has not ended", is_over).await;
    house.entries("F1").await.remove(1)
}

/// Just before the lead buys, 20 seconds before, and 600 seconds before while
/// Cirrus refuses every read. What the account holds is closed all the same.
#[tokio::test]
async fn an_account_that_has_become_a_real_one_gets_exits_only() {
    for (index, seconds) in [0, 20, 600].into_iter().enumerate() {
        let (house, _service) = paper_house(&format!("paper_became_{index}")).await;
        let before = house.orders_of("F1").len();
        if seconds == 600 {
            house.fake().script(Behaviour::RefuseReads {
                code: "service_unavailable",
                times: u32::MAX,
            });
        }
        use_broker(&house, "F1", Some("some-broker"));
        house.pass(seconds).await;
        house.lead(Side::Buy, 75);
        let entry = second_entry(&house).await;
        let why = (entry.state, entry.reason);
        let wanted = (CopyState::Skipped, Some(SkipReason::OnlyPaper));
        assert_eq!(why, wanted, "{seconds} s");
        assert_eq!(house.orders_of("F1").len(), before);

        house.fake().clear_script();
        house.lead(Side::Sell, 150);
        let is_flat = || async { house.position("F1") == 0 };
        house.pass_until("the exit did not go", is_flat).await;
    }
}

/// The entry of a second fill waits to know who has a paper account.
#[tokio::test]
async fn an_exit_does_not_wait_for_the_accounts() {
    let mut house = on_paper("paper_exit", &["F1"]).await;
    house.timings.papers_wait = Duration::from_secs(60);
    let service = house.start().await;
    in_charge(&service).await;
    house.turn_on(&service, "S1").await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;

    let gate = Gate::new();
    house.fake().script(Behaviour::HoldRead(gate.clone()));
    house.lead(Side::Buy, 75);
    in_time(gate.reached()).await;
    house.lead(Side::Sell, 150);
    house.until_held("F1", 0).await;
    // The answer is still held, and the entry has not left.
    assert_eq!(house.entries("F1").await.remove(1).sent_at, None);
    gate.open();
}

#[tokio::test]
async fn a_follower_with_two_rows_is_not_turned_on() {
    let house = on_paper("paper_rows", &["F1"]).await;
    house.change_account("F1", |row| {
        row.broker = Some("paper".into());
        row.second_broker = Some("some-broker".into());
    });
    let service = house.start().await;
    in_charge(&service).await;
    let error = TurnOnError::OnlyPaper(account("F1"));
    assert_eq!(service.refusal("S1").await, error);
}

#[tokio::test]
async fn a_follower_that_is_left_out_is_in_the_log_once() {
    logs::begin();
    // No other test has an account with this name.
    let name = "LEFT-OUT";
    let (mut house, service) = House::on("paper_told", &[name]).await;
    use_broker(&house, name, Some("some-broker"));
    house.looked_at().await;
    service.stop().await;
    let before = logs::with(name);
    assert!(!before.iter().any(|line| line.contains("gets no entries")));
    house.paper_only = true;
    let service = house.start().await;
    in_charge(&service).await;
    // A slow database is in the log with the account too.
    let said = || {
        let lines = logs::with(name).into_iter();
        let lines = lines.filter(|line| line.contains("gets no entries"));
        lines.collect::<Vec<_>>()
    };
    let is_told = || async { !said().is_empty() };
    house.pass_until("nothing was said", is_told).await;
    house.looked_at().await;
    house.looked_at().await;
    let said = said();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("S1"));
}
