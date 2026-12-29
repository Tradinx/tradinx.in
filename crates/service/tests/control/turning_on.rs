//! `setup on`, which takes long.

use std::time::Duration;

use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::UnixStream;
use tokio::time::timeout;
use tradinx::control::wire::{Answer, Ask, Question, Reason};
use tradinx::control::Limits;
use tradinx_core::SetupState;

use crate::house::{in_charge, House};
use crate::world::USER;
use crate::{refused, turn_off, turn_on, Office};

async fn state(house: &House) -> SetupState {
    let setup = house.store().setup(USER, "S1").await.unwrap();
    setup.unwrap().state
}

/// Asks, and goes away as soon as it has begun.
async fn begin_and_leave(office: &Office) {
    let mut stream = BufReader::new(UnixStream::connect(&office.path).await.unwrap());
    let question = Question {
        user: None,
        ask: turn_on(),
    };
    let line = serde_json::to_string(&question).unwrap() + "\n";
    stream.write_all(line.as_bytes()).await.unwrap();
    let mut answer = String::new();
    stream.read_line(&mut answer).await.unwrap();
    assert_eq!(answer, "\"began\"\n");
}

#[tokio::test]
async fn ctrl_c_ends_the_command_and_not_the_turning_on() {
    let house = House::new("ctl_ctrl_c", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let office = Office::open(&house, &service);
    begin_and_leave(&office).await;
    assert_eq!(state(&house).await, SetupState::Off);
    let is_on = || async { state(&house).await == SetupState::On };
    house.pass_until("it is not turned on", is_on).await;
    assert_eq!(office.refusal(turn_on()).await.reason, Reason::AlreadyOn);
}

/// Nobody can say then what became of it, so the command does not either.
#[tokio::test]
async fn an_answer_that_takes_too_long_is_not_waited_for() {
    let house = House::new("ctl_long", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let limits = Limits {
        long_answer: Duration::from_millis(100),
        ..Limits::default()
    };
    let office = Office::with(&house, &service, limits);
    // The time stands still, so it never comes to its end.
    let refusal = timeout(Duration::from_secs(20), office.refusal(turn_on())).await;
    let refusal = refusal.expect("the command waits without an end");
    assert_eq!(refusal.reason, Reason::NoAnswerInTime);
    assert!(refusal.text.contains("tradinx setups"));
}

#[tokio::test]
async fn turning_off_ends_a_turning_on_and_both_are_told() {
    let house = House::new("ctl_off", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let office = Office::open(&house, &service);
    let on = office.begin(turn_on());
    let ended = |answer: &Answer| {
        matches!(
            answer,
            Answer::TurnedOff {
                has_ended_a_start: true,
                ..
            }
        )
    };
    let turning_off = async {
        while !ended(&office.ask(turn_off(false)).await) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    };
    let turning_off = timeout(Duration::from_secs(20), turning_off).await;
    turning_off.expect("nothing was being turned on");
    assert_eq!(refused(on.await.unwrap()).reason, Reason::TurnedOff);
    assert_eq!(state(&house).await, SetupState::Off);
}

/// At the stop, whoever waits is told that it was not done.
#[tokio::test]
async fn the_stop_answers_a_command_that_waits() {
    let house = House::new("ctl_stop", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let mut office = Office::open(&house, &service);
    let on = office.begin(turn_on());
    house.world.time.pass(1);
    tokio::time::sleep(Duration::from_millis(100)).await;
    office.stop.cancel();
    service.stop().await;
    assert_eq!(refused(on.await.unwrap()).reason, Reason::NotReady);
    let serving = std::mem::replace(&mut office.serving, tokio::spawn(async {}));
    let ended = timeout(Duration::from_secs(5), serving).await;
    ended.unwrap().unwrap();
    assert_eq!(state(&house).await, SetupState::Off);
}

#[tokio::test]
async fn a_setup_that_does_not_exist_is_not_turned_on() {
    let house = House::new("ctl_unknown", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let office = Office::open(&house, &service);
    let unknown = Ask::TurnOn {
        setup_id: "S7".into(),
        leave_open: false,
    };
    assert_eq!(office.refusal(unknown).await.reason, Reason::NotFound);
}
