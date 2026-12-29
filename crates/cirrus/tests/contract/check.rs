//! Compares our samples with the schemas. Returns every difference found.

use std::collections::BTreeSet;

use serde_json::{json, Map, Value};

use crate::samples::{answers, enum_values, requests};

/// A parameter we send: name, where, type.
type Parameter = (&'static str, &'static str, &'static str);

/// Method, path, request schema, answer schema and the parameters we send. The
/// stream has no answer.
type Operation = (
    &'static str,
    &'static str,
    Option<&'static str>,
    Option<&'static str>,
    &'static [Parameter],
);

const KEY: Parameter = ("Idempotency-Key", "header", "string");
const ORDER_ID: Parameter = ("order_id", "path", "string");

/// The one body that is not sent as JSON.
const TOKEN_PATH: &str = "/v1/oauth/token";

const OPERATIONS: [Operation; 13] = [
    (
        "get",
        "/.well-known/oauth-authorization-server",
        None,
        Some("OAuthServerMetadata"),
        &[],
    ),
    (
        "post",
        TOKEN_PATH,
        Some("OAuthTokenRequest"),
        Some("OAuthTokenResponse"),
        &[],
    ),
    (
        "get",
        "/v1/user/profile",
        None,
        Some("Success_UserProfile"),
        &[],
    ),
    (
        "get",
        "/v1/accounts",
        None,
        Some("Success_AccountList"),
        &[],
    ),
    (
        "get",
        "/v1/instruments/{instrument_token}",
        None,
        Some("Success_InstrumentRow"),
        &[("instrument_token", "path", "string")],
    ),
    (
        "post",
        "/v1/orders",
        Some("PlaceOrdersRequest"),
        Some("Success_PlaceOrdersResponse"),
        &[KEY],
    ),
    (
        "get",
        "/v1/orders/{order_id}",
        None,
        Some("Success_OrderData"),
        &[ORDER_ID, ("account", "query", "string")],
    ),
    (
        "delete",
        "/v1/orders/{order_id}",
        None,
        Some("Success_AmendResult"),
        &[
            ORDER_ID,
            ("account", "query", "string"),
            ("instrument_token", "query", "string"),
            ("quantity", "query", "integer"),
        ],
    ),
    (
        "post",
        "/v1/positions/exit",
        Some("ExitRequest"),
        Some("Success_ExitResult"),
        &[KEY],
    ),
    (
        "get",
        "/v1/portfolio/{kind}",
        None,
        Some("Success_PortfolioResponse"),
        &[("kind", "path", "string"), ("account", "query", "string")],
    ),
    (
        "post",
        "/v1/portfolio/refresh",
        None,
        Some("Success_PortfolioRefresh"),
        &[("account", "query", "string")],
    ),
    (
        "get",
        "/v2/market/calendar",
        None,
        Some("Success_CalendarResult"),
        &[
            ("types", "query", "string"),
            ("from", "query", "string"),
            ("to", "query", "string"),
            ("limit", "query", "integer"),
        ],
    ),
    ("get", "/v1/stream", None, None, &[]),
];

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    /// What we send: everything the schema requires must be there.
    Request,
    /// An answer with every field filled.
    Full,
    /// An answer with only what we cannot do without.
    Empty,
}

pub fn problems(contract: &Value) -> Vec<String> {
    let mut check = Check {
        schemas: &contract["schemas"],
        found: Vec::new(),
    };
    for operation in OPERATIONS {
        check.operation(&contract["paths"], operation);
    }
    for (name, body, mode) in requests().into_iter().chain(answers()) {
        check.named(name, &body, mode);
    }
    for (name, values) in enum_values() {
        for value in &values {
            check.named(name, value, Mode::Full);
        }
    }
    check.found
}

fn name_of(reference: &Value) -> Option<&str> {
    reference["$ref"].as_str()?.rsplit('/').next()
}

/// The types of a schema, `null` left out.
fn types(schema: &Value) -> BTreeSet<&str> {
    let mut types: BTreeSet<&str> = match &schema["type"] {
        Value::String(one) => [one.as_str()].into(),
        Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
        _ => BTreeSet::new(),
    };
    types.remove("null");
    types
}

fn may_be_null(schema: &Value) -> bool {
    !schema["oneOf"].is_null()
        || schema["type"]
            .as_array()
            .is_some_and(|t| t.contains(&json!("null")))
}

fn kind(value: &Value) -> &'static str {
    match value {
        Value::Null => "null",
        Value::Bool(_) => "boolean",
        Value::Number(n) if n.is_f64() => "number",
        Value::Number(_) => "integer",
        Value::String(_) => "string",
        Value::Array(_) => "array",
        Value::Object(_) => "object",
    }
}

struct Check<'a> {
    schemas: &'a Value,
    found: Vec<String>,
}

impl Check<'_> {
    fn operation(&mut self, paths: &Value, operation: Operation) {
        let (method, path, request, answer, parameters) = operation;
        let described = &paths[path][method];
        let at = format!("{method} {path}");
        if described.is_null() {
            self.found.push(format!("no {at}"));
            return;
        }
        self.parameters(&described["parameters"], parameters, &at);
        let format = match path {
            TOKEN_PATH => "application/x-www-form-urlencoded",
            _ => "application/json",
        };
        let body = &described["requestBody"]["content"][format]["schema"];
        if name_of(body) != request {
            self.found.push(format!("{at}: request body changed"));
        }
        let responses = &described["responses"];
        // A refresh is only taken note of, which is a 202.
        let ok = responses.get("200").or_else(|| responses.get("202"));
        let ok = ok.map(|ok| &ok["content"]["application/json"]["schema"]);
        if ok.and_then(name_of) != answer {
            self.found.push(format!("{at}: answer changed"));
        }
    }

    fn parameters(&mut self, described: &Value, sent: &[Parameter], at: &str) {
        let described = described.as_array().cloned().unwrap_or_default();
        for (name, place, kind) in sent {
            let fits = described.iter().any(|p| {
                p["name"] == *name
                    && p["in"] == *place
                    && self.is_type(&p["schema"], kind)
                    && (*name != KEY.0 || p["required"] == true)
            });
            if !fits {
                self.found
                    .push(format!("{at}: no {name} in {place} of type {kind}"));
            }
        }
        for parameter in described.iter().filter(|p| p["required"] == true) {
            if !sent.iter().any(|(name, ..)| parameter["name"] == *name) {
                self.found
                    .push(format!("{at} now requires {}", parameter["name"]));
            }
        }
    }

    fn is_type(&self, schema: &Value, kind: &str) -> bool {
        let schema = name_of(schema).map_or(schema, |name| &self.schemas[name]);
        types(schema) == BTreeSet::from([kind])
    }

    /// What is wrong with the choice that fits best.
    fn best_of(&mut self, value: &Value, choices: &[Value], at: &str, mode: Mode) {
        let tries = choices.iter().map(|choice| {
            let mut check = Check {
                schemas: self.schemas,
                found: Vec::new(),
            };
            check.value(value, choice, at, mode);
            check.found
        });
        let best = tries.min_by_key(Vec::len);
        self.found.extend(best.expect("a choice"));
    }

    fn named(&mut self, name: &str, value: &Value, mode: Mode) {
        let schema = self.schemas[name].clone();
        self.value(value, &schema, name, mode);
    }

    fn value(&mut self, value: &Value, schema: &Value, at: &str, mode: Mode) {
        if let Some(name) = name_of(schema) {
            let next = self.schemas[name].clone();
            return self.value(value, &next, at, mode);
        }
        if let Some(choices) = schema["anyOf"].as_array() {
            return self.best_of(value, choices, at, mode);
        }
        if let Some(choices) = schema["oneOf"].as_array() {
            let real = choices.iter().find(|c| c["type"] != json!("null"));
            let real = real.cloned().unwrap_or_default();
            return self.value(value, &real, at, mode);
        }
        if value.is_null() {
            return;
        }
        let allowed = types(schema);
        if allowed != BTreeSet::from([kind(value)]) {
            self.found
                .push(format!("{at}: we hold {}, it is {allowed:?}", kind(value)));
            return;
        }
        if let Some(values) = schema["enum"].as_array() {
            if !values.contains(value) {
                self.found.push(format!("{at}: no value {value}"));
            }
        }
        match value {
            Value::Object(fields) => self.object(fields, schema, at, mode),
            Value::Array(items) => {
                for item in items {
                    self.value(item, &schema["items"], at, mode);
                }
            }
            _ => {}
        }
    }

    fn object(&mut self, fields: &Map<String, Value>, schema: &Value, at: &str, mode: Mode) {
        let required = schema["required"].as_array().cloned().unwrap_or_default();
        for (name, value) in fields {
            let property = &schema["properties"][name];
            let at = format!("{at}.{name}");
            if property.is_null() {
                self.found.push(format!("{at}: no field {name}"));
                continue;
            }
            // What we cannot do without must be there and never be null.
            let needed = mode == Mode::Empty
                && !value.is_null()
                && !value.as_array().is_some_and(Vec::is_empty);
            if needed && (may_be_null(property) || !required.contains(&json!(name))) {
                self.found.push(format!("{at} may now be missing"));
            }
            self.value(value, property, &at, mode);
        }
        if mode == Mode::Request {
            for name in &required {
                if !name.as_str().is_some_and(|n| fields.contains_key(n)) {
                    self.found.push(format!("{at}: {name} is now required"));
                }
            }
        }
    }
}
