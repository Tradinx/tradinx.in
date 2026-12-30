//! The buttons of an alert.

use serde_json::{json, Value};
use tradinx::alerts::{Alert, AlertKind};
use tradinx_core::{Product, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::house::{House, Service, INSTRUMENT};
use crate::site::{holding, open, Answer, Site};
use crate::world::USER;

/// Time passes until there is an answer.
pub async fn ask(house: &House, site: &Site, path: &str, body: Value) -> Answer {
    let (site, path) = (site.clone(), path.to_string());
    let asked = async move { site.ask("POST", &path, Some(body)).await };
    house.answered(tokio::spawn(asked)).await
}

/// The exit of 75 of 150 units was refused.
pub async fn one_refused(name: &str) -> (House, Service, Site) {
    let (house, service, site) = holding(name, &["F1"], 150).await;
    refuse_exits(&house);
    house.lead(Side::Sell, 75);
    house.until_alert(AlertKind::ExitNeeded).await;
    house.fake().clear_script();
    (house, service, site)
}

pub fn refuse_exits(house: &House) {
    let code = "invalid_request";
    house
        .fake()
        .script(Behaviour::RefuseTimes { code, times: 99 });
}

async fn alert(site: &Site, kind: &str) -> Option<Value> {
    let all = site.get("/v1/alerts").await.done();
    let mut rows = all.as_array().unwrap().iter();
    rows.find(|row| row["kind"] == kind).cloned()
}

async fn the_exit(site: &Site) -> Value {
    alert(site, "exitNeeded").await.unwrap()
}

fn path(alert: &Value, button: &str) -> String {
    format!("/v1/alerts/{}/{button}", alert["id"].as_str().unwrap())
}

fn seen(alert: &Value) -> Value {
    json!({ "seen": alert["seen"], "numbersSeen": null })
}

fn yes_to(alert: &Value, refused: &Answer) -> Value {
    assert_eq!(refused.reason(), "doesNotFit", "{refused:?}");
    json!({ "seen": alert["seen"], "numbersSeen": refused.body()["error"]["numbers"] })
}

async fn until_position(house: &House, units: i64) {
    let is_so = || async { house.position("F1") == units };
    house.pass_until("the position is another one", is_so).await;
}

#[tokio::test]
async fn exit_now_twice_exits_once() {
    let (house, _service, site) = one_refused("api_exit_twice").await;
    let alert = the_exit(&site).await;
    assert_eq!(alert["can"], json!(["exit", "done"]));
    let (exit, body, sent) = (path(&alert, "exit"), seen(&alert), house.sends());

    let first = {
        let (site, exit, body) = (site.clone(), exit.clone(), body.clone());
        tokio::spawn(async move { site.ask("POST", &exit, Some(body)).await })
    };
    let second = ask(&house, &site, &exit, body.clone()).await;
    let first = house.answered(first).await;
    until_position(&house, 75).await;
    let third = ask(&house, &site, &exit, body).await;

    let mut statuses = [first.status, second.status];
    statuses.sort();
    assert_eq!(statuses[0], 202, "{first:?} {second:?}");
    assert!([404, 409].contains(&statuses[1]), "{first:?} {second:?}");
    assert_eq!(third.status, 404, "{third:?}");
    house.pass(60).await;
    assert_eq!((house.position("F1"), house.sends()), (75, sent + 1));
}

#[tokio::test]
async fn done_with_an_older_seen_changes_nothing() {
    let (house, _service, site) = one_refused("api_done_old").await;
    let old = the_exit(&site).await;
    let told = house.until_alert(AlertKind::ExitNeeded).await.alert;
    house.pass(1).await;
    let text = format!("Something new. {}", told.text);
    let newer = Alert { text, ..told };
    house.store().raise_alert(USER, &newer).await.unwrap();
    let sent = house.sends();

    for button in ["done", "exit"] {
        let answer = ask(&house, &site, &path(&old, button), seen(&old)).await;
        assert_eq!((answer.status, answer.reason().as_str()), (409, "changed"));
        let new = answer.body()["error"]["alert"].clone();
        assert_eq!(new, the_exit(&site).await, "{button}");
        assert!(new["text"].as_str().unwrap().starts_with("Something new."));
    }
    assert_eq!((house.held("F1").await, house.sends()), (150, sent));
}

#[tokio::test]
async fn done_that_does_not_fit_answers_with_the_numbers() {
    let (house, _service, site) = one_refused("api_done_fit").await;
    let (alert, f1) = (the_exit(&site).await, site.account("F1").await);
    let done = path(&alert, "done");

    let refused = ask(&house, &site, &done, seen(&alert)).await;

    assert_eq!(refused.status, 409);
    let error = &refused.body()["error"];
    let units = error["units"].as_array().unwrap();
    assert_eq!((units.len(), &units[0]["units"]), (1, &json!(150)));
    assert_eq!(units[0]["account"], f1);
    let text = error["text"].as_str().unwrap();
    assert!(text.contains("should hold 75 units"), "{text}");
    // Neither a number that nobody has shown nor a yes to an exit is one to this.
    let exit = ask(&house, &site, &path(&alert, "exit"), json!({ "seen": 1 })).await;
    assert_eq!(exit.reason(), "badQuestion");
    for numbers in [json!("made up"), json!("150"), json!("")] {
        let body = json!({ "seen": alert["seen"], "numbersSeen": numbers });
        let answer = ask(&house, &site, &done, body).await;
        assert_eq!(answer.reason(), "doesNotFit");
    }
    assert_eq!(house.held("F1").await, 150);
    // The account holds something else than the user has said yes to.
    let yes = yes_to(&alert, &refused);
    house.lead_of("F1", INSTRUMENT, Side::Buy, 75);
    house.looked_at().await;
    let again = ask(&house, &site, &done, yes).await;
    assert_ne!(again.body()["error"]["numbers"], error["numbers"]);
    assert_eq!(house.held("F1").await, 150);

    let yes = yes_to(&alert, &again);
    let answer = ask(&house, &site, &done, yes).await;
    assert_eq!(
        (answer.status, answer.done()),
        (200, json!({ "inDoubt": 0 }))
    );
    assert_eq!(house.held("F1").await, 75);
    let closed = ask(&house, &site, &done, seen(&alert)).await;
    assert_eq!((closed.status, closed.reason().as_str()), (404, "notFound"));
}

/// The user has exited these already, and has others of their own.
#[tokio::test]
async fn an_exit_that_does_not_fit_goes_only_after_a_yes_to_its_numbers() {
    let (house, _service, site) = one_refused("api_exit_fit").await;
    house.lead_of("F1", INSTRUMENT, Side::Sell, 75);
    house.looked_at().await;
    let alert = the_exit(&site).await;
    let (exit, sent) = (path(&alert, "exit"), house.sends());

    let refused = ask(&house, &site, &exit, seen(&alert)).await;
    let yes = yes_to(&alert, &refused);
    // It is a yes to an exit only.
    let done = ask(
        &house,
        &site,
        &path(&alert, "done"),
        json!({ "seen": "old" }),
    )
    .await;
    assert_eq!(done.reason(), "changed");
    assert_eq!((house.position("F1"), house.sends()), (75, sent));

    let answer = ask(&house, &site, &exit, yes).await;
    assert_eq!(
        (answer.status, answer.done()),
        (202, json!({ "inDoubt": 0 }))
    );
    until_position(&house, 0).await;
    assert_eq!(house.sends(), sent + 1);
}

#[tokio::test]
async fn done_after_a_change_of_the_lead_goes_on_from_what_it_holds() {
    let (house, _service, site) = holding("api_done_lead", &["F1"], 75).await;
    let change = |units| {
        house
            .fake()
            .change_position("L1", INSTRUMENT, Product::Mis, units);
    };
    change(-75);
    let is_told = || async { alert(&site, "positionChanged").await.is_some() };
    house.pass_until("it is not told", is_told).await;
    let told = alert(&site, "positionChanged").await.unwrap();
    assert_eq!(told["can"], json!(["done"]));
    // It holds something else by the time of the click.
    change(150);
    let done = path(&told, "done");
    let answer = ask(&house, &site, &done, seen(&told)).await;
    assert_eq!((answer.status, answer.reason().as_str()), (409, "changed"));
    change(-150);
    house.looked_at().await;

    let told = alert(&site, "positionChanged").await.unwrap();
    let answer = ask(&house, &site, &done, seen(&told)).await;

    assert_eq!(answer.status, 200, "{answer:?}");
    assert_eq!(alert(&site, "positionChanged").await, None);
    assert_eq!(house.position("F1"), 75);
}

#[tokio::test]
async fn an_alert_that_closes_by_itself_has_no_button_for_it() {
    let (house, _service, site) = holding("api_no_button", &["F1"], 75).await;
    let mut told = house_alert(AlertKind::DailyLoss);
    told.account = Some(crate::house::account("F1"));
    house.store().raise_alert(USER, &told).await.unwrap();
    let alert = alert(&site, "dailyLoss").await.unwrap();
    assert_eq!(alert["can"], json!([]));
    for (button, reason) in [("done", "closesItself"), ("exit", "nothingToExit")] {
        let answer = ask(&house, &site, &path(&alert, button), seen(&alert)).await;
        assert_eq!((answer.status, answer.reason().as_str()), (409, reason));
    }
}

fn house_alert(kind: AlertKind) -> Alert {
    crate::alerts::of(kind, None, "made up")
}

/// The alerts of the service name an instrument by its number, and a setup by its ID.
#[tokio::test]
async fn an_alert_is_told_in_the_words_of_the_site() {
    let (house, service, _) = one_refused("api_words").await;
    let name = "NIFTY 19 JAN 26200 CE";
    house
        .fake()
        .change_instrument(INSTRUMENT, |found| found.symbol = Some(name.into()));
    let site = open(&house, &service).await;
    let text = the_exit(&site).await["text"].as_str().unwrap().to_string();
    assert!(
        text.contains(&format!("75 units of {name} in account")),
        "{text}"
    );
    assert!(text.contains("\"Mark as done\""), "{text}");
}
