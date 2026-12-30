//! Entries while only paper accounts may get some.

use std::time::Duration;

use mongodb::bson::doc;
use tokio::time::timeout;
use tradinx_core::{CopyState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, FakeAccount, FakeCirrus, Gate};

use crate::desk::*;
use crate::world::{OTHER_USER, USER};

const NOT_PAPER: [Option<&str>; 5] = [
    Some("some-broker"),
    Some("new_kind"),
    Some("Paper"),
    Some(""),
    None,
];

/// Every follower has a paper account.
async fn on_paper(name: &str, followers: &[&str]) -> Desk {
    let desk = Desk::new(name, followers).await;
    for follower in followers {
        desk.use_broker(follower, Some("paper"));
    }
    desk
}

#[tokio::test]
async fn nothing_at_all_is_sent_for_a_real_account() {
    for (index, broker) in NOT_PAPER.into_iter().enumerate() {
        let mut desk = on_paper(&format!("paper_{index}"), &["F1"]).await;
        desk.use_broker("F1", broker);
        desk.restart_paper_only();

        let sent = desk.sent(75).await;

        assert_eq!(states(&sent), [CopyState::Skipped], "{broker:?}");
        assert_eq!(sent[0].reason, Some(SkipReason::OnlyPaper));
        assert_eq!(desk.requests().len(), 0);
    }
}

#[tokio::test]
async fn an_account_that_is_not_listed_is_a_real_one() {
    let mut desk = on_paper("paper_unlisted", &["F1"]).await;
    let of_another = FakeAccount::ready("F1");
    desk.fake().add_account(OTHER_USER, of_another);
    desk.restart_paper_only();
    let sent = desk.sent(75).await;
    assert_eq!(sent[0].reason, Some(SkipReason::OnlyPaper));
    assert_eq!(desk.requests().len(), 0);
}

#[tokio::test]
async fn a_paper_account_beside_a_real_one_gets_its_entry() {
    let mut desk = on_paper("paper_beside", &["F1", "F2"]).await;
    desk.use_broker("F1", Some("some-broker"));
    desk.restart_paper_only();

    let sent = desk.sent(75).await;

    assert_eq!(states(&sent), [CopyState::Skipped, CopyState::Sent]);
    let requests = desk.requests();
    assert_eq!(requests.len(), 1);
    assert!(!requests[0].body.contains("F1"), "{}", requests[0].body);
    assert_eq!(reads(&desk), 1, "one read serves all followers");
}

fn reads(desk: &Desk) -> usize {
    desk.requests_to("GET", "/v1/accounts").len()
}

#[tokio::test]
async fn nobody_is_asked_while_real_accounts_are_allowed() {
    let desk = on_paper("paper_off", &["F1"]).await;
    desk.use_broker("F1", Some("some-broker"));
    assert_eq!(states(&desk.sent(75).await), [CopyState::Sent]);
    assert_eq!(reads(&desk), 0);
}

/// From 10:30 to 20:30, in India. Nobody was asked before.
#[tokio::test]
async fn after_closing_a_paper_account_gets_its_entry_and_a_real_one_does_not() {
    let mut desk = on_paper("paper_night", &["F1", "F2"]).await;
    desk.use_broker("F1", Some("paper"));
    desk.use_broker("F2", Some("some-broker"));
    desk.jump(10 * 3600).await;

    let sent = desk.sent(75).await;

    assert_eq!(states(&sent), [CopyState::Sent, CopyState::Skipped]);
    assert_eq!(sent[1].reason, Some(SkipReason::MarketClosed));
    let requests = desk.requests();
    assert_eq!(requests.len(), 1);
    assert!(!requests[0].body.contains("F2"), "{}", requests[0].body);
}

/// Just before the lead buys again.
#[tokio::test]
async fn an_account_that_has_become_a_real_one_gets_no_entry() {
    let mut desk = on_paper("paper_change", &["F1"]).await;
    desk.restart_paper_only();
    assert_eq!(states(&desk.sent(75).await), [CopyState::Sent]);
    desk.use_broker("F1", Some("some-broker"));
    let before = desk.requests().len();
    let entry = desk.lead("2", Side::Buy, 75).await;
    let ended = desk.send(&entry).await;
    assert_eq!(ended[0].reason, Some(SkipReason::OnlyPaper));
    assert_eq!((desk.requests().len(), reads(&desk)), (before, 2));
}

/// What was read for an earlier fill does not count.
#[tokio::test]
async fn without_an_answer_there_is_no_entry() {
    let mut desk = on_paper("paper_silent", &["F1"]).await;
    desk.parts.timings.papers_wait = Duration::from_millis(200);
    desk.restart_paper_only();
    assert_eq!(states(&desk.sent(75).await), [CopyState::Sent]);
    let before = desk.requests().len();
    let refused = Behaviour::RefuseReads {
        code: "service_unavailable",
        times: 1,
    };
    let held = Behaviour::HoldRead(Gate::new());
    for (order, behaviour) in [("2", refused), ("3", held)] {
        desk.fake().script(behaviour);
        let entry = desk.lead(order, Side::Buy, 75).await;
        // Cirrus itself is waited for longer than this.
        let sent = timeout(Duration::from_secs(4), desk.send(&entry)).await;
        let sent = sent.expect("the entry has waited too long");
        assert_eq!(sent[0].reason, Some(SkipReason::OnlyPaper));
    }
    assert_eq!(desk.requests().len(), before);
}

#[tokio::test]
async fn fills_at_the_same_time_share_a_read() {
    let mut desk = on_paper("paper_share", &["F1"]).await;
    desk.restart_paper_only();
    let first = desk.lead("1", Side::Buy, 75).await;
    let second = desk.lead("2", Side::Buy, 75).await;
    let sent = desk.send(&[first, second].concat()).await;
    assert_eq!(states(&sent), [CopyState::Sent; 2]);
    assert_eq!(reads(&desk), 1);
}

/// The first entry has been checked and is being saved. Meanwhile the account
/// becomes a real one, and the read for the second entry tells it.
#[tokio::test]
async fn a_change_while_an_entry_is_saved_still_stops_it() {
    let mut desk = on_paper("paper_late", &["F1"]).await;
    desk.restart_paper_only();
    let first = desk.lead("1", Side::Buy, 75).await;
    let second = desk.lead("2", Side::Buy, 75).await;
    let how = doc! { "blockConnection": true, "blockTimeMS": 1500 };
    let db = &desk.world.db;
    let turn = db.fail(doc! { "times": 1 }, "commitTransaction", how).await;

    let (ended, _) = tokio::join!(desk.send(&first), async {
        db.until_failed(&turn).await;
        desk.use_broker("F1", Some("some-broker"));
        desk.send(&second).await
    });
    db.stop_failing(turn).await;

    assert_eq!(ended[0].reason, Some(SkipReason::OnlyPaper));
    assert_eq!((desk.requests().len(), reads(&desk)), (0, 2));
}

/// Cirrus wants the entry again later, so what it said before is old by then.
#[tokio::test]
async fn after_a_wait_the_accounts_are_read_again() {
    let real = |fake: &FakeCirrus| {
        let account = FakeAccount {
            broker: Some("some-broker".into()),
            ..FakeAccount::ready("F1")
        };
        fake.add_account(USER, account);
    };
    let silent = |fake: &FakeCirrus| {
        fake.script(Behaviour::RefuseReads {
            code: "service_unavailable",
            times: 1,
        });
    };
    let same = |_: &FakeCirrus| {};
    let cases: [(fn(&FakeCirrus), _); 3] = [
        (real, Some(SkipReason::OnlyPaper)),
        (silent, Some(SkipReason::OnlyPaper)),
        (same, None),
    ];
    for (index, (change, reason)) in cases.into_iter().enumerate() {
        let mut desk = on_paper(&format!("paper_again_{index}"), &["F1"]).await;
        let fake = desk.world.fake.clone();
        desk.on_pause(move || {
            change(&fake);
            async {}
        });
        desk.restart_paper_only();
        desk.fake().script(Behaviour::AskToWait {
            wait: Duration::from_secs(3),
            times: 1,
        });
        let sent = desk.sent(75).await;
        assert_eq!(sent[0].reason, reason, "case {index}");
        let orders = desk.orders_of("F1").len();
        assert_eq!((orders, reads(&desk)), (usize::from(reason.is_none()), 2));
    }
}

#[tokio::test]
async fn an_account_with_two_rows_is_a_paper_account_only_when_both_say_so() {
    for (index, (first, second, reason)) in [
        ("paper", "some-broker", Some(SkipReason::OnlyPaper)),
        ("some-broker", "paper", Some(SkipReason::OnlyPaper)),
        ("paper", "paper", None),
    ]
    .into_iter()
    .enumerate()
    {
        let mut desk = on_paper(&format!("paper_twice_{index}"), &["F1"]).await;
        let account = FakeAccount {
            broker: Some(first.into()),
            second_broker: Some(second.into()),
            ..FakeAccount::ready("F1")
        };
        desk.fake().add_account(USER, account);
        desk.restart_paper_only();
        assert_eq!(desk.sent(75).await[0].reason, reason, "{first}, {second}");
    }
}
