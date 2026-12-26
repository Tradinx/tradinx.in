//! Every name, type and value the client relies on is in the public description
//! kept in `contract/cirrus.json`. No network is used.

mod common;

#[path = "contract/check.rs"]
mod check;
#[path = "contract/samples.rs"]
mod samples;
#[path = "contract/stream_samples.rs"]
mod stream_samples;

use check::problems;
use serde_json::{json, Value};

fn contract() -> Value {
    serde_json::from_str(include_str!("../../../contract/cirrus.json")).expect("contract file")
}

/// Changes a copy of the contract and expects the check to name the change.
fn assert_noticed(change: impl FnOnce(&mut Value), expected: &str) {
    let mut changed = contract();
    change(&mut changed);
    let found = problems(&changed);
    assert!(
        found.iter().any(|p| p.contains(expected)),
        "nothing about {expected:?} in {found:?}"
    );
}

fn remove(value: &mut Value, pointer: &str, key: &str) {
    let object = value.pointer_mut(pointer).and_then(Value::as_object_mut);
    assert!(object.expect("object").remove(key).is_some(), "{key}");
}

#[test]
fn every_field_we_use_is_in_the_public_contract() {
    assert_eq!(problems(&contract()), Vec::<String>::new());
}

#[test]
fn a_field_that_disappears_is_noticed() {
    assert_noticed(
        |c| remove(c, "/schemas/SliceResult/properties", "client_tag"),
        "client_tag",
    );
    assert_noticed(
        |c| remove(c, "/schemas/OrderInput/properties", "price"),
        "price",
    );
}

#[test]
fn an_enum_value_that_disappears_is_noticed() {
    assert_noticed(
        |c| c["schemas"]["SliceStatus"]["enum"] = json!(["accepted", "rejected"]),
        "unknown",
    );
}

#[test]
fn a_path_that_disappears_is_noticed() {
    assert_noticed(
        |c| remove(c, "/paths", "/v1/positions/exit"),
        "/v1/positions/exit",
    );
}

#[test]
fn a_required_header_that_disappears_is_noticed() {
    assert_noticed(
        |c| c["paths"]["/v1/orders"]["post"]["parameters"] = json!([]),
        "Idempotency-Key",
    );
}

#[test]
fn a_new_required_request_field_is_noticed() {
    assert_noticed(
        |c| {
            let required = c["schemas"]["OrderInput"]["required"].as_array_mut();
            required.expect("required").push(json!("validity"));
        },
        "validity",
    );
}

#[test]
fn a_field_that_changes_type_is_noticed() {
    assert_noticed(
        |c| {
            c["schemas"]["ExitRequest"]["properties"]["quantity"]["type"] = json!("string");
        },
        "quantity",
    );
}

#[test]
fn a_field_that_may_now_be_missing_is_noticed() {
    assert_noticed(
        |c| {
            c["schemas"]["SliceResult"]["properties"]["quantity"]["type"] =
                json!(["integer", "null"])
        },
        "quantity",
    );
}

#[test]
fn an_answer_without_its_data_is_noticed() {
    for answer in ["Success_PlaceOrdersResponse", "Success_AccountList"] {
        assert_noticed(
            |c| remove(c, &format!("/schemas/{answer}/properties"), "data"),
            "data",
        );
    }
    assert_noticed(
        |c| {
            let data = "/schemas/Success_PlaceOrdersResponse/properties/data/properties";
            remove(c, data, "results")
        },
        "results",
    );
}

#[test]
fn exit_results_that_are_no_longer_objects_are_noticed() {
    assert_noticed(
        |c| {
            let data = &mut c["schemas"]["Success_ExitResult"]["properties"]["data"];
            data["properties"]["results"]["items"] = json!({"type": "string"});
        },
        "results",
    );
}

#[test]
fn an_error_that_is_no_longer_an_object_is_noticed() {
    assert_noticed(
        |c| c["schemas"]["ErrorResponse"]["properties"]["error"] = json!({"type": "string"}),
        "error",
    );
}

#[test]
fn a_parameter_that_moves_or_changes_type_is_noticed() {
    assert_noticed(
        |c| c["paths"]["/v1/orders"]["post"]["parameters"][0]["in"] = json!("query"),
        "Idempotency-Key",
    );
    assert_noticed(
        |c| {
            let parameters = c["paths"]["/v1/orders/{order_id}"]["delete"]["parameters"]
                .as_array_mut()
                .expect("parameters");
            let quantity = parameters.iter_mut().find(|p| p["name"] == "quantity");
            quantity.expect("quantity")["schema"]["type"] = json!("string");
        },
        "quantity",
    );
}

#[test]
fn a_change_of_the_stream_is_noticed() {
    assert_noticed(
        |c| remove(c, "/schemas/StreamHello/properties", "accounts"),
        "accounts",
    );
    assert_noticed(
        |c| c["schemas"]["StreamOrderUpdate"]["properties"]["type"]["enum"] = json!(["order"]),
        "order_update",
    );
    assert_noticed(
        |c| remove(c, "/schemas/PositionRow/properties", "multiplier"),
        "multiplier",
    );
    assert_noticed(
        |c| remove(c, "/schemas/OrderData/properties", "split_from"),
        "split_from",
    );
    assert_noticed(|c| remove(c, "/paths", "/v1/stream"), "/v1/stream");
}
