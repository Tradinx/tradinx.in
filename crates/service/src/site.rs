//! The one website that may ask with the cookie of a user.
//!
//! A browser sends the cookie along whoever asks. It says who that is in `Origin`,
//! which no page can change, and gives a page the answer only when we name it.

use axum::http::{header, HeaderMap, HeaderName, HeaderValue};
use axum::response::Response;
use url::Url;

#[derive(Clone)]
pub struct Site {
    /// As a browser writes it.
    origin: String,
}

impl Site {
    pub fn new(url: &Url) -> Site {
        Site {
            origin: url.origin().ascii_serialization(),
        }
    }

    pub fn is_origin_of(&self, headers: &HeaderMap) -> bool {
        self.named(headers).is_some()
    }

    /// The origin of a request, when it is the site and nobody else.
    fn named<'a>(&self, headers: &'a HeaderMap) -> Option<&'a HeaderValue> {
        let mut origins = headers.get_all(header::ORIGIN).iter();
        let (Some(origin), None) = (origins.next(), origins.next()) else {
            return None;
        };
        (origin.as_bytes() == self.origin.as_bytes()).then_some(origin)
    }

    /// The answer as the site can read it. It is never kept, and no other website is
    /// ever named in it.
    pub fn let_in(&self, asked: &HeaderMap, answer: Response) -> Response {
        let allowed = self.named(asked).into_iter().flat_map(|origin| {
            [
                (header::ACCESS_CONTROL_ALLOW_ORIGIN, origin.clone()),
                (
                    header::ACCESS_CONTROL_ALLOW_CREDENTIALS,
                    HeaderValue::from_static("true"),
                ),
            ]
        });
        let always = [
            (header::VARY, HeaderValue::from_static("origin")),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ];
        with(answer, always.into_iter().chain(allowed))
    }
}

fn with(
    mut answer: Response,
    headers: impl IntoIterator<Item = (HeaderName, HeaderValue)>,
) -> Response {
    for (name, value) in headers {
        answer.headers_mut().insert(name, value);
    }
    answer
}
