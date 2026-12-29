use axum::http::{header, HeaderMap, HeaderValue};

use crate::world::{Time, World, DAY, SITE, USER};

const ORIGIN: &str = "https://tradinx.example";

/// The cookie that a finished login sets.
async fn session_cookie(world: &World) -> String {
    let mut browser = world.browser();
    let login = browser.open("/auth/start").await.to();
    let back = world.fake.approve(USER, &login);
    let page = browser.open(back.as_str()).await;
    let cookies = page.set_cookies();
    let session = cookies.iter().find(|c| c.contains("tradinx_session="));
    session.expect("a session cookie").to_string()
}

#[tokio::test]
async fn session_cookie_is_locked_down() {
    let world = World::new("session_cookie").await;

    let cookie = session_cookie(&world).await;

    let (name, rest) = cookie.split_once('=').unwrap();
    let (value, attributes) = rest.split_once("; ").unwrap();
    assert_eq!(name, "__Host-tradinx_session");
    assert_eq!(value.len(), 43);
    assert_eq!(
        attributes,
        "HttpOnly; Secure; SameSite=Lax; Path=/; Max-Age=2592000"
    );
}

/// A browser does not keep a `Secure` cookie from plain HTTP.
#[tokio::test]
async fn only_on_this_machine_the_cookie_works_without_https() {
    for (name, public, is_secure) in [
        ("cookie_v4", "http://127.0.0.1:8080/", false),
        ("cookie_v6", "http://[::1]:8080/", false),
        ("cookie_name", "http://localhost:8080/", false),
        ("cookie_lan", "http://192.0.2.7:8080/", true),
        ("cookie_trick", "http://localhost.example/", true),
    ] {
        let world = World::at(name, public, Time::moving).await;

        let cookie = session_cookie(&world).await;

        assert_eq!(cookie.contains("; Secure;"), is_secure, "{public}");
        assert_eq!(cookie.starts_with("__Host-"), is_secure, "{public}");
    }
}

#[tokio::test]
async fn a_session_ends_after_30_days() {
    let world = World::new("session_ends").await;
    let browser = world.logged_in(USER).await;

    world.time.pass(30 * DAY - 1);
    let user = world.login.user(&browser.cookie()).await.unwrap();
    assert_eq!(user.as_deref(), Some(USER));
    world.time.pass(1);

    assert_eq!(world.login.user(&browser.cookie()).await, Ok(None));
}

#[tokio::test]
async fn only_the_right_cookie_is_a_session() {
    let world = World::new("right_cookie").await;
    let browser = world.logged_in(USER).await;
    let value = &browser.cookies["__Host-tradinx_session"];
    let user = |line: String| {
        let mut headers = HeaderMap::new();
        headers.insert(header::COOKIE, HeaderValue::from_str(&line).unwrap());
        let login = world.login.clone();
        async move { login.user(&headers).await.unwrap() }
    };

    let good = user(format!("a=b; __Host-tradinx_session={value}; c=d")).await;
    assert_eq!(good.as_deref(), Some(USER));
    assert_eq!(world.login.user(&HeaderMap::new()).await, Ok(None));
    for wrong in [
        "__Host-tradinx_session=".to_string(),
        "__Host-tradinx_session".to_string(),
        format!("tradinx_session={value}"),
        format!("x__Host-tradinx_session={value}"),
        format!("__Host-tradinx_session={value}x"),
    ] {
        assert_eq!(user(wrong.clone()).await, None, "{wrong}");
    }
}

#[tokio::test]
async fn logout_ends_this_session_only() {
    let world = World::new("logout").await;
    let mut browser = world.logged_in(USER).await;
    let other = world.logged_in(USER).await;
    let old_cookie = browser.cookie();

    let page = browser.log_out(Some(ORIGIN)).await;

    assert_eq!(page.status, 204);
    let allowed = page.headers.get("access-control-allow-origin");
    assert_eq!(allowed.unwrap(), ORIGIN, "the site can read that it worked");
    assert!(browser.cookies.is_empty());
    assert_eq!(world.login.user(&old_cookie).await, Ok(None));
    let user = world.login.user(&other.cookie()).await.unwrap();
    assert_eq!(user.as_deref(), Some(USER));
    // Copying goes on without an open browser.
    assert_eq!(world.get(USER).await, world.newest_access());
    // Nothing is left to end, and that is fine.
    assert_eq!(browser.log_out(Some(ORIGIN)).await.status, 204);
}

#[tokio::test]
async fn logout_from_another_origin_is_refused() {
    let world = World::new("logout_origin").await;
    let mut browser = world.logged_in(USER).await;

    for origin in [
        None,
        Some("null"),
        Some("https://evil.example"),
        Some("https://tradinx.example.evil.example"),
        Some("https://api.tradinx.example"),
        Some("http://tradinx.example"),
        Some("https://tradinx.example:444"),
        Some(SITE),
    ] {
        let page = browser.log_out(origin).await;
        assert_eq!(page.status, 403, "{origin:?}");
        assert!(page.set_cookies().is_empty());
        let allowed = page.headers.get("access-control-allow-origin");
        assert_eq!(allowed, None, "{origin:?}");
    }
    let user = world.login.user(&browser.cookie()).await.unwrap();
    assert_eq!(user.as_deref(), Some(USER));
}

/// A link or an image on another page can only send a GET.
#[tokio::test]
async fn logout_is_not_a_link() {
    let world = World::new("logout_link").await;
    let mut browser = world.logged_in(USER).await;

    assert_eq!(browser.open("/auth/logout").await.status, 405);
    assert!(world.login.user(&browser.cookie()).await.unwrap().is_some());
}
