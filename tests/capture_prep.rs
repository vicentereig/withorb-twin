//! Offline preparation only. No account discovery, recording or remote transport.
#[path = "capture_prep/balance_observation.rs"]
mod balance_observation;
#[path = "capture_prep/balance_replay.rs"]
mod balance_replay;
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "capture_prep/sanitize.rs"]
mod sanitize;
#[path = "vcr/strict.rs"]
mod strict;

use common::Reply;
use sanitize::Projection;
use serde_json::{Value, json};
use std::collections::BTreeSet;

fn manifest() -> Value {
    serde_json::from_str(include_str!("capture_prep/manifest.json")).unwrap()
}

fn cassette() -> Value {
    serde_json::from_str(include_str!("capture_prep/balance.json")).unwrap()
}

#[test]
fn synthetic_tapes_and_delivery_log_exclude_sensitive_fields_and_canaries() {
    // Scan decoded strings too, so JSON escaping cannot hide a canary.
    // Only the effect tapes use @ aliases, either alone or in a request target.
    fn check(value: &Value, effects: bool, target: bool) {
        match value {
            Value::Object(fields) => {
                for (key, child) in fields {
                    sanitize::scan(key).unwrap();
                    assert!(!matches!(
                        key.to_ascii_lowercase().as_str(),
                        "secret"
                            | "signature"
                            | "cookie"
                            | "authorization"
                            | "email"
                            | "hosted_url"
                            | "token"
                            | "api_key"
                            | "password"
                    ));
                    check(child, effects, key == "target");
                }
            }
            Value::Array(items) => items.iter().for_each(|item| check(item, effects, false)),
            Value::String(s) if effects && (target || s.starts_with('@')) => {
                if target {
                    // The exact target is also checked against the manifest by strict playback.
                    assert!(s.starts_with('/'));
                    sanitize::scan(&s.replace("/@", "/").replace("=@", "=")).unwrap();
                } else {
                    assert!(s[1..].bytes().all(|b| b.is_ascii_lowercase() || b == b'_'));
                    sanitize::scan(&s[1..]).unwrap();
                }
            }
            Value::String(s) => sanitize::scan(s).unwrap(),
            _ => {}
        }
    }
    for (effects, raw) in [
        (false, include_str!("capture_prep/balance.json")),
        (false, include_str!("capture_prep/usage/repricing.json")),
        (
            false,
            include_str!("capture_prep/usage/staged-conflict.json"),
        ),
        (
            false,
            include_str!("capture_prep/usage/threshold-equality.json"),
        ),
        (
            true,
            include_str!("capture_prep/effects/issued-backfill.json"),
        ),
        (
            true,
            include_str!("capture_prep/effects/business-callback.json"),
        ),
        (
            true,
            include_str!("capture_prep/effects/payer-provider.json"),
        ),
        (true, include_str!("capture_prep/effects/deliveries.json")),
    ] {
        let value: Value = serde_json::from_str(raw).unwrap();
        assert!(value["source"] == "synthetic");
        check(&value, effects, false);
    }
}

#[test]
fn plans_use_pinned_public_operations_and_only_expected_schema_rejections() {
    orb_twin::fixture::load(Default::default()).unwrap();
    let api: Value =
        serde_json::from_slice(&std::fs::read("sources/orb-openapi.json").unwrap()).unwrap();
    let plan = manifest();
    assert_eq!(plan["source"], "synthetic");
    assert_eq!(plan["hosted"], "blocked");
    assert_eq!(plan["mode"], "test");
    assert_eq!(plan["account"], "synthetic");
    for flag in [
        "auto_collection",
        "auto_issuance",
        "automatic_tax_enabled",
        "email_delivery",
        "exports",
    ] {
        assert_eq!(plan["settings"][flag], false);
    }
    assert_eq!(
        plan["requests"]["register"]["body"]["url"],
        "https://receiver.example.invalid/hook"
    );
    assert_eq!(plan["openapi_version"], api["info"]["version"]);
    assert_eq!(plan["anchor"], strict::ANCHOR);
    assert_eq!(
        plan["poll"],
        json!({"attempts":6,"interval_seconds":5,"deadline_seconds":30})
    );
    let requests = plan["requests"].as_object().unwrap();
    let mut areas = BTreeSet::new();
    let mut used = BTreeSet::new();
    for case in plan["cases"].as_array().unwrap() {
        assert!(areas.insert(case["area"].as_str().unwrap()));
        for field in [
            "owner",
            "setup",
            "requires",
            "cleanup",
            "documented",
            "unresolved",
        ] {
            assert!(case[field].as_str().is_some_and(|s| !s.is_empty()));
        }
        let steps = case["steps"].as_array().unwrap();
        assert_eq!(steps[0], "customer");
        for step in steps {
            let name = step.as_str().unwrap();
            assert!(requests.contains_key(name), "{name}");
            used.insert(name);
        }
    }
    assert_eq!(areas.len(), 7);
    assert_eq!(used.len(), requests.len());

    let mut schema = json!({"components":api["components"],"properties":{}});
    let mut bodies = json!({});
    for (name, request) in requests {
        let method = request["method"].as_str().unwrap().to_lowercase();
        let target = request["target"].as_str().unwrap();
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let op = &api["paths"][path][&method];
        assert!(op["operationId"].is_string(), "{name}");
        let params = op["parameters"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["in"] == "query")
            .collect::<Vec<_>>();
        let mut supplied = BTreeSet::new();
        for pair in query.split('&').filter(|p| !p.is_empty()) {
            let (key, value) = pair.split_once('=').unwrap();
            assert!(params.iter().any(|p| p["name"] == key), "{name}");
            assert!(!value.is_empty());
            supplied.insert(key);
        }
        for p in params {
            assert!(
                p["required"] != true || supplied.contains(p["name"].as_str().unwrap()),
                "{name}"
            );
        }
        if let Some(headers) = request.get("headers") {
            assert!(headers.as_object().unwrap().keys().all(|key| matches!(
                key.as_str(),
                "idempotency-key" | "create-pending-subscription-change"
            )));
        }
        if let Some(body) = request.get("body") {
            let shape = &op["requestBody"]["content"]["application/json"]["schema"];
            assert!(shape.is_object(), "{name}");
            schema["properties"][name] = shape.clone();
            bodies[name] = body.clone();
        } else {
            assert_ne!(op["requestBody"]["required"], true, "{name}");
        }
    }
    let validator = jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap();
    // EditCustomerPaymentGatewayConnection permits only true or null.
    // EditCustomer excludes timezone, even for an otherwise valid zone.
    assert_eq!(bodies["demote"]["is_default"], false);
    assert_eq!(bodies["invalid_edit"], json!({"timezone":"Europe/Madrid"}));
    let invalid = validator
        .iter_errors(&bodies)
        .map(|error| error.instance_path().to_string())
        .collect::<Vec<_>>();
    assert_eq!(invalid, ["/demote/is_default", "/invalid_edit"]);
}

const SCENARIO: &str = "balance-retry";
const STEPS: [&str; 11] = [
    "customer",
    "history",
    "increment",
    "customer",
    "history",
    "conflict",
    "customer",
    "history",
    "increment",
    "customer",
    "history",
];

fn requests() -> Vec<(i64, Value)> {
    let plan = manifest();
    let case = &plan["cases"][0];
    assert_eq!(case["area"], SCENARIO);
    assert_eq!(case["owner"], "ORB-47");
    assert_eq!(case["steps"], json!(STEPS));
    STEPS
        .iter()
        .enumerate()
        .map(|(index, name)| {
            let mut req = plan["requests"][*name].clone();
            req["account"] = plan["account"].clone();
            req["target"] = json!(
                req["target"]
                    .as_str()
                    .unwrap()
                    .replace("{customer_id}", "customer-1")
            );
            if req.get("headers").is_none() {
                req["headers"] = json!({});
            }
            (index as i64 * 2, req)
        })
        .collect()
}

#[test]
fn balance_readback_conflict_and_replay() {
    let requests = requests();
    let saved = strict::playback(SCENARIO, &cassette(), &requests).unwrap();
    // Documented status, retry and single financial effect. Exact formatting,
    // timestamp and conflict echo/text in the synthetic cassette are twin-only.
    assert_eq!(saved[0]["body"]["balance"], "0.00");
    assert_eq!(saved[1]["body"]["data"], json!([]));
    assert_eq!(saved[2]["body"]["amount"], "3.00");
    assert_eq!(saved[2]["body"], saved[8]["body"]);
    assert_eq!(saved[8]["headers"]["idempotent-replayed"], "true");
    assert_eq!(saved[5]["status"], 409);
    for index in [3, 6, 9] {
        assert_eq!(saved[index]["body"]["balance"], "3.00");
        assert_eq!(saved[index + 1]["body"]["data"], json!([saved[2]["body"]]));
    }

    let observation = balance_observation::synthetic(&requests).unwrap();
    balance_replay::isolated_runs(&requests, &observation);
}

#[test]
fn projection_scrubs_nested_secrets_without_coalescing_distinct_history() {
    // All values are invented canaries, never captured data.
    let mut projection = Projection::default();
    let mut row = cassette()["interactions"][2]["reply"]["body"].clone();
    row["id"] = json!("canary-first");
    row["invoice"] = json!({"id":"canary-invoice","hosted_url":"https://canary.invalid"});
    row["description"] = json!("canary@example.invalid");
    row["metadata"] = json!({"nested":[{"provider_token":"canary"}]});
    row["amount"] = json!("001.2300");
    row["created_at"] = json!("2026-02-28T23:59:59-08:00");
    let mut other = row.clone();
    other["id"] = json!("canary-other");
    other.as_object_mut().unwrap().remove("credit_note");

    let mut reply = Reply {
        status: 200,
        headers: Default::default(),
        body: json!({"data":[row,other,row],
            "pagination_metadata":{"has_more":true,"next_cursor":"canary-cursor"}}),
    };
    for name in [
        "authorization",
        "cookie",
        "set-cookie",
        "x-orb-signature",
        "location",
        "idempotency-key",
    ] {
        reply.headers.insert(name, "canary".parse().unwrap());
    }
    let out = projection.reply("history", &reply).unwrap();
    assert!(!out.to_string().contains("canary"));
    assert_eq!(out["headers"], json!({"idempotency-key":"key-1"}));
    assert_eq!(
        out["body"]["pagination_metadata"]["next_cursor"],
        "cursor-1"
    );
    let rows = &out["body"]["data"];
    assert_eq!(rows[0], rows[2]);
    assert_ne!(rows[0]["id"], rows[1]["id"]);
    assert_eq!(rows[0]["invoice"], rows[1]["invoice"]);
    assert_eq!(rows[0]["amount"], "001.2300");
    assert_eq!(rows[0]["created_at"], "2026-02-28T23:59:59-08:00");
    assert_eq!(rows[0].get("credit_note"), Some(&Value::Null));
    assert!(rows[1].get("credit_note").is_none());
    assert_eq!(projection.reply("history", &reply).unwrap(), out);
    reply
        .headers
        .insert("idempotency-key", "different".parse().unwrap());
    assert_eq!(
        projection.reply("history", &reply).unwrap()["headers"]["idempotency-key"],
        "key-2"
    );
}

#[test]
fn hostile_values_are_rejected_without_logging_and_financial_drift_is_located() {
    let tape = cassette();
    let expected = &tape["interactions"][10]["reply"];
    let mut reply = Reply {
        status: 200,
        headers: Default::default(),
        body: expected["body"].clone(),
    };
    let mut projection = Projection::default();
    for field in ["amount", "created_at", "type", "action"] {
        reply.body["data"][0][field] = json!("canary@example.invalid");
        let failure = projection.reply("history", &reply).unwrap_err();
        assert!(!format!("{failure:?}").contains("canary"));
        reply.body = expected["body"].clone();
    }
    reply.body["data"][0]["ending_balance"] = json!("7.00");
    let actual = projection.reply("history", &reply).unwrap();
    let diff = strict::compare(
        "balance-retry",
        11,
        "2026-03-01T00:00:20Z",
        expected,
        &actual,
    )
    .unwrap_err();
    assert_eq!(diff.field, "state.body.data[0].ending_balance");
    assert!(!format!("{diff:?}").contains("7.00"));

    reply.status = 409;
    reply.body = tape["interactions"][5]["reply"]["body"].clone();
    reply.body["detail"] = json!("canary@example.invalid");
    let safe = projection.reply("conflict", &reply).unwrap();
    assert_eq!(safe["body"]["detail"], "[withheld]");
    assert_eq!(safe["body"]["title"], "Request key already in use");
    sanitize::scan(&safe.to_string()).unwrap();
    reply.body = tape["interactions"][5]["reply"]["body"].clone();
    reply
        .headers
        .insert("idempotent-replayed", "canary".parse().unwrap());
    assert!(projection.reply("conflict", &reply).is_err());
}
