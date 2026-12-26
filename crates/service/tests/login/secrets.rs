use base64::prelude::{Engine, BASE64_STANDARD_NO_PAD, BASE64_URL_SAFE_NO_PAD};
use mongodb::bson::{doc, Document};

use crate::logs;
use crate::world::{World, CLIENT_SECRET, HOUR, USER};

/// Every document of every collection as one text.
async fn everything(world: &World) -> String {
    let mut all = String::new();
    for name in world.db.raw.list_collection_names().await.unwrap() {
        let rows = world.db.raw.collection::<Document>(&name);
        let mut rows = rows.find(doc! {}).await.unwrap();
        while rows.advance().await.unwrap() {
            let row = rows.deserialize_current().unwrap();
            all.push_str(&format!("{name}: {row}\n"));
        }
    }
    all
}

/// The value of a field in the addresses and forms the fake got.
fn sent(world: &World, name: &str) -> Vec<String> {
    let requests = world.fake.requests();
    let fields = requests.iter().flat_map(|request| {
        let body = url::form_urlencoded::parse(request.body.as_bytes());
        body.into_owned().collect::<Vec<_>>()
    });
    fields.filter(|(key, _)| key == name).map(|f| f.1).collect()
}

/// The secret as it is, and in the ways it could be written without hiding it.
fn forms(secret: &str) -> [String; 4] {
    let hex = secret.bytes().map(|byte| format!("{byte:02x}")).collect();
    [
        secret.to_string(),
        BASE64_STANDARD_NO_PAD.encode(secret),
        BASE64_URL_SAFE_NO_PAD.encode(secret),
        hex,
    ]
}

#[tokio::test]
async fn the_database_and_the_logs_hold_no_readable_secret() {
    logs::collect();
    let world = World::new("no_readable_secret").await;
    // One login that is finished and refreshed, and one that is under way.
    let done = world.logged_in(USER).await;
    world.time.pass(23 * HOUR + 1);
    world.get(USER).await;
    let mut under_way = world.browser();
    let login = under_way.open("/auth/start").await.to();
    let state = login.query_pairs().find(|(name, _)| name == "state");
    let state = state.unwrap().1.into_owned();
    let mut secrets: Vec<String> = under_way.cookies.values().cloned().collect();
    assert_eq!(secrets.len(), 1, "the cookie of the login");
    let before = everything(&world).await;
    let back = world.fake.approve(USER, &login);
    under_way.open(back.as_str()).await;

    secrets.extend(world.fake.issued());
    secrets.extend(sent(&world, "code_verifier"));
    secrets.extend(done.cookies.values().cloned());
    secrets.extend(under_way.cookies.values().cloned());
    secrets.extend([state, CLIENT_SECRET.to_string()]);
    assert!(secrets.len() >= 13, "{}", secrets.len());

    let stored = before + &everything(&world).await;
    assert!(stored.contains("logins: ") && stored.contains("sessions: "));
    assert!(stored.contains("connections: "));
    let logs = logs::all();
    for secret in &secrets {
        for form in forms(secret) {
            assert!(!stored.contains(&form), "{secret} is in the database");
            assert!(!logs.contains(&form), "{secret} is in the logs");
        }
    }
    assert!(!stored.contains("mail.example"), "nobody needs the email");
}
