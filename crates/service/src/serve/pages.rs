//! The built site, for a copy of the service that has its own pages. All of it is read
//! at the start, so no address that somebody asks for ever reaches the disk.

use std::collections::BTreeMap;
use std::path::Path;
use std::{fs, io};

use axum::body::Bytes;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};

const INDEX: &str = "/index.html";
/// What to send with which file. The build writes it.
const RULES: &str = "/_headers";
/// These belong to the service. A page in their place would hide a mistake.
const NOT_PAGES: [&str; 3] = ["v1", "auth", "health"];
/// Their names change with what is in them, so one that is gone is no page.
const BUILT: &str = "assets";

#[derive(Debug)]
pub struct Pages {
    /// By the path of their address.
    files: BTreeMap<String, Bytes>,
    rules: Vec<Rule>,
}

#[derive(Debug, PartialEq)]
struct Rule {
    /// A path, or the beginning of some with a `*` behind it.
    pattern: String,
    headers: Vec<(HeaderName, HeaderValue)>,
}

impl Pages {
    pub fn read(folder: &Path) -> io::Result<Pages> {
        let mut files = files_in(folder, "")?;
        let rules = files.remove(RULES).ok_or_else(|| missing(RULES))?;
        if !files.contains_key(INDEX) {
            return Err(missing(INDEX));
        }
        let rules = rules_of(&String::from_utf8_lossy(&rules))?;
        Ok(Pages { files, rules })
    }

    /// The site finds out by itself which of its pages an address means.
    pub fn answer(&self, path: &str) -> Response {
        let first = path.split('/').nth(1).unwrap_or_default();
        let file = self.files.get_key_value(path);
        if NOT_PAGES.contains(&first) || (first == BUILT && file.is_none()) {
            return StatusCode::NOT_FOUND.into_response();
        }
        let Some((name, content)) = file.or_else(|| self.files.get_key_value(INDEX)) else {
            return StatusCode::NOT_FOUND.into_response();
        };
        (self.headers(path, name), content.clone()).into_response()
    }

    fn headers(&self, path: &str, file: &str) -> HeaderMap {
        // A new version of the service has other files, so a browser asks each time.
        let own = [
            (header::CONTENT_TYPE, HeaderValue::from_static(kind(file))),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        ];
        let rules = self.rules.iter().filter(|rule| rule.is_for(path));
        let ruled = rules.flat_map(|rule| rule.headers.iter().cloned());
        own.into_iter()
            .chain(ruled)
            .fold(HeaderMap::new(), |mut headers, (name, value)| {
                headers.insert(name, value);
                headers
            })
    }
}

impl Rule {
    fn is_for(&self, path: &str) -> bool {
        match self.pattern.strip_suffix('*') {
            Some(beginning) => path.starts_with(beginning),
            None => path == self.pattern,
        }
    }
}

fn missing(name: &str) -> io::Error {
    let text = format!("there is no {} in it", name.trim_start_matches('/'));
    io::Error::new(io::ErrorKind::NotFound, text)
}

fn files_in(folder: &Path, address: &str) -> io::Result<BTreeMap<String, Bytes>> {
    let mut files = BTreeMap::new();
    for entry in fs::read_dir(folder)? {
        let entry = entry?;
        let address = format!("{address}/{}", entry.file_name().to_string_lossy());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            files.extend(files_in(&entry.path(), &address)?);
        } else if kind.is_file() {
            files.insert(address, fs::read(entry.path())?.into());
        }
    }
    Ok(files)
}

fn rules_of(text: &str) -> io::Result<Vec<Rule>> {
    let mut rules: Vec<Rule> = Vec::new();
    for line in text.lines().filter(|line| !line.trim().is_empty()) {
        if line.starts_with('/') {
            let pattern = line.trim().to_string();
            let headers = Vec::new();
            rules.push(Rule { pattern, headers });
            continue;
        }
        let header = header_of(line).zip(rules.last_mut());
        let (header, rule) = header.ok_or_else(|| {
            let text = format!("a line of _headers is not valid: {}", line.trim());
            io::Error::new(io::ErrorKind::InvalidData, text)
        })?;
        rule.headers.push(header);
    }
    Ok(rules)
}

fn header_of(line: &str) -> Option<(HeaderName, HeaderValue)> {
    let (name, value) = line.split_once(':')?;
    Some((name.trim().parse().ok()?, value.trim().parse().ok()?))
}

/// By the end of the name. A browser takes no file for something else.
fn kind(name: &str) -> &'static str {
    match name.rsplit_once('.').map(|(_, end)| end) {
        Some("html") => "text/html; charset=utf-8",
        Some("js") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("svg") => "image/svg+xml",
        Some("woff2") => "font/woff2",
        Some("txt") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

#[cfg(test)]
#[path = "pages_tests.rs"]
mod tests;
