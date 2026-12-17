use super::*;
use common::Options;
use control::Client;

const ANCHOR: &str = "2026-03-01T00:00:00.000Z";
fn cassette() -> Value {
    serde_json::from_str(include_str!("usage.json")).expect("invalid synthetic cassette")
}

fn diff(step: usize, at: &str, field: &'static str) -> Difference {
    Difference {
        scenario: "usage",
        step,
        field,
        at: at.into(),
    }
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

fn client(mut send: impl FnMut(i64, Value) -> Check<Value>) -> Check<Vec<Value>> {
    let ping = json!({"method":"GET","account":"synthetic","target":"/ping","headers":{}});
    let upload = json!({"method":"POST","account":"synthetic","target":"/ingest","headers":{"idempotency-key":"upload"},
        "body":{"events":[{"idempotency_key":"row","external_customer_id":"sample","event_name":"calls",
        "properties":{"units":7},"timestamp":"2026-02-28T23:59:59Z"}]}});
    let search = json!({"method":"POST","account":"synthetic","target":"/events/search","headers":{},
        "body":{"timeframe_start":"2026-02-28T23:59:00Z","timeframe_end":START,"event_ids":["row"]}});
    Ok(vec![
        send(0, ping)?,
        send(0, upload.clone())?,
        send(5, upload)?,
        send(5, search)?,
    ])
}

fn instant(seconds: i64) -> String {
    (ANCHOR.parse::<orb_twin::runtime::Instant>().unwrap() + chrono::TimeDelta::seconds(seconds))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn matches(step: usize, at: &str, expected: &Value, req: &Value) -> Check<()> {
    for value in [req, expected] {
        let target = value["target"].as_str().unwrap_or("");
        if !target.starts_with('/')
            || target.starts_with("//")
            || target.starts_with("/v1/")
            || target.contains(['#', '\\'])
        {
            return Err(diff(step, at, "egress"));
        }
    }
    // Raw target equality includes every repeated query value in order.
    // Object equality is canonical, array order, missing and null remain distinct.
    for field in ["method", "target", "account", "headers", "body"] {
        if expected.get(field) != req.get(field) {
            return Err(diff(step, at, field));
        }
    }
    if expected != req {
        return Err(diff(step, at, "request"));
    }
    Ok(())
}

pub(super) fn playback(mut tape: Value) -> Check<Vec<Value>> {
    let rows = tape
        .as_object_mut()
        .and_then(|o| o.remove("interactions"))
        .ok_or_else(|| diff(0, ANCHOR, "interactions"))?;
    if tape
        != json!({"source":"synthetic","client":"rust-loopback","retries":0,"fixture":common::DEFAULT,"anchor":ANCHOR,"initial":"empty"})
    {
        return Err(diff(0, ANCHOR, "metadata"));
    }
    let rows = rows
        .as_array()
        .ok_or_else(|| diff(0, ANCHOR, "interactions"))?;
    let mut index = 0;
    let replies = client(|offset, req| {
        let at = instant(offset);
        let fail = |field| diff(index + 1, &at, field);
        let row = rows.get(index).ok_or_else(|| fail("missing"))?;
        if row.as_object().is_none_or(|obj| obj.len() != 3) {
            return Err(fail("interaction"));
        }
        if row["offset_seconds"] != offset {
            return Err(fail("offset"));
        }
        matches(index + 1, &at, &row["request"], &req)?;
        let path = req["target"].as_str().unwrap();
        let reply = &row["reply"];
        // The second upload must demonstrate replay even if a future regression
        // also drops the header on the service side.
        let expected_headers = match index {
            1 => json!({"idempotency-key":"upload"}),
            2 => json!({"idempotency-key":"upload","idempotent-replayed":"true"}),
            _ => json!({}),
        };
        if reply.as_object().is_none_or(|o| o.len() != 3) || reply["headers"] != expected_headers {
            return Err(fail("reply headers"));
        }
        let mut check = json!({path:reply["body"]});
        if let Some(body) = req.get("body") {
            check[format!("{path}-request")] = body.clone();
        }
        if reply["status"] != 200 || !CONTRACT.is_valid(&check) {
            return Err(fail("schema"));
        }
        index += 1;
        Ok(reply.clone())
    })?;
    if index != rows.len() {
        return Err(diff(index + 1, &instant(5), "unused"));
    }
    Ok(replies)
}

pub(super) fn verify() -> Check<()> {
    let saved = playback(cassette())?;
    // Only the independent client creates requests for this pass.
    let c = Client::start(
        None,
        json!({"run":"usage","account":"synthetic","mode":"test"}),
    );
    c.ok(json!({"op":"checkpoint","label":"clean"}));
    let mut trace = Vec::new();
    for _ in 0..2 {
        trace.clear();
        let mut index = 0;
        client(|offset, req| {
            let at = instant(offset);
            c.ok(json!({"op":"advance","to":at}));
            let headers = req["headers"]
                .as_object()
                .unwrap()
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str().unwrap()))
                .collect::<Vec<_>>();
            let reply = common::request(
                c.twin.startup["baseUrl"].as_str().unwrap(),
                req["target"].as_str().unwrap(),
                Options {
                    method: req["method"].as_str().unwrap(),
                    headers: &headers,
                    body: req.get("body").cloned(),
                    ..Default::default()
                },
            )
            .map_err(|_| diff(index + 1, &at, "transport"))?;
            let mut observed = json!({"status":reply.status,"headers":{},"body":reply.body});
            for h in ["idempotent-replayed", "idempotency-key", "orb-dry-run"] {
                if let Some(value) = reply.headers.get(h) {
                    observed["headers"][h] = json!(value.to_str().map_err(|_| diff(
                        index + 1,
                        &at,
                        "headers"
                    ))?);
                }
            }
            for field in ["status", "headers", "body"] {
                if saved[index][field] != observed[field] {
                    return Err(diff(index + 1, &at, field));
                }
            }
            if saved[index] != observed {
                return Err(diff(index + 1, &at, "reply"));
            }
            let op = API["paths"][req["target"].as_str().unwrap()]
                [req["method"].as_str().unwrap().to_lowercase()]["operationId"]
                .as_str()
                .unwrap();
            trace.push(step(op, &at, &observed, Some("HTTP")));
            index += 1;
            Ok(observed)
        })?;
        c.ok(json!({"op":"restore","label":"clean"}));
    }
    audit::finish("usage", &trace)
}

#[test]
fn rejects_unused_missing_drift_and_egress_separately() {
    for (field, step) in [
        ("unused", 5),
        ("missing", 4),
        ("schema", 1),
        ("egress", 1),
        ("headers", 2),
        ("metadata", 0),
        ("interaction", 1),
        ("reply headers", 1),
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
            "egress" => {
                rows[0]["request"]["target"] = json!("https://private-marker.invalid/v1/ping")
            }
            "headers" => {
                rows[1]["request"]["headers"]["authorization"] = json!("Bearer private-marker")
            }
            "interaction" => rows[0]["extra"] = json!("private-marker"),
            "reply headers" => rows[0]["reply"]["headers"]["set-cookie"] = json!("private-marker"),
            "offset" => rows[1]["offset_seconds"] = json!(4),
            _ => tape["source"] = json!("observation"),
        }
        let failure = playback(tape).unwrap_err();
        assert_eq!((failure.field, failure.step), (field, step));
        assert!(!format!("{failure:?}").contains("private-marker"));
    }
    for base in [
        "https://api.withorb.com/v1",
        "http://127.0.0.1:80/v1/v1",
        "http://127.0.0.1:80@private-marker.invalid/v1",
    ] {
        assert!(common::request(base, "/ping", Options::default()).is_err());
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
        let err = playback(tape).unwrap_err();
        assert_eq!((err.step, err.field), (index + 1, "reply headers"));
    }
}

#[test]
fn strict_request_identity() {
    let req = json!({"method":"POST","account":"a","target":"/plans?x=a&x=b","headers":{"dry-run":"true","include-changed-resources":"true","idempotency-key":"x"},"body":{"a":1,"b":[null,2]}});
    let mut v = req.clone();
    v["body"] = json!({"b":[null,2],"a":1});
    matches(1, ANCHOR, &req, &v).unwrap();
    for (field, value) in [
        ("target", json!("/plans?x=b&x=a")),
        ("account", json!("b")),
        ("body", json!({"a":1,"b":[2,null]})),
        ("body", Value::Null),
        ("method", json!("GET")),
    ] {
        let mut v = req.clone();
        v[field] = value;
        assert_eq!(matches(1, ANCHOR, &req, &v).unwrap_err().field, field);
    }
    for name in ["dry-run", "include-changed-resources", "idempotency-key"] {
        let mut v = req.clone();
        v["headers"].as_object_mut().unwrap().remove(name);
        assert!(matches(1, ANCHOR, &req, &v).is_err());
    }
    v.as_object_mut().unwrap().remove("body");
    let mut null = v.clone();
    null["body"] = Value::Null;
    assert!(matches(1, ANCHOR, &null, &v).is_err());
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
