use std::path::PathBuf;

use super::*;

const HEADERS: &str =
    "/*\n  Content-Security-Policy: default-src 'none'\n  X-Frame-Options: DENY\n\n\
                       /assets/*\n  Cache-Control: public, max-age=31536000, immutable\n";

/// `name` must be different in each test.
fn folder(name: &str, files: &[(&str, &str)]) -> PathBuf {
    let folder = std::env::temp_dir().join(format!("tdxs-{}-{name}", std::process::id()));
    let _ = fs::remove_dir_all(&folder);
    for (file, text) in files {
        let file = folder.join(file);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(file, text).unwrap();
    }
    folder
}

fn pages(name: &str) -> Pages {
    let files = [
        ("index.html", "the page"),
        ("icon.svg", "<svg/>"),
        ("assets/a1.js", "code"),
        ("_headers", HEADERS),
    ];
    let folder = folder(name, &files);
    let pages = Pages::read(&folder).unwrap();
    // Nothing is read from it later.
    fs::remove_dir_all(folder).unwrap();
    pages
}

fn header(answer: &Response, name: &str) -> String {
    let value = answer.headers().get(name);
    value.map_or_else(String::new, |value| value.to_str().unwrap().to_string())
}

#[tokio::test]
async fn an_address_that_is_no_file_is_a_page_of_the_site() {
    let pages = pages("page");
    for path in [
        "/",
        "/overview",
        "/setups/a.b",
        "/healthy",
        "/../../etc/passwd",
    ] {
        let answer = pages.answer(path);
        assert_eq!(answer.status(), StatusCode::OK, "{path}");
        assert_eq!(header(&answer, "content-type"), "text/html; charset=utf-8");
        assert_eq!(header(&answer, "cache-control"), "no-cache", "{path}");
        let policy = header(&answer, "content-security-policy");
        assert_eq!(policy, "default-src 'none'", "{path}");
        let body = axum::body::to_bytes(answer.into_body(), 100).await;
        assert_eq!(body.unwrap(), "the page", "{path}");
    }
}

#[test]
fn a_file_has_its_kind_and_is_kept_only_when_its_name_changes_with_it() {
    let pages = pages("file");
    let icon = pages.answer("/icon.svg");
    assert_eq!(header(&icon, "content-type"), "image/svg+xml");
    assert_eq!(header(&icon, "cache-control"), "no-cache");
    let code = pages.answer("/assets/a1.js");
    assert_eq!(
        header(&code, "content-type"),
        "text/javascript; charset=utf-8"
    );
    assert!(header(&code, "cache-control").contains("immutable"));
    assert_eq!(header(&code, "x-frame-options"), "DENY");
}

#[test]
fn what_belongs_to_the_service_is_never_a_page() {
    let pages = pages("service");
    for path in [
        "/v1",
        "/v1/",
        "/v1/other",
        "/auth",
        "/auth/other",
        "/health/x",
        "/assets/old.js",
    ] {
        let answer = pages.answer(path);
        assert_eq!(answer.status(), StatusCode::NOT_FOUND, "{path}");
        assert_eq!(header(&answer, "cache-control"), "", "{path}");
    }
}

#[test]
fn a_folder_that_is_no_built_site_is_refused() {
    let (page, rules) = (("index.html", ""), ("_headers", HEADERS));
    let broken = ("_headers", "/*\n  no header\n");
    let early = ("_headers", "  X-Frame-Options: DENY\n");
    for (name, files, says) in [
        ("no-page", vec![rules], "no index.html"),
        ("no-rules", vec![page], "no _headers"),
        ("broken", vec![page, broken], "not valid: no header"),
        ("early", vec![page, early], "not valid: X-Frame"),
    ] {
        let folder = folder(name, &files);
        let error = Pages::read(&folder).unwrap_err().to_string();
        assert!(error.contains(says), "{name}: {error}");
        fs::remove_dir_all(folder).unwrap();
    }
    assert!(Pages::read(Path::new("/nowhere/at/all")).is_err());
}
