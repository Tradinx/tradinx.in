use tradinx::tokens::TokenError;
use tradinx_fake_cirrus::Behaviour;
use url::Url;

use crate::browser::Browser;
use crate::world::{World, MINUTE, OTHER_USER, SITE, USER};

const LOGIN_FAILED: &str = "https://tradinx.example/?login=failed";
const LOGIN_REFUSED: &str = "https://tradinx.example/?login=refused";

/// Starts a login that the user approves. Returns the address of the callback.
async fn approved(world: &World, browser: &mut Browser, user: &str) -> String {
    let login = browser.open("/auth/start").await.to();
    world.fake.approve(user, &login).into()
}

async fn is_logged_in(world: &World, browser: &Browser) -> bool {
    let user = world.login.user(&browser.cookie()).await.unwrap();
    user.is_some()
}

#[tokio::test]
async fn a_login_makes_a_session_and_keeps_the_tokens() {
    let world = World::new("a_login").await;

    let browser = world.logged_in(USER).await;

    let user = world.login.user(&browser.cookie()).await.unwrap();
    assert_eq!(user.as_deref(), Some(USER));
    assert_eq!(browser.cookies.len(), 1, "the login cookie is gone");
    assert_eq!(world.get(USER).await, world.newest_access());
    assert_eq!(world.db.count("logins").await, 0);
}

#[tokio::test]
async fn callback_with_a_wrong_or_reused_state_is_refused() {
    let world = World::new("wrong_state").await;
    let mut browser = world.browser();
    let back = approved(&world, &mut browser, USER).await;
    let mut wrong = Url::parse(&back).unwrap();
    wrong.set_query(Some("code=oc_made-up&state=wrong"));

    let page = browser.open(wrong.as_str()).await;
    assert_eq!(page.to().as_str(), LOGIN_FAILED);
    let page = browser.open(back.split_once("&state").unwrap().0).await;
    assert_eq!(page.to().as_str(), LOGIN_FAILED);
    assert!(!is_logged_in(&world, &browser).await);

    let login_cookie = browser.cookies.clone();
    assert_eq!(browser.open(&back).await.to().as_str(), SITE);
    let mut again = world.browser();
    again.cookies = login_cookie;
    assert_eq!(again.open(&back).await.to().as_str(), LOGIN_FAILED);
    assert!(!is_logged_in(&world, &again).await);
    let exchanges = world.fake.requests();
    let exchanges = exchanges.iter().filter(|r| r.path == "/v1/oauth/token");
    assert_eq!(exchanges.count(), 1);
}

/// A browser that sends the same callback twice at once.
#[tokio::test]
async fn two_callbacks_at_once_make_one_exchange() {
    let world = World::new("callbacks_at_once").await;
    for round in 1..=10 {
        world.time.pass(MINUTE);
        let mut one = world.browser();
        let back = approved(&world, &mut one, USER).await;
        let mut other = world.browser();
        other.cookies = one.cookies.clone();

        let (first, second) = tokio::join!(one.open(&back), other.open(&back));

        let mut ends = [first.to().to_string(), second.to().to_string()];
        ends.sort();
        assert_eq!(ends, [SITE, LOGIN_FAILED]);
        assert_eq!(world.requests_for_tokens(), round);
    }
}

#[tokio::test]
async fn state_expires_after_10_minutes() {
    let world = World::new("state_expires").await;
    for (seconds, expected) in [(10 * MINUTE - 1, SITE), (10 * MINUTE, LOGIN_FAILED)] {
        let mut browser = world.browser();
        let login = browser.open("/auth/start").await.to();
        world.time.pass(seconds);
        let back = world.fake.approve(USER, &login);

        let page = browser.open(back.as_str()).await;

        assert_eq!(page.to().as_str(), expected);
        assert_eq!(is_logged_in(&world, &browser).await, expected == SITE);
    }
}

/// Otherwise somebody could send a link that logs others into their account.
#[tokio::test]
async fn a_login_cannot_be_finished_in_another_browser() {
    let world = World::new("another_browser").await;
    let mut own = world.browser();
    let back = approved(&world, &mut own, USER).await;
    let mut without_cookie = world.browser();
    let mut with_own_login = world.browser();
    with_own_login.open("/auth/start").await;

    for other in [&mut without_cookie, &mut with_own_login] {
        assert_eq!(other.open(&back).await.to().as_str(), LOGIN_FAILED);
        assert!(!is_logged_in(&world, other).await);
    }

    assert_eq!(own.open(&back).await.to().as_str(), SITE);
    assert!(is_logged_in(&world, &own).await);
}

#[tokio::test]
async fn after_login_the_browser_stays_on_the_site() {
    let world = World::new("next_paths").await;
    let cases = [
        ("/setups", "setups"),
        (
            "/setups?tab=open%20copies&x=1",
            "setups?tab=open%20copies&x=1",
        ),
        ("", ""),
        ("setups", ""),
        ("//evil.example", ""),
        ("///evil.example", ""),
        ("/\\evil.example", ""),
        ("\\\\evil.example", ""),
        ("https:evil.example", ""),
        ("https://evil.example", ""),
        ("javascript:alert(1)", ""),
        ("/\t/evil.example", ""),
        ("/\n/evil.example", ""),
        (" //evil.example", ""),
        ("/%2Fevil.example", ""),
        ("/%2f%2fevil.example", ""),
        ("/%5cevil.example", ""),
        ("%2F%2Fevil.example", ""),
        ("/.//evil.example", ""),
        ("/@evil.example", "@evil.example"),
        ("/ü", ""),
    ];
    for (next, expected) in cases {
        world.time.pass(MINUTE);
        let mut start = Url::parse("https://api.tradinx.example/auth/start").unwrap();
        start.query_pairs_mut().append_pair("next", next);
        let mut browser = world.browser();
        let login = browser.open(start.as_str()).await.to();
        let back = world.fake.approve(USER, &login);

        let page = browser.open(back.as_str()).await;

        assert_eq!(page.to().as_str(), format!("{SITE}{expected}"), "{next:?}");
    }
}

#[tokio::test]
async fn a_very_long_next_path_is_dropped() {
    let world = World::new("long_next").await;
    let mut browser = world.browser();
    let start = format!("/auth/start?next=/{}", "a".repeat(5_000));
    let login = browser.open(&start).await.to();

    let page = browser
        .open(world.fake.approve(USER, &login).as_str())
        .await;

    assert_eq!(page.to().as_str(), SITE);
}

#[tokio::test]
async fn a_refused_login_says_only_that() {
    let world = World::new("refused_login").await;
    let cases = [
        ("access_denied", LOGIN_REFUSED),
        ("server_error", LOGIN_FAILED),
        ("<script>", LOGIN_FAILED),
    ];
    for (error, expected) in cases {
        let mut browser = world.browser();
        let mut back = Url::parse(&approved(&world, &mut browser, USER).await).unwrap();
        let state = back.query_pairs().find(|(name, _)| name == "state");
        let state = state.unwrap().1.into_owned();
        back.query_pairs_mut()
            .clear()
            .append_pair("error", error)
            .append_pair("error_description", "made-up text of Cirrus")
            .append_pair("state", &state);

        let page = browser.open(back.as_str()).await;

        assert_eq!(page.to().as_str(), expected);
        assert!(!is_logged_in(&world, &browser).await);
        // The state is used up.
        assert_eq!(world.db.count("logins").await, 0);
    }
}

#[tokio::test]
async fn a_login_without_the_needed_scopes_is_refused() {
    let world = World::new("few_scopes").await;
    let cases = [
        ("read", LOGIN_REFUSED),
        ("orders triggers", LOGIN_REFUSED),
        ("reading orders", LOGIN_REFUSED),
        ("orders read", SITE),
    ];
    for (scope, expected) in cases {
        let mut browser = world.browser();
        let login = browser.open("/auth/start").await.to();
        let back = world.fake.approve_only(USER, &login, scope);

        let page = browser.open(back.as_str()).await;

        assert_eq!(page.to().as_str(), expected, "{scope}");
        let is_accepted = expected == SITE;
        assert_eq!(is_logged_in(&world, &browser).await, is_accepted);
        assert_eq!(world.db.count("connections").await, u64::from(is_accepted));
    }
}

#[tokio::test]
async fn a_login_that_cirrus_does_not_finish_fails() {
    let world = World::new("not_finished").await;
    let scripts = [
        Behaviour::LoseTokens,
        Behaviour::RefuseTokens {
            error: "invalid_grant",
            times: 1,
        },
        Behaviour::RefuseTokens {
            error: "invalid_client",
            times: 1,
        },
    ];
    for behaviour in scripts {
        let mut browser = world.browser();
        let back = approved(&world, &mut browser, USER).await;
        world.fake.script(behaviour);

        let page = browser.open(&back).await;

        assert_eq!(page.to().as_str(), LOGIN_FAILED);
        assert!(!is_logged_in(&world, &browser).await);
    }
    assert_eq!(world.db.count("connections").await, 0);
    assert_eq!(world.tokens.get(USER).await, Err(TokenError::AccessRemoved));
}

#[tokio::test]
async fn two_users_have_their_own_sessions_and_tokens() {
    let world = World::new("two_users").await;
    let first = world.logged_in(USER).await;
    let access = world.newest_access();
    // It would be an operator if anybody read it as one.
    let odd_user = "$user.b";

    let second = world.logged_in(OTHER_USER).await;
    let third = world.logged_in(odd_user).await;

    for (browser, user) in [(first, USER), (second, OTHER_USER), (third, odd_user)] {
        let found = world.login.user(&browser.cookie()).await.unwrap();
        assert_eq!(found.as_deref(), Some(user));
    }
    assert_eq!(world.get(USER).await, access);
    assert_eq!(world.get(odd_user).await, world.newest_access());
}
