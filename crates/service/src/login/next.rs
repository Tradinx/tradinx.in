//! Where a browser goes after a login: always to the site, never elsewhere.

use url::Url;

const LONGEST: usize = 1000;

/// The path, if it surely stays on the site. Browsers read `//x` and `/\x` as
/// another host, and drop tabs and line breaks before they look. The encoded
/// forms are refused too, in case something decodes them on the way.
pub fn safe_path(next: &str) -> Option<&str> {
    let lower = next.to_ascii_lowercase();
    let is_plain = next.bytes().all(|byte| byte.is_ascii_graphic());
    let leaves = ["//", "\\", "%2f", "%5c"];
    let is_safe = next.starts_with('/')
        && next.len() <= LONGEST
        && is_plain
        && !leaves.iter().any(|part| lower.contains(part));
    is_safe.then_some(next)
}

/// The address of a path that `safe_path` gave, or the site itself.
pub fn on_site(site: &Url, path: Option<&str>) -> Url {
    let page = path.and_then(|path| site.join(path).ok());
    // Checked once more on the finished address.
    let page = page.filter(|page| page.origin() == site.origin());
    page.unwrap_or_else(|| site.clone())
}

/// The site with a short code that says how the login ended.
pub fn with_code(site: &Url, code: &str) -> Url {
    let mut page = site.clone();
    page.query_pairs_mut().append_pair("login", code);
    page
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Also for a path that was never checked.
    #[test]
    fn an_address_elsewhere_becomes_the_site() {
        let site = Url::parse("https://tradinx.example/").unwrap();
        for path in [
            "//evil.example",
            "/\\evil.example",
            "https://evil.example/",
            "http:/x",
        ] {
            assert_eq!(on_site(&site, Some(path)), site, "{path}");
        }
        assert_eq!(
            on_site(&site, Some("/a?b")).as_str(),
            "https://tradinx.example/a?b"
        );
    }
}
