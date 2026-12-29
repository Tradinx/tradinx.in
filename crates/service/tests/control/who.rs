//! Whose request it is.

use tradinx::control::wire::{Answer, Ask, Reason};
use tradinx_core::AccountId;
use tradinx_core::Setup;

use crate::house::{in_charge, setup, House};
use crate::world::{OTHER_USER, USER};
use crate::{ask_as, refused, Office};

/// A user can be known by a login only, or by a setup only.
#[tokio::test]
async fn with_more_than_one_user_it_must_be_said_which_one() {
    let house = House::new("who_two", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    let office = Office::open(&house, &service);
    assert!(matches!(office.ask(Ask::Setups).await, Answer::Setups(rows) if rows.len() == 1));

    let other = Setup {
        user: OTHER_USER.into(),
        lead: AccountId("X1".into()),
        ..setup("S9", "X1", &["X2"])
    };
    let saved = house.store().create_setup(OTHER_USER, &other).await;
    saved.unwrap();
    let refusal = office.refusal(Ask::Setups).await;
    assert_eq!(refusal.reason, Reason::SeveralUsers);
    assert_eq!(refusal.users, [USER, OTHER_USER]);
    let of_other = ask_as(&office.path, Some(OTHER_USER), Ask::Setups).await;
    let Answer::Setups(rows) = of_other else {
        panic!("{of_other:?}");
    };
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id.as_deref(), Some("S9"));
    let nobody = refused(ask_as(&office.path, Some("nobody"), Ask::Setups).await);
    assert_eq!(nobody.reason, Reason::UnknownUser);
    assert_eq!(nobody.users, [USER, OTHER_USER]);
}

#[tokio::test]
async fn before_the_first_login_it_says_where_to_log_in() {
    let house = House::new("who_none", &["F1"]).await;
    let service = house.start().await;
    in_charge(&service).await;
    for rows in ["connections", "setups", "setup_accounts"] {
        let rows = house
            .world
            .db
            .raw
            .collection::<mongodb::bson::Document>(rows);
        rows.delete_many(mongodb::bson::doc! {}).await.unwrap();
    }
    let office = Office::open(&house, &service);
    let refusal = office.refusal(Ask::Accounts).await;
    assert_eq!(refusal.reason, Reason::NoUser);
    assert!(refusal.text.contains("http://localhost:8080/auth/start"));
}
