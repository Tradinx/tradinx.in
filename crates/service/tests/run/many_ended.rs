//! The access of many users ends at the same time. Cirrus counts the calls that it
//! refuses, of all users of this service together, and after 30 in a minute it
//! takes none any more.

use futures_util::future::join_all;
use tradinx::alerts::AlertKind;
use tradinx_core::{Setup, Side};
use tradinx_fake_cirrus::FakeAccount;

use crate::house::{setup, House, Service};

/// Cirrus itself refuses each of their open streams once.
const USERS: usize = 20;
const CIRRUS_STOPS_AT: usize = 30;

/// Another user with a lead and a follower, whose setup is on.
async fn neighbour(house: &House, service: &Service, n: usize) -> String {
    let user = format!("neighbour-{n}");
    house.world.logged_in(&user).await;
    let (id, lead, follower) = (format!("N{n}"), format!("NL{n}"), format!("NF{n}"));
    let setup = Setup {
        user: user.clone(),
        ..setup(&id, &lead, &[&follower])
    };
    for account in [&lead, &follower] {
        house.fake().add_account(&user, FakeAccount::ready(account));
    }
    house.store().create_setup(&user, &setup).await.unwrap();
    let (runner, of) = (service.runner.clone(), user.clone());
    let begun = tokio::spawn(async move { runner.turn_on(&of, &id, false).await });
    house.answered(begun).await.unwrap();
    user
}

async fn is_told(house: &House, user: &str) -> bool {
    let open = house.store().open_alerts(user).await.unwrap();
    open.iter()
        .any(|row| row.alert.kind == AlertKind::AccessRemoved)
}

async fn neighbours(house: &House, service: &Service, users: usize) -> Vec<String> {
    let mut all = Vec::new();
    for n in 0..users {
        all.push(neighbour(house, service, n).await);
    }
    house.fake().count_refused_calls();
    all
}

#[tokio::test]
async fn the_exits_of_the_others_go_on() {
    let (house, service) = House::holding("many_ended", &["F1", "F2"], 75).await;
    let users = neighbours(&house, &service, USERS).await;

    users.iter().for_each(|user| house.fake().disconnect(user));
    house.pass(60).await;
    house.lead(Side::Sell, 75);

    for follower in ["F1", "F2"] {
        house.until_held(follower, 0).await;
    }
    let refused = house.fake().refused_calls();
    assert!(
        (USERS..CIRRUS_STOPS_AT).contains(&refused),
        "{refused} calls were refused"
    );
}

/// The one of Cirrus itself, the same token once more, and the refresh token.
#[tokio::test]
async fn each_user_whose_access_ends_causes_three_refused_calls() {
    let (house, service) = House::holding("few_ended", &["F1"], 75).await;
    let users = neighbours(&house, &service, 6).await;

    users.iter().for_each(|user| house.fake().disconnect(user));
    house
        .until("somebody has not heard of it", || async {
            let told = join_all(users.iter().map(|user| is_told(&house, user)));
            told.await.into_iter().all(|is_told| is_told)
        })
        .await;
    house.pass(60).await;

    assert_eq!(house.fake().refused_calls(), 3 * users.len());
}
