//! The log: one line for each event on the standard output, with the time.
//!
//! Nothing secret is given to it. As a second line of defence each line is gone
//! through before it is written, for the text of a library that nobody expected.

use std::borrow::Cow;
use std::fmt::{self, Debug};
use std::io::{self, Write};
use std::panic::{self, PanicHookInfo};
use std::sync::Arc;

use tracing::field::Field;
use tracing::{Level, Subscriber};
use tracing_subscriber::field::MakeExt;
use tracing_subscriber::filter::filter_fn;
use tracing_subscriber::fmt::format::{debug_fn, Writer};
use tracing_subscriber::fmt::MakeWriter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use url::Url;

use crate::config::Config;
use crate::names::Names;

const HIDDEN: &str = "***";
/// How the tokens and codes of Cirrus begin.
const TOKENS: [&str; 3] = ["pa_", "pr_", "oc_"];
/// Behind these an error of Cirrus goes on with a message.
const BEFORE_MESSAGES: [&str; 2] = [")", "cancelled all of it"];
/// A shorter setting could be a part of any word.
const SHORTEST_SECRET: usize = 6;
/// What a word of an address cannot hold, or not where it is secret.
const BETWEEN_WORDS: [char; 9] = [' ', '"', '\'', '(', ')', '<', '>', ',', '`'];

/// Begins the log of this program on the standard output. A line that cannot be
/// written, for example on a full disk, is lost, and the copying goes on.
pub fn start(config: &Config) {
    let log = written_by(config, |line| {
        let _ = io::stdout().lock().write_all(line);
    });
    // It fails when there is one already, and that one is as good.
    let _ = log.try_init();
    panic::set_hook(Box::new(log_panic));
}

/// Only our own events are written: those of a library can hold addresses and
/// headers. `write` gets each line as a whole, without what is secret.
pub fn written_by(
    config: &Config,
    write: impl Fn(&[u8]) + Send + Sync + 'static,
) -> impl Subscriber + Send + Sync {
    let names = Names::new(config);
    let field = move |line: &mut Writer<'_>, field: &Field, value: &dyn Debug| {
        write_field(&names, line, field.name(), &format!("{value:?}"))
    };
    let log = tracing_subscriber::fmt()
        .fmt_fields(debug_fn(field).delimited(" "))
        .with_max_level(Level::INFO)
        .with_ansi(false)
        .log_internal_errors(false)
        .with_writer(Masked {
            secrets: secrets_of(config).into(),
            write: Arc::new(write),
        })
        .finish();
    let own = filter_fn(|event| event.target().starts_with("tradinx"));
    log.with(own)
}

/// Of a service that others reach, nobody can see in the log who a line is about or
/// what an alert says. This is the one place for it, so no line can forget it.
fn write_field(names: &Names, line: &mut Writer<'_>, name: &str, value: &str) -> fmt::Result {
    let bare = value.trim_matches('"');
    match name {
        "message" => write!(line, "{value}"),
        _ if names.are_open() => write!(line, "{name}={value}"),
        "user" => write!(line, "{name}={}", names.user(bare)),
        "account" => write!(line, "{name}={}", names.account(bare)),
        "copy" | "fill" | "alert" | "id" => write!(line, "{name}={}", names.id(bare)),
        "text" => write!(line, "{name}={HIDDEN}"),
        "error" => write!(line, "{name}={}", without_message(value)),
        _ => write!(line, "{name}={value}"),
    }
}

/// An error without what Cirrus or a broker wrote, which can name an account.
fn without_message(error: &str) -> &str {
    let ends = BEFORE_MESSAGES.iter();
    let ends = ends.filter_map(|text| Some(error.find(text)? + text.len()));
    ends.min().map_or(error, |end| &error[..end])
}

/// The place and nothing else: the message can hold anything.
fn log_panic(panic: &PanicHookInfo<'_>) {
    let place = panic.location().map(ToString::to_string);
    tracing::error!(place, "the program broke off here");
}

fn secrets_of(config: &Config) -> Vec<String> {
    let settings = [
        &config.mongodb_uri,
        &config.cirrus_client_secret,
        &config.token_key,
    ];
    let mut secrets: Vec<_> = settings.map(|secret| secret.expose().to_string()).into();
    let database = Url::parse(config.mongodb_uri.expose()).ok();
    let password = database.and_then(|url| url.password().map(String::from));
    secrets.extend(password);
    secrets.retain(|secret| secret.len() >= SHORTEST_SECRET);
    secrets
}

/// Gets a line with its end.
type Output = dyn Fn(&[u8]) + Send + Sync;

#[derive(Clone)]
struct Masked {
    secrets: Arc<[String]>,
    write: Arc<Output>,
}

impl<'a> MakeWriter<'a> for Masked {
    type Writer = Masked;

    fn make_writer(&'a self) -> Masked {
        self.clone()
    }
}

impl Write for Masked {
    /// Gets each event as a whole.
    fn write(&mut self, event: &[u8]) -> io::Result<usize> {
        let line = clean(&String::from_utf8_lossy(event), &self.secrets) + "\n";
        (self.write)(line.as_bytes());
        Ok(event.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// One line without what must not be in it.
fn clean(event: &str, secrets: &[String]) -> String {
    let plain = |c: char| if c.is_control() { ' ' } else { c };
    let line: String = event.trim_end().chars().map(plain).collect();
    let hide = |line: String, secret: &String| line.replace(secret.as_str(), HIDDEN);
    let line = secrets.iter().fold(line, hide);
    let words = line.split_inclusive(BETWEEN_WORDS);
    words.map(clean_word).collect()
}

/// Hides the query and the login of an address, and everything from a token on.
fn clean_word(word: &str) -> Cow<'_, str> {
    let (text, end) = match word.strip_suffix(BETWEEN_WORDS) {
        Some(text) => word.split_at(text.len()),
        None => (word, ""),
    };
    let query = text.find('?').filter(|at| text[*at..].contains('='));
    let query = query.map(|at| at + 1);
    let token = TOKENS
        .iter()
        .filter_map(|begin| start_of(text, begin))
        .min();
    let hidden_from = [query, token].into_iter().flatten().min();
    let shown = &text[..hidden_from.unwrap_or(text.len())];
    let address = shown.split_once("://");
    let login = address.and_then(|(scheme, rest)| Some((scheme, rest.rsplit_once('@')?.1)));
    if hidden_from.is_none() && login.is_none() {
        return word.into();
    }
    let shown = login.map_or_else(
        || shown.to_string(),
        |(scheme, host)| format!("{scheme}://{HIDDEN}@{host}"),
    );
    let hidden = hidden_from.map_or("", |_| HIDDEN);
    format!("{shown}{hidden}{end}").into()
}

/// Where a part of the word begins with this.
fn start_of(word: &str, begin: &str) -> Option<usize> {
    let is_start = |at: &usize| !word[..*at].ends_with(|c: char| c.is_alphanumeric() || c == '_');
    let found = word.match_indices(begin).map(|(at, _)| at);
    found.filter(is_start).min()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cleaned(event: &str) -> String {
        let secrets = ["s3cret-word".to_string()];
        clean(event, &secrets)
    }

    #[test]
    fn nothing_secret_is_left_in_a_line() {
        for (event, line) in [
            ("a setting s3cret-word!\n", "a setting ***!"),
            ("Bearer pa_abc.def-1 x", "Bearer *** x"),
            (
                "token=pa_abc \"pr_abc\" (oc_abc)",
                "token=*** \"***\" (***)",
            ),
            (
                "url (https://x.example/a/callback?code=1&state=2) failed",
                "url (https://x.example/a/callback?***) failed",
            ),
            ("GET /auth/callback?code=1 x", "GET /auth/callback?*** x"),
            (
                "mongodb://anna:p@ss@db:27017/?a=b, x",
                "mongodb://***@db:27017/?***, x",
            ),
            ("(x.example/a?b=pa_1&c=2) x", "(x.example/a?***) x"),
            ("https://anna@x.example/ x", "https://***@x.example/ x"),
        ] {
            assert_eq!(cleaned(event), line);
        }
    }

    #[test]
    fn everything_else_stays() {
        for line in [
            "Was TRADINX_TOKEN_KEY changed? Yes = yes",
            "https://x.example/auth/start",
            "spa_1 and copy_1:x@y",
            "Nürnberg 75 × 2",
        ] {
            assert_eq!(cleaned(line), line);
        }
    }

    #[test]
    fn an_event_is_one_line() {
        assert_eq!(
            cleaned("one\ntwo\r\n\u{1b}[2Jthree\n"),
            "one two   [2Jthree"
        );
    }
}
