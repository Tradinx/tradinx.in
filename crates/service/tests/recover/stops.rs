//! `stopping_at_any_point_never_doubles`: the threads of the service end at a
//! point between the fill of the lead and the saved answer. The next start has
//! another name and another term. What counts is what Cirrus was asked for and
//! what the broker did, not only what is saved.

use mongodb::bson::doc;
use tradinx::alerts::AlertKind;
use tradinx_core::{Copy, CopyState, Side};
use tradinx_fake_cirrus::{Behaviour, Gate, Recorded};

use crate::house::*;

const PLACE: &str = "/v1/orders";
const EXIT: &str = "/v1/positions/exit";

fn key_of(request: &Recorded) -> Option<&str> {
    request.idempotency_key.as_deref()
}

/// The next start of the service. Nobody gives the lease back, so it waits for
/// it.
async fn start_again(house: &House, killed: Service) -> Service {
    let term = house.term().await;
    killed.kill();
    let next = house.start().await;
    house.world.time.pass(LEASE);
    in_charge(&next).await;
    assert!(house.term().await > term);
    next
}

/// The only copy of F1 in this state.
async fn until_state(house: &House, state: CopyState) -> Copy {
    house
        .until(&format!("no copy is {state:?}"), || async {
            house
                .open_copies()
                .await
                .iter()
                .any(|copy| copy.state == state)
        })
        .await;
    let open = house.open_copies().await;
    assert_eq!(open.len(), 1);
    open[0].clone()
}

/// The book and the account agree, and follow the lead on.
async fn goes_on_well(house: &House, held: i64) {
    house.until_held("F1", held).await;
    house.lead(Side::Buy, 75);
    house.until_held("F1", held + 75).await;
    house.lead(Side::Sell, 75 + house.position("L1") - 75);
    house.until_held("F1", 0).await;
}

async fn refuse_saves(house: &House, turn: &mut tokio::sync::MutexGuard<'static, i64>) {
    let refuse = doc! { "errorCode": 91, "closeConnection": false };
    house
        .world
        .db
        .fail_now(turn, "alwaysOn", "update", refuse)
        .await;
}

mod an_entry {
    use super::*;

    #[tokio::test]
    async fn after_the_fill_is_saved() {
        let (house, service) = House::on("entry_saved", &["F1"]).await;
        let gate = Gate::new();
        house.fake().script(Behaviour::HoldRead(gate.clone()));
        house.lead(Side::Buy, 75);
        gate.reached().await;
        until_state(&house, CopyState::Pending).await;
        assert_eq!(house.sends(), 0);

        let _next = start_again(&house, service).await;
        gate.open();

        house.until_held("F1", 75).await;
        assert_eq!(house.requests_to("POST", PLACE).len(), 1);
        goes_on_well(&house, 75).await;
    }

    /// Nobody knows whether Cirrus got it, and an entry can stay away. So it is
    /// not sent again, and the user is told.
    #[tokio::test]
    async fn after_it_is_marked_as_sent() {
        let (house, service) = House::on("entry_marked", &["F1"]).await;
        let gate = Gate::new();
        house.fake().script(Behaviour::HoldRequest(gate.clone()));
        house.lead(Side::Buy, 75);
        gate.reached().await;
        until_state(&house, CopyState::Sent).await;

        let _next = start_again(&house, service).await;
        house
            .pass_until("nobody is told", || async {
                house.alert(AlertKind::UnknownResult).await.is_some()
            })
            .await;

        assert_eq!(house.requests_to("POST", PLACE).len(), 1);
        assert_eq!((house.held("F1").await, house.position("F1")), (0, 0));

        // It arrives after all, and is counted then.
        gate.open();
        house.until_held("F1", 75).await;
        assert_eq!(house.requests_to("POST", PLACE).len(), 1);
        assert_eq!(house.orders_of("F1").len(), 1);
        goes_on_well(&house, 75).await;
    }

    #[tokio::test]
    async fn after_cirrus_got_the_request() {
        let (house, service) = House::on("entry_received", &["F1"]).await;
        let gate = Gate::new();
        house.fake().script(Behaviour::HoldAnswer(gate.clone()));
        house.fake().hold_updates(true);
        house.lead(Side::Buy, 75);
        // Nothing else of the account is told before the stop.
        let tag = house.orders_of("L1")[0].order_tag.clone();
        let row = house.fake().order_row(&tag);
        house.fake().push_order("L1", &row);
        gate.reached().await;
        until_state(&house, CopyState::Sent).await;
        assert_eq!(house.position("F1"), 75);
        assert_eq!(house.held("F1").await, 0);

        house.fake().hold_updates(false);
        let _next = start_again(&house, service).await;
        gate.open();

        house.until_held("F1", 75).await;
        assert_eq!(house.requests_to("POST", PLACE).len(), 1);
        goes_on_well(&house, 75).await;
    }

    #[tokio::test]
    async fn after_the_answer_before_it_is_saved() {
        let (house, service) = House::on("entry_answered", &["F1"]).await;
        // Now, since the held answer does not wait for the turns of other tests.
        let mut turn = house.world.db.turn_to_fail().await;
        let gate = Gate::new();
        house.fake().script(Behaviour::HoldAnswer(gate.clone()));
        house.lead(Side::Buy, 75);
        gate.reached().await;
        refuse_saves(&house, &mut turn).await;
        gate.open();
        house.world.db.until_failed(&turn).await;
        service.kill();
        house.world.db.stop_failing(turn).await;
        let _next = house.start().await;
        house.world.time.pass(LEASE);

        house.until_held("F1", 75).await;
        assert_eq!(house.requests_to("POST", PLACE).len(), 1);
        goes_on_well(&house, 75).await;
    }

    #[tokio::test]
    async fn after_the_answer_is_saved() {
        let (house, service) = House::on("entry_resting", &["F1"]).await;
        house.fake().script(Behaviour::RestUnfilled);
        house.lead(Side::Buy, 75);
        house
            .until("the answer was not saved", || async {
                let open = house.open_copies().await;
                open.iter().any(|copy| !copy.order_ids.is_empty())
            })
            .await;
        let tag = house.orders_of("F1")[0].order_tag.clone();
        service.kill();
        // It fills while nobody looks.
        house.fake().fill(&tag, 75);
        let _next = house.start().await;
        house.world.time.pass(LEASE);

        house.until_held("F1", 75).await;
        assert_eq!(house.requests_to("POST", PLACE).len(), 1);
        goes_on_well(&house, 75).await;
    }
}

mod an_exit {
    use super::*;

    /// The follower holds 75 of the user's own too. An exit that goes twice
    /// would close them.
    async fn is_exited(house: &House, times: usize) {
        house
            .pass_until("the exit is not over", || async {
                house.held("F1").await == 0 && house.open_copies().await.is_empty()
            })
            .await;
        assert_eq!(house.position("F1"), OWN);
        let exits = house.requests_to("POST", EXIT);
        let keys: std::collections::BTreeSet<_> = exits.iter().map(key_of).collect();
        assert_eq!(keys.len(), times, "{exits:?}");
        assert!(
            house.alerts().await.is_empty(),
            "{:?}",
            house.alerts().await
        );
        house.lead(Side::Buy, 75);
        house
            .until("nothing is copied", || async {
                house.held("F1").await == 75
            })
            .await;
        house.lead(Side::Sell, 75);
        house
            .until("nothing is exited", || async {
                house.held("F1").await == 0
            })
            .await;
        assert_eq!(house.position("F1"), OWN);
    }

    const OWN: i64 = 75;

    async fn with_own_units(name: &str, units: i64) -> (House, Service) {
        let (house, service) = House::holding(name, &["F1"], units).await;
        house.lead_of("F1", INSTRUMENT, Side::Buy, OWN);
        (house, service)
    }

    #[tokio::test]
    async fn after_the_fill_is_saved() {
        let (house, service) = with_own_units("exit_saved", 150).await;
        let gate = house.exit_behind_an_exit().await;
        assert_eq!(house.requests_to("POST", EXIT).len(), 1);

        let _next = start_again(&house, service).await;
        gate.open();
        is_exited(&house, 2).await;
    }

    #[tokio::test]
    async fn after_it_is_marked_as_sent() {
        let (house, service) = with_own_units("exit_marked", 75).await;
        let gate = Gate::new();
        house.fake().script(Behaviour::HoldRequest(gate.clone()));
        house.lead(Side::Sell, 75);
        gate.reached().await;
        until_state(&house, CopyState::Sent).await;

        let _next = start_again(&house, service).await;
        // The first request is still on its way when the second one arrives.
        house
            .until("the exit was not sent again", || async {
                house.requests_to("POST", EXIT).len() > 1
            })
            .await;
        gate.open();
        is_exited(&house, 1).await;
    }

    #[tokio::test]
    async fn after_cirrus_got_the_request() {
        let (house, service) = with_own_units("exit_received", 75).await;
        let gate = Gate::new();
        house.fake().script(Behaviour::HoldAnswer(gate.clone()));
        house.lead(Side::Sell, 75);
        gate.reached().await;
        assert_eq!(house.position("F1"), OWN);

        let _next = start_again(&house, service).await;
        gate.open();
        is_exited(&house, 1).await;
    }

    #[tokio::test]
    async fn after_the_answer_before_it_is_saved() {
        let (house, service) = with_own_units("exit_answered", 75).await;
        // Now, since the held answer does not wait for the turns of other tests.
        let mut turn = house.world.db.turn_to_fail().await;
        let gate = Gate::new();
        house.fake().script(Behaviour::HoldAnswer(gate.clone()));
        house.lead(Side::Sell, 75);
        gate.reached().await;
        refuse_saves(&house, &mut turn).await;
        gate.open();
        house.world.db.until_failed(&turn).await;
        service.kill();
        house.world.db.stop_failing(turn).await;
        let _next = house.start().await;
        house.world.time.pass(LEASE);
        is_exited(&house, 1).await;
    }

    #[tokio::test]
    async fn after_the_answer_is_saved() {
        let (house, service) = with_own_units("exit_resting", 75).await;
        house.fake().script(Behaviour::RestUnfilled);
        house.lead(Side::Sell, 75);
        house
            .until("the answer was not saved", || async {
                let open = house.open_copies().await;
                let last = open.iter().filter_map(|copy| copy.tries.last());
                last.into_iter().any(|last| last.is_answered)
            })
            .await;
        let mut sold = house.orders_of("F1").into_iter();
        let sold = sold.rfind(|order| order.side == Side::Sell).unwrap();
        service.kill();
        // It fills while nobody looks.
        house.fake().fill(&sold.order_tag, 75);
        let _next = house.start().await;
        house.world.time.pass(LEASE);
        is_exited(&house, 1).await;
        assert_eq!(house.requests_to("POST", EXIT).len(), 2);
    }
}
