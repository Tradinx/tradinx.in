//! What a browser does with redirects and cookies, one step at a time.

use std::collections::BTreeMap;

use axum::http::{header, HeaderMap, HeaderValue};
use url::Url;

pub struct Browser {
    pub cookies: BTreeMap<String, String>,
    pub headers: HeaderMap,
    http: reqwest::Client,
    server: Url,
}

pub struct Page {
    pub status: u16,
    pub headers: HeaderMap,
}

impl Page {
    pub fn to(&self) -> Url {
        let to = self.headers.get(header::LOCATION).expect("a redirect");
        Url::parse(to.to_str().unwrap()).unwrap()
    }

    pub fn set_cookies(&self) -> Vec<&str> {
        let cookies = self.headers.get_all(header::SET_COOKIE).iter();
        cookies.map(|cookie| cookie.to_str().unwrap()).collect()
    }
}

impl Browser {
    pub fn new(server: Url) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .redirect(reqwest::redirect::Policy::none());
        Browser {
            cookies: BTreeMap::new(),
            headers: HeaderMap::new(),
            http: http.build().unwrap(),
            server,
        }
    }

    /// Opens a path or an address of the service.
    pub async fn open(&mut self, address: &str) -> Page {
        let address = self.server.join(address).unwrap();
        let mut url = self.server.clone();
        url.set_path(address.path());
        url.set_query(address.query());
        self.send(self.http.get(url)).await
    }

    pub async fn log_out(&mut self, origin: Option<&str>) -> Page {
        let request = self.http.post(self.server.join("/auth/logout").unwrap());
        let request = match origin {
            Some(origin) => request.header(header::ORIGIN, origin),
            None => request,
        };
        self.send(request).await
    }

    async fn send(&mut self, request: reqwest::RequestBuilder) -> Page {
        let request = request.headers(self.headers.clone()).headers(self.cookie());
        let answer = request.send().await.unwrap();
        let page = Page {
            status: answer.status().as_u16(),
            headers: answer.headers().clone(),
        };
        for cookie in page.set_cookies() {
            let (name, rest) = cookie.split_once('=').unwrap();
            let value = rest.split(';').next().unwrap();
            if cookie.contains("Max-Age=0") {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.into(), value.into());
            }
        }
        page
    }

    /// The cookies as they are sent.
    pub fn cookie(&self) -> HeaderMap {
        let pairs = self.cookies.iter().map(|(k, v)| format!("{k}={v}"));
        let line = pairs.collect::<Vec<_>>().join("; ");
        let mut headers = HeaderMap::new();
        if !line.is_empty() {
            headers.insert(header::COOKIE, HeaderValue::from_str(&line).unwrap());
        }
        headers
    }
}
