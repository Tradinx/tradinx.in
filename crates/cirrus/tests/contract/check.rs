//! Compares our samples with the schemas. Returns every difference found.

use std::collections::BTreeSet;

use serde_json::{json, Value};

use crate::samples::{answers, enum_values, requests, Sample};

/// Method, path, request schema, answer schema, the parameters that must be
/// sent and the optional ones we also send.
type Operation = (
    &'static str,
    &'static str,
    Option<&'static str>,
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
);

const OPERATIONS: [Operation; 6] = [
    ("get", "/v1/accounts", None, "Success_AccountList", &[], &[]),
    (
        "get",
        "/v1/instruments/{instrument_token}",
        None,
        "Success_InstrumentRow",
        &["instrument_token"],
        &[],
    ),
    (
        "post",
        "/v1/orders",
        Some("PlaceOrdersRequest"),
        "Success_PlaceOrdersResponse",
        &["Idempotency-Key"],
        &[],
    ),
    (
        "get",
        "/v1/orders/{order_id}",
        None,
        "Success_OrderData",
        &["order_id"],
        &["account"],
    ),
    (
        "delete",
        "/v1/orders/{order_id}",
        None,
        "Success_AmendResult",
        &["order_id", "account", "instrument_token"],
        &[],
    ),
    (
        "post",
        "/v1/positions/exit",
        Some("ExitRequest"),
        "Success_ExitResult",
        &["Idempotency-Key"],
        &[],
    ),
];

pub fn problems(contract: &Value) -> Vec<String> {
    let mut check = Check {
        schemas: &contract["schemas"],
        found: Vec::new(),
    };
    for operation in OPERATIONS {
        check.operation(&contract["paths"], operation);
    }
    for sample in answers() {
        check.answer(&sample);
    }
    for (name, body) in requests() {
        let schema = check.schemas[name].clone();
        check.value(&body, &schema, name, true);
    }
    for (name, values) in enum_values() {
        let schema = check.schemas[name].clone();
        for value in values.as_array().expect("values") {
            check.value(value, &schema, name, false);
        }
    }
    check.envelope();
    check.found
}

fn name_of(reference: &Value) -> Option<&str> {
    reference["$ref"].as_str()?.rsplit('/').next()
}

fn types(schema: &Value) -> BTreeSet<&str> {
    match &schema["type"] {
        Value::String(one) => [one.as_str()].into(),
        Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
        _ => BTreeSet::new(),
    }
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
        let (method, path, request, answer, required, optional) = operation;
        let described = &paths[path][method];
        if described.is_null() {
            self.found.push(format!("no {method} {path}"));
            return;
        }
        let parameters = described["parameters"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let named = |only_required: bool| -> BTreeSet<String> {
            parameters
                .iter()
                .filter(|p| !only_required || p["required"] == json!(true))
                .filter_map(|p| p["name"].as_str().map(String::from))
                .collect()
        };
        // The cancel parameters we send are not all marked required.
        let must: BTreeSet<String> = required.iter().map(|n| n.to_string()).collect();
        let new = named(true).difference(&must).cloned().collect::<Vec<_>>();
        if !new.is_empty() {
            self.found
                .push(format!("{method} {path} now requires {new:?}"));
        }
        for name in required.iter().chain(optional) {
            if !named(false).contains(*name) {
                self.found.push(format!("{method} {path} has no {name}"));
            }
        }
        if method == "post" && !named(true).contains("Idempotency-Key") {
            self.found
                .push(format!("{path}: Idempotency-Key is not required"));
        }
        let body = &described["requestBody"]["content"]["application/json"]["schema"];
        if name_of(body) != request {
            self.found
                .push(format!("{method} {path}: request body changed"));
        }
        let ok = &described["responses"]["200"]["content"]["application/json"]["schema"];
        if name_of(ok) != Some(answer) {
            self.found.push(format!("{method} {path}: answer changed"));
        }
    }

    /// The schema of the object inside `data`, for the answers whose schema
    /// is not a named one.
    fn schema_of(&self, sample: &str) -> Value {
        let data = |name: &str| self.schemas[name]["properties"]["data"].clone();
        match sample {
            "ExitResult" => data("Success_ExitResult"),
            "InstrumentRow" => data("Success_InstrumentRow"),
            "OrderData" => data("Success_OrderData"),
            "AmendResult" => data("Success_AmendResult"),
            name => self.schemas[name].clone(),
        }
    }

    fn answer(&mut self, sample: &Sample) {
        let schema = self.schema_of(sample.schema);
        self.value(&sample.full, &schema, sample.schema, false);
        // What we cannot do without must always be there and never be null.
        let required = schema["required"].as_array().cloned().unwrap_or_default();
        for (field, value) in sample.empty.as_object().expect("object") {
            if value.is_null() {
                continue;
            }
            let property = &schema["properties"][field];
            let optional_list = value.as_array().is_some_and(Vec::is_empty);
            let nullable = types(property).contains("null") || !property["oneOf"].is_null();
            if nullable || (!optional_list && !required.contains(&json!(field))) {
                self.found
                    .push(format!("{}.{field} may now be missing", sample.schema));
            }
        }
    }

    fn value(&mut self, value: &Value, schema: &Value, at: &str, is_request: bool) {
        if let Some(name) = name_of(schema) {
            let next = self.schemas[name].clone();
            return self.value(value, &next, at, is_request);
        }
        if let Some(choices) = schema["oneOf"].as_array() {
            let real = choices.iter().find(|c| c["type"] != json!("null"));
            let real = real.cloned().unwrap_or_default();
            return self.value(value, &real, at, is_request);
        }
        if value.is_null() {
            return;
        }
        let mut allowed = types(schema);
        allowed.remove("null");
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
            Value::Object(fields) => self.object(fields, schema, at, is_request),
            Value::Array(items) => {
                for item in items {
                    self.value(item, &schema["items"], at, is_request);
                }
            }
            _ => {}
        }
    }

    fn object(
        &mut self,
        fields: &serde_json::Map<String, Value>,
        schema: &Value,
        at: &str,
        is_request: bool,
    ) {
        for (name, value) in fields {
            let property = &schema["properties"][name];
            if property.is_null() {
                self.found.push(format!("{at}: no field {name}"));
            } else {
                self.value(value, property, &format!("{at}.{name}"), is_request);
            }
        }
        if !is_request {
            return;
        }
        for name in schema["required"].as_array().into_iter().flatten() {
            if !name.as_str().is_some_and(|n| fields.contains_key(n)) {
                self.found.push(format!("{at}: {name} is now required"));
            }
        }
    }

    fn envelope(&mut self) {
        let body = &self.schemas["ErrorBody"];
        for (field, kind) in [
            ("code", "string"),
            ("message", "string"),
            ("reason", "string"),
            ("retry_after_ms", "integer"),
        ] {
            let property = &body["properties"][field];
            let is_code = name_of(property)
                .is_some_and(|n| types(&self.schemas[n]) == BTreeSet::from([kind]));
            if !is_code && !types(property).contains(kind) {
                self.found
                    .push(format!("ErrorBody.{field} is not a {kind}"));
            }
        }
        for field in ["status", "data", "error"] {
            if self.schemas["ErrorResponse"]["properties"][field].is_null() {
                self.found.push(format!("ErrorResponse: no field {field}"));
            }
        }
        for (schema, status) in [("SuccessStatus", "success"), ("ErrorStatus", "error")] {
            if !self.schemas[schema]["enum"]
                .as_array()
                .is_some_and(|v| v.contains(&json!(status)))
            {
                self.found.push(format!("{schema}: no value {status}"));
            }
        }
    }
}
