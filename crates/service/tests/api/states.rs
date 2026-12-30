//! Pause, resume, stop and "Exit all".

use serde_json::{json, Value};
use tradinx::alerts::AlertKind;
use tradinx_core::{Side, SkipReason};

use crate::acts::{ask, refuse_exits};
use crate::house::{House, INSTRUMENT};
use crate::site::{holding, off, until, Answer, Site};

async fn setup_is(house: &House, site: &Site, act: &str, state: &str) {
    let answer = ask(house, site, &format!("/v1/setups/S1/{act}"), json!({})).await;
    assert_eq!(answer.done()["state"], state, "{act}");
}

/// What is done with F1.
async fn act(house: &House, site: &Site, act: &str, body: Value) -> Answer {
    let f1 = site.account("F1").await;
    ask(
        house,
        site,
        &format!("/v1/setups/S1/followers/{f1}/{act}"),
        body,
    )
    .await
}

fn state(setup: &Value) -> &Value {
    &setup["followers"][0]["state"]
}

async fn entries_end(house: &House, entries: usize) -> Option<SkipReason> {
    let is_over = || async {
        house.entries("F1").await.len() == entries && house.open_copies().await.is_empty()
    };
    house.pass_until("the entry has not ended", is_over).await;
    house.entries("F1").await.pop().unwrap().reason
}

#[tokio::test]
async fn pause_keeps_exits() {
    let (house, _service, site) = holding("api_pause", &["F1"], 150).await;
    setup_is(&house, &site, "pause", "paused").await;
    // Twice is the same as once.
    setup_is(&house, &site, "pause", "paused").await;
    house.lead(Side::Buy, 75);
    assert_eq!(entries_end(&house, 2).await, Some(SkipReason::SetupPaused));
    house.lead(Side::Sell, 150);
    house.until_held("F1", 75).await;
    setup_is(&house, &site, "resume", "on").await;
    house.lead(Side::Sell, 75);
    house.until_held("F1", 0).await;

    let paused = act(&house, &site, "pause", json!({})).await.done();
    assert_eq!(
        (&paused["state"], state(&paused)),
        (&json!("on"), &json!("paused"))
    );
    house.lead(Side::Buy, 75);
    let skipped = entries_end(&house, 3).await;
    assert_eq!(skipped, Some(SkipReason::FollowerPaused));
    let resumed = act(&house, &site, "resume", json!({})).await.done();
    assert_eq!(state(&resumed), "on");
    house.lead(Side::Buy, 75);
    assert_eq!(entries_end(&house, 4).await, None);
}

#[tokio::test]
async fn a_follower_with_copied_units_stops_only_when_the_user_knows() {
    let (house, _service, site) = holding("api_stop", &["F1", "F2"], 75).await;
    let refused = act(&house, &site, "stop", json!({ "leaveOpen": false })).await;
    assert_eq!(
        (refused.status, refused.reason().as_str()),
        (409, "holdsCopied")
    );
    let units = refused.body()["error"]["units"].clone();
    assert_eq!(units.as_array().unwrap().len(), 1, "only its own: {units}");
    assert_eq!(units[0]["account"], site.account("F1").await);
    assert_eq!(state(&site.setup("S1").await), "on");

    let stopped = act(&house, &site, "stop", json!({ "leaveOpen": true })).await;
    assert_eq!(state(&stopped.done()), "stopped");
    let paused = act(&house, &site, "pause", json!({})).await;
    assert_eq!(
        (paused.status, paused.reason().as_str()),
        (409, "hasStopped")
    );
    let refused = act(&house, &site, "resume", json!({})).await;
    assert_eq!(refused.reason(), "holdsCopied");
    let resumed = act(&house, &site, "resume", json!({ "leaveOpen": true })).await;
    assert_eq!(state(&resumed.done()), "on");
}

#[tokio::test]
async fn exit_all_exits_and_then_the_follower_has_stopped() {
    let (house, _service, site) = holding("api_all", &["F1", "F2"], 75).await;
    let answer = act(&house, &site, "exit", json!({ "numbersSeen": null })).await;
    assert_eq!(answer.status, 202, "{answer:?}");
    assert_eq!(answer.done(), json!({ "inDoubt": 0, "isWaiting": false }));
    until(&house, &site, "/v1/setups/S1", |setup| {
        state(setup) == "stopped"
    })
    .await;
    assert_eq!((house.position("F1"), house.position("F2")), (0, 75));
}

/// The user has sold in the broker's app what is to be exited.
#[tokio::test]
async fn exit_all_that_does_not_fit_goes_only_after_a_yes_to_its_numbers() {
    let (house, _service, site) = holding("api_all_fit", &["F1"], 150).await;
    house.lead_of("F1", INSTRUMENT, Side::Sell, 75);
    house.looked_at().await;
    let sent = house.sends();
    let refused = act(&house, &site, "exit", json!({})).await;
    assert_eq!(
        (refused.status, refused.reason().as_str()),
        (409, "doesNotFit")
    );
    let error = refused.body()["error"].clone();
    assert_eq!(error["units"][0]["units"], 75);
    let made_up = act(&house, &site, "exit", json!({ "numbersSeen": "75" })).await;
    assert_eq!(made_up.reason(), "doesNotFit");
    assert_eq!(
        (house.sends(), state(&site.setup("S1").await)),
        (sent, &json!("on"))
    );

    // A refused exit leaves it paused, with an alert.
    refuse_exits(&house);
    let yes = json!({ "numbersSeen": error["numbers"] });
    assert_eq!(act(&house, &site, "exit", yes).await.status, 202);
    let setup = site.setup("S1").await;
    assert!(
        [json!("leaving"), json!("paused")].contains(state(&setup)),
        "{setup}"
    );
    house.until_alert(AlertKind::ExitNeeded).await;
    until(&house, &site, "/v1/setups/S1", |setup| {
        state(setup) == "paused"
    })
    .await;
}

#[tokio::test]
async fn a_setup_that_is_off_cannot_be_paused() {
    let (house, _service, site) = off("api_pause_off", &["F1"]).await;
    for path in ["pause", "resume"] {
        let answer = ask(&house, &site, &format!("/v1/setups/S1/{path}"), json!({})).await;
        assert_eq!((answer.status, answer.reason().as_str()), (409, "isOff"));
    }
}

/// A pause is no edit: whoever is writing on the page can still save it.
#[tokio::test]
async fn a_pause_is_not_another_version_of_the_setup() {
    let (house, _service, site) = holding("api_pause_version", &["F1"], 75).await;
    let before = site.setup("S1").await["version"].clone();
    act(&house, &site, "pause", json!({})).await.done();
    setup_is(&house, &site, "pause", "paused").await;
    assert_eq!(site.setup("S1").await["version"], before);
}
