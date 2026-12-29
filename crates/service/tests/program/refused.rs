//! Cirrus counts the calls that it refuses, those of all users together.

use crate::site::Site;

/// Six users have ended their access. What Cirrus refused of their reads and of
/// their refresh tokens counts together, and then a login waits.
#[tokio::test]
async fn all_calls_to_cirrus_share_one_budget() {
    let site = Site::new("prog_budget").await;
    let service = site.started().await;
    let users = ["u1", "u2", "u3", "u4", "u5", "u6"];
    for user in users {
        assert!(site.log_in_as(user).await, "{user}");
    }
    assert!(site.log_in_as("u7").await);
    for user in users {
        site.fake.disconnect(user);
        let done = site.run(&["accounts", "--user", user]).await;
        assert_eq!(done.code, Some(1), "{}", done.output);
    }
    // Each half alone would leave room for a login.
    assert!(site.fake.refused_calls() >= 12);

    assert!(!site.log_in_as("u7").await, "a login waits");

    assert_eq!(service.stop().await, Some(0));
}
