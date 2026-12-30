//! The other commands, one after the other as a user gives them.

use mongodb::bson::doc;
use rust_decimal::Decimal;
use tradinx::alerts::{Alert, AlertKind};
use tradinx::control::wire::{AccountRow, Answer, Applied, Ask, CopyRow, Reason, ShownState};
use tradinx_core::{CopyState, SetupState, Side};
use tradinx_fake_cirrus::{Behaviour, FakeAccount};

use crate::house::{account, in_charge, House, INSTRUMENT, PRICE};
use crate::world::{MINUTE, USER};
use crate::{turn_off, turn_on, Office};

async fn accounts(office: &Office) -> Vec<AccountRow> {
    match office.ask(Ask::Accounts).await {
        Answer::Accounts(rows) => rows,
        other => panic!("{other:?}"),
    }
}

async fn copies(office: &Office) -> Vec<CopyRow> {
    match office.ask(Ask::Copies).await {
        Answer::Copies(rows) => rows,
        other => panic!("{other:?}"),
    }
}

/// Why the only follower gets no entries.
async fn left_out(office: &Office) -> Option<String> {
    match office.ask(Ask::Setups).await {
        Answer::Setups(mut rows) => rows.remove(0).followers.remove(0).left_out,
        other => panic!("{other:?}"),
    }
}

async fn open_units(office: &Office) -> (ShownState, Vec<String>) {
    match office.ask(Ask::Setups).await {
        Answer::Setups(mut rows) => {
            let row = rows.remove(0);
            (row.state, row.left_open.open)
        }
        other => panic!("{other:?}"),
    }
}

#[tokio::test]
async fn the_accounts_say_whether_they_could_follow() {
    let mut house = House::new("ctl_accounts", &["F1"]).await;
    house.paper_only = true;
    let ready = FakeAccount::ready;
    for account in ["L1", "F1"] {
        house.change_account(account, |row| row.broker = Some("paper".into()));
    }
    for account in [
        FakeAccount {
            broker: Some("zerodha".into()),
            ..ready("R1")
        },
        FakeAccount {
            broker: None,
            ..ready("R2")
        },
        FakeAccount {
            broker: Some("paper".into()),
            status: "login_required",
            ..ready("P1")
        },
        FakeAccount {
            broker: Some("paper".into()),
            ..ready("P2")
        },
    ] {
        house.fake().add_account(USER, account);
    }
    let service = house.start().await;
    in_charge(&service).await;
    let office = Office::open(&house, &service);
    let why = |rows: &[AccountRow], id: &str| {
        let row = rows.iter().find(|row| row.id == id).unwrap();
        row.not_a_follower.join(", ")
    };
    let rows = accounts(&office).await;
    assert_eq!(why(&rows, "L1"), "it is the lead of setup S1");
    assert_eq!(why(&rows, "F1"), "it is a follower in setup S1");
    assert_eq!(why(&rows, "R1"), "it is not a paper account");
    assert_eq!(why(&rows, "R2"), "it is not a paper account");
    assert_eq!(why(&rows, "P1"), "it is not logged in to its broker");
    assert_eq!(why(&rows, "P2"), "");
    assert!(rows.iter().find(|row| row.id == "R1").unwrap().can_lead);
}

/// An access token can end before its time.
#[tokio::test]
async fn a_refused_token_is_renewed_once_and_then_a_login_is_needed() {
    let house = House::new("ctl_token", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let office = Office::open(&house, &service);
    let old = house.world.newest_access();
    house.fake().revoke_token(&old);
    assert_eq!(accounts(&office).await.len(), 2);
    assert_ne!(house.world.newest_access(), old);

    // A new one is asked for once a minute at most.
    house.pass(MINUTE).await;
    house.fake().disconnect(USER);
    let refusal = office.refusal(Ask::Accounts).await;
    assert_eq!(refusal.reason, Reason::LoginNeeded, "{}", refusal.text);
    assert!(refusal.text.contains("/auth/start"));
}

#[tokio::test]
async fn a_setup_file_is_created_changed_and_refused_with_the_field() {
    let house = House::new("ctl_apply", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let office = Office::open(&house, &service);
    let apply = |lots: &str, follower: &str| Ask::Apply {
        file: format!(
            r#"{{"id":"S2","lead":"L2","followers":[
                {{"account":"{follower}","multiplier":1,"max_lots":{lots}}}]}}"#
        ),
    };
    let how = |answer| match answer {
        Answer::Applied { setup_id, how } if setup_id == "S2" => how,
        other => panic!("{other:?}"),
    };
    assert_eq!(how(office.ask(apply("5", "F2")).await), Applied::Created);
    assert_eq!(how(office.ask(apply("5", "F2")).await), Applied::Same);
    assert_eq!(how(office.ask(apply("6", "F2")).await), Applied::Changed);
    let bad = office.refusal(apply("-1", "F2")).await;
    assert_eq!(bad.reason, Reason::BadSetup);
    assert_eq!(bad.field.as_deref(), Some("followers[0].max_lots"));
    let used = office.refusal(apply("6", "F1")).await;
    assert_eq!(used.reason, Reason::BadSetup);
    assert_eq!(used.field.as_deref(), Some("followers[0].account"));
    let saved = house.store().setup(USER, "S2").await.unwrap().unwrap();
    assert_eq!(saved.state, SetupState::Off);
    assert_eq!(saved.followers[0].max_lots, Some(6));
}

#[tokio::test]
async fn copies_and_alerts_are_shown_and_open_units_stop_a_turning_off() {
    let house = House::new("ctl_copies", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let office = Office::open(&house, &service);
    assert_eq!(copies(&office).await, []);
    assert_eq!(office.ask(Ask::Alerts).await, Answer::Alerts(Vec::new()));
    let on = house.answered(office.begin(turn_on())).await;
    let nobody = Answer::TurnedOn {
        not_logged_in: Vec::new(),
        loss_not_kept: Vec::new(),
    };
    assert_eq!(on, nobody);

    house.lead(Side::Buy, 75);
    house.until_held("F1", 75).await;
    let is_copied = || async { copies(&office).await[0].state == CopyState::Copied };
    house.pass_until("it is not copied", is_copied).await;
    let rows = copies(&office).await;
    assert_eq!(rows.len(), 1);
    assert_eq!((rows[0].units, rows[0].filled_units), (75, 75));
    assert_eq!(rows[0].instrument, INSTRUMENT);
    // The entry may cost a little more than the lead has paid.
    assert_eq!(rows[0].average_price, Some(PRICE + Decimal::ONE));
    let (state, open) = open_units(&office).await;
    assert_eq!((state, open.len()), (ShownState::On, 1));

    let refusal = office.refusal(turn_off(false)).await;
    assert_eq!(refusal.reason, Reason::HoldsCopied);
    assert!(refusal.text.contains(INSTRUMENT), "{}", refusal.text);
    let off = office.ask(turn_off(true)).await;
    assert!(
        matches!(&off, Answer::TurnedOff { was_on: true, left_open, .. } if left_open.open.len() == 1),
        "{off:?}"
    );
    assert_eq!(open_units(&office).await.0, ShownState::Off);
    // The user would lose sight of them otherwise.
    assert_eq!(office.refusal(turn_on()).await.reason, Reason::HoldsCopied);
}

#[tokio::test]
async fn an_open_alert_is_shown_with_its_text() {
    let house = House::new("ctl_alert", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let office = Office::open(&house, &service);
    let alert = Alert {
        kind: AlertKind::ExitNeeded,
        setup_id: Some("S1".into()),
        account: Some(account("F1")),
        key: None,
        copy_id: None,
        text: "75 units are open. Exit them in your broker's app.".into(),
        units: Some(75),
        cause: None,
        unsaved: Vec::new(),
        is_sold: false,
        lead_holds: None,
        uncounted: 0,
    };
    house.store().raise_alert(USER, &alert).await.unwrap();
    let Answer::Alerts(rows) = office.ask(Ask::Alerts).await else {
        panic!("no alerts");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].kind, alert.kind);
    assert_eq!(rows[0].account.as_deref(), Some("F1"));
    assert_eq!(rows[0].text, alert.text);
}

#[tokio::test]
async fn without_the_database_nothing_is_said_to_be_done() {
    let house = House::new("ctl_away", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let office = Office::open(&house, &service);
    let away = doc! { "errorCode": 91, "closeConnection": false };
    let failing = house.world.db.fail("alwaysOn", "find", away).await;
    for what in [Ask::Setups, Ask::Copies, turn_off(false)] {
        let refusal = office.refusal(what).await;
        assert!(
            matches!(refusal.reason, Reason::NotReady | Reason::Failed),
            "{refusal:?}"
        );
    }
    house.world.db.stop_failing(failing).await;
}

/// It was turned on while real accounts were allowed.
#[tokio::test]
async fn a_follower_that_gets_no_entries_is_shown() {
    for paper_only in [true, false] {
        let mut house = House::new(&format!("ctl_left_{paper_only}"), &["F1"]).await;
        house.paper_only = paper_only;
        house.change_account("F1", |row| row.broker = Some("paper".into()));
        let service = house.start().await;
        in_charge(&service).await;
        let office = Office::open(&house, &service);
        assert_eq!(left_out(&office).await, None);
        house.change_account("F1", |row| row.broker = Some("some-broker".into()));
        let why = left_out(&office).await;
        assert_eq!(why.is_some(), paper_only, "{why:?}");
        assert!(why.is_none_or(|why| why.contains("not a paper account")));
        house.fake().script(Behaviour::RefuseReads {
            code: "service_unavailable",
            times: u32::MAX,
        });
        let why = left_out(&office).await;
        assert!(why.is_none_or(|why| why.contains("does not say")));
    }
}
