//! Entries while only paper accounts may get some.

use tradinx_core::{CopyState, Side, SkipReason};
use tradinx_fake_cirrus::{Behaviour, FakeAccount};

use crate::desk::*;
use crate::world::OTHER_USER;

const NOT_PAPER: [Option<&str>; 5] = [
    Some("some-broker"),
    Some("new_kind"),
    Some("Paper"),
    Some(""),
    None,
];

#[tokio::test]
async fn nothing_at_all_is_sent_for_a_real_account() {
    for (index, broker) in NOT_PAPER.into_iter().enumerate() {
        let mut desk = Desk::new(&format!("paper_{index}"), &["F1"]).await;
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
    let mut desk = Desk::new("paper_unlisted", &["F1"]).await;
    let of_another = FakeAccount::ready("F1");
    desk.fake().add_account(OTHER_USER, of_another);
    desk.restart_paper_only();
    let sent = desk.sent(75).await;
    assert_eq!(sent[0].reason, Some(SkipReason::OnlyPaper));
    assert_eq!(desk.requests().len(), 0);
}

#[tokio::test]
async fn a_paper_account_beside_a_real_one_gets_its_entry() {
    let mut desk = Desk::new("paper_beside", &["F1", "F2"]).await;
    desk.use_broker("F1", Some("some-broker"));
    desk.restart_paper_only();

    let sent = desk.sent(75).await;

    assert_eq!(states(&sent), [CopyState::Skipped, CopyState::Sent]);
    let requests = desk.requests();
    assert_eq!(requests.len(), 1);
    assert!(!requests[0].body.contains("F1"), "{}", requests[0].body);
    // Who is a paper account was read once.
    let reads = || desk.requests_to("GET", "/v1/accounts").len();
    let before = reads();
    desk.send(&desk.lead("2", Side::Buy, 75).await).await;
    assert_eq!((before, reads()), (1, 1));
}

/// Nobody knows who has a paper account, so the entry waits, and is given up
/// like any other that comes too late.
#[tokio::test]
async fn an_entry_waits_until_the_accounts_are_read() {
    let mut desk = Desk::new("paper_waits", &["F1"]).await;
    desk.restart_paper_only();
    let refuse = |times| Behaviour::RefuseReads {
        code: "service_unavailable",
        times,
    };
    desk.fake().script(refuse(3));
    let sent = desk.sent(75).await;
    assert_eq!(states(&sent), [CopyState::Sent]);

    desk.restart_paper_only();
    desk.fake().script(refuse(u32::MAX));
    let before = desk.requests().len();
    let entry = desk.lead("2", Side::Buy, 75).await;
    let sent = desk.send(&entry).await;
    assert_eq!(sent[0].reason, Some(SkipReason::TooLate));
    assert_eq!(desk.requests().len(), before);
}
