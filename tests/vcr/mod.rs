use super::*;
pub(super) mod strict;
use strict::ANCHOR;

fn cassette() -> Value {
    serde_json::from_str(include_str!("usage.json")).expect("invalid synthetic cassette")
}

// Validate the saved bodies independently of the server. This cassette uses
// literal JSON operations only. Never resolve a reference outside the snapshot.
static CONTRACT: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    let mut schema =
        json!({"components":API["components"],"properties":{},"additionalProperties":false});
    for (method, path) in [
        ("get", "/ping"),
        ("post", "/ingest"),
        ("post", "/events/search"),
    ] {
        let op = &API["paths"][path][method];
        if let Some(body) = op.get("requestBody") {
            schema["properties"][format!("{path}-request")] =
                body["content"]["application/json"]["schema"].clone();
        }
        let body = &op["responses"]["200"]["content"]["application/json"]["schema"];
        assert!(body.is_object());
        schema["properties"][path] = body.clone();
    }
    jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .expect("pinned contract")
});

fn requests() -> Vec<(i64, Value)> {
    let ping = json!({"method":"GET","account":"synthetic","target":"/ping","headers":{}});
    let upload = json!({"method":"POST","account":"synthetic","target":"/ingest","headers":{"idempotency-key":"upload"},
        "body":{"events":[{"idempotency_key":"row","external_customer_id":"sample","event_name":"calls",
        "properties":{"units":7},"timestamp":"2026-02-28T23:59:59Z"}]}});
    let search = json!({"method":"POST","account":"synthetic","target":"/events/search","headers":{},
        "body":{"timeframe_start":"2026-02-28T23:59:00Z","timeframe_end":START,"event_ids":["row"]}});
    vec![(0, ping), (0, upload.clone()), (5, upload), (5, search)]
}

fn instant(seconds: i64) -> String {
    (ANCHOR.parse::<orb_twin::runtime::Instant>().unwrap() + chrono::TimeDelta::seconds(seconds))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn playback(tape: &Value) -> Result<(), strict::Difference> {
    let requests = requests();
    let saved = strict::playback("usage", tape, &requests)?;
    for (index, ((offset, req), reply)) in requests.iter().zip(saved).enumerate() {
        let at = instant(*offset);
        let path = req["target"].as_str().unwrap();
        let mut check = json!({path:reply["body"]});
        if let Some(body) = req.get("body") {
            check[format!("{path}-request")] = body.clone();
        }
        if reply["status"] != 200 || !CONTRACT.is_valid(&check) {
            return Err(strict::Difference {
                scenario: "usage".into(),
                step: index + 1,
                field: "schema".into(),
                at,
            });
        }
        let headers = match index {
            1 => json!({"idempotency-key":"upload"}),
            2 => json!({"idempotency-key":"upload","idempotent-replayed":"true"}),
            _ => json!({}),
        };
        strict::compare(
            "usage",
            index + 1,
            &at,
            &json!({"headers": headers}),
            &json!({"headers": reply["headers"]}),
        )?;
        // Independent invariants prevent a jointly regressed server and tape
        // from turning a rejected or double-counted upload into a passing run.
        match index {
            1 | 2 => strict::compare(
                "usage",
                index + 1,
                &at,
                &json!({"validation_failed":[]}),
                &json!({"validation_failed":reply["body"]["validation_failed"]}),
            )?,
            3 => {
                let rows = &reply["body"]["data"];
                let actual = json!({"count":rows.as_array().map(Vec::len),"id":rows[0]["id"],"units":rows[0]["properties"]["units"]});
                strict::compare(
                    "usage",
                    4,
                    &at,
                    &json!({"count":1,"id":"row","units":7}),
                    &actual,
                )?;
            }
            _ => {}
        }
    }
    Ok(())
}

pub(super) fn verify() -> Result<(), String> {
    let tape = cassette();
    playback(&tape).map_err(|e| format!("{e:?}"))?;
    let requests = requests();
    let replies = strict::replay("usage", &tape, &requests).map_err(|e| format!("{e:?}"))?;
    let mut trace = Vec::new();
    for ((offset, req), observed) in requests.iter().zip(replies) {
        let op = API["paths"][req["target"].as_str().unwrap()]
            [req["method"].as_str().unwrap().to_lowercase()]["operationId"]
            .as_str()
            .unwrap();
        trace.push(step(op, &instant(*offset), &observed, Some("HTTP")));
    }
    audit::finish("usage", &trace).map_err(|e| format!("{e:?}"))
}

#[test]
fn rejects_unused_missing_drift_and_egress_separately() {
    for (field, step) in [
        ("unused", 5),
        ("missing", 4),
        ("schema", 1),
        ("request.target", 1),
        ("request.headers", 2),
        ("metadata", 0),
        ("interaction", 1),
        ("reply.headers", 1),
        ("offset", 2),
    ] {
        let mut tape = cassette();
        let rows = tape["interactions"].as_array_mut().unwrap();
        match field {
            "unused" => rows.push(json!({"secret":"private-marker"})),
            "missing" => {
                rows.pop();
            }
            "schema" => rows[0]["reply"]["body"] = json!({"private-marker":42}),
            "request.target" => {
                rows[0]["request"]["target"] = json!("https://private-marker.invalid/v1/ping")
            }
            "request.headers" => {
                rows[1]["request"]["headers"]["authorization"] = json!("Bearer private-marker")
            }
            "interaction" => rows[0]["extra"] = json!("private-marker"),
            "reply.headers" => rows[0]["reply"]["headers"]["set-cookie"] = json!("private-marker"),
            "offset" => rows[1]["offset_seconds"] = json!(4),
            _ => tape["source"] = json!("observation"),
        }
        let failure = playback(&tape).unwrap_err();
        assert_eq!((failure.field.as_str(), failure.step), (field, step));
        assert!(!format!("{failure:?}").contains("private-marker"));
    }
    for base in [
        "https://api.withorb.com/v1",
        "http://127.0.0.1:80/v1/v1",
        "http://127.0.0.1:80@private-marker.invalid/v1",
    ] {
        assert!(common::request(base, "/ping", common::Options::default()).is_err());
    }
}

#[test]
fn replay_marker_is_required_only_on_the_repeated_upload() {
    for (index, headers) in [
        (
            1,
            json!({"idempotency-key":"upload","idempotent-replayed":"true"}),
        ),
        (2, json!({"idempotency-key":"upload"})),
    ] {
        let mut tape = cassette();
        tape["interactions"][index]["reply"]["headers"] = headers;
        let err = playback(&tape).unwrap_err();
        assert_eq!(err.step, index + 1);
        assert!(err.field.starts_with("state.headers."));
    }
}

#[test]
fn schema_valid_usage_drift_is_still_a_failure() {
    let mut tape = cassette();
    tape["interactions"][3]["reply"]["body"]["data"][0]["properties"]["units"] = json!(14);
    let err = playback(&tape).unwrap_err();
    assert_eq!((err.step, err.field.as_str()), (4, "state.units"));
    let mut tape = cassette();
    let rows = tape["interactions"][3]["reply"]["body"]["data"]
        .as_array_mut()
        .unwrap();
    rows.push(rows[0].clone());
    let err = playback(&tape).unwrap_err();
    assert_eq!((err.step, err.field.as_str()), (4, "state.count"));
}

// A synthetic callback exercises the post-sanitization playback boundary.
// Never persist the endpoint secret, original signature or raw incoming bytes.
#[test]
fn resign_synthetic_callback_and_reject_tampering() {
    use hmac::{Hmac, Mac};
    use orb_twin::webhooks::verify;
    let mut schema=API["webhooks"]["resource_event.test"]["post"]["requestBody"]["content"]["application/json"]["schema"].clone();
    schema["components"] = API["components"].clone();
    let validator = jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap();
    let body = json!({"id":"fixture-event","type":"resource_event.test","created_at":START,
        "payload_style":"standard","properties":{"message":"synthetic"}});
    assert!(validator.is_valid(&body));
    let mut bytes = serde_json::to_vec(&body).unwrap();
    let key = "synthetic-replay-only";
    let mut mac = Hmac::<Sha256>::new_from_slice(key.as_bytes()).unwrap();
    mac.update(format!("v1:{ANCHOR}:").as_bytes());
    mac.update(&bytes);
    let signature = format!("v1={:x}", mac.finalize().into_bytes());
    let check = |raw: &[u8], stamp: &str| {
        verify(
            key,
            stamp,
            &signature,
            raw,
            stamp.parse().unwrap(),
            chrono::TimeDelta::zero(),
        )
    };
    assert!(check(&bytes, ANCHOR));
    assert!(!check(&bytes, &instant(5)));
    bytes.push(b' ');
    assert!(!check(&bytes, ANCHOR));
}
