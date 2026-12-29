//! The user takes the login back.

use serde_json::json;
use tradinx_core::{SetupState, Side};
use tradinx_fake_cirrus::Behaviour;

use crate::house::{House, LOT};
use crate::site::{holding, open, Site};
use crate::world::{OTHER_USER, USER};

const PATH: &str = "/v1/disconnect";

async fn leave(site: &Site) -> crate::site::Answer {
    let body = Some(json!({ "leaveOpen": true }));
    site.ask("POST", PATH, body).await
}

/// Sessions and tokens that are there.
async fn logins(house: &House) -> (u64, u64) {
    let db = &house.world.db;
    (db.count("sessions").await, db.count("connections").await)
}

#[tokio::test]
async fn disconnect_ends_copying_before_it_forgets_the_login() {
    let (house, service, site) = holding("api_disconnect", &["F1"], 75).await;
    let other = site.of(&house, OTHER_USER).await;
    let second = site.of(&house, USER).await;
    let before = logins(&house).await;

    let refused = site.ask("POST", PATH, None).await;
    assert_eq!(
        (refused.status, refused.reason().as_str()),
        (409, "holdsCopied")
    );
    assert_eq!(refused.body()["error"]["units"][0]["units"], 75);
    assert_eq!(
        (house.setup().await.state, logins(&house).await),
        (SetupState::On, before)
    );

    // Nobody can end the copying now, so the login stays.
    service.stop().await;
    let away = leave(&site).await;
    assert_eq!((away.status, away.reason().as_str()), (503, "notReady"));
    assert_eq!(
        (house.setup().await.state, logins(&house).await),
        (SetupState::On, before)
    );

    let service = house.start().await;
    crate::house::in_charge(&service).await;
    let site = open(&house, &service).await;
    let done = leave(&site).await;
    assert_eq!(done.status, 200, "{done:?}");
    let cookie = done.headers["set-cookie"].to_str().unwrap();
    assert!(cookie.contains("Max-Age=0"), "{cookie}");
    assert_eq!(house.setup().await.state, SetupState::Off);
    assert_eq!(logins(&house).await, (1, 1), "only those of the other user");
    for own in [&site, &second] {
        assert_eq!(own.get("/v1/me").await.status, 401);
    }
    assert_eq!(other.get("/v1/me").await.status, 200);
    let sent = house.sends();
    house.lead(Side::Sell, 75);
    house.pass(30).await;
    assert_eq!((house.sends(), house.position("F1")), (sent, 75));
}

/// Without a login nobody could cancel it, and it could still fill.
#[tokio::test]
async fn an_open_order_is_cancelled_before_the_login_is_forgotten() {
    let (house, service) = House::on("api_disconnect_open", &["F1"]).await;
    house.fake().script(Behaviour::RestUnfilled);
    house.lead(Side::Buy, LOT);
    let is_out = || async { !house.orders_of("F1").is_empty() };
    house.until("the entry was not sent", is_out).await;
    let site = open(&house, &service).await;
    let asked = tokio::spawn(async move { leave(&site).await });
    assert_eq!(house.answered(asked).await.status, 200);
    let orders = house.orders_of("F1");
    assert!(
        orders.iter().all(|order| order.state.is_final()),
        "{orders:?}"
    );
    assert_eq!(logins(&house).await, (0, 0));
}
