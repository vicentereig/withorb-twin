#[allow(dead_code)]
mod common;
#[path = "common/control.rs"]
mod control;
#[path = "webhooks/parity_51.rs"]
mod parity_51;
#[path = "webhooks/receiver.rs"]
mod receiver;
#[path = "vcr/strict.rs"]
mod strict;

use chrono::TimeDelta;
use common::Options;
use control::Client;
use orb_twin::{runtime::Instant, webhooks::verify};
use receiver::Recorder;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const BASE: &str = "/webhook_endpoints";
const A: &str = "https://a.example.invalid/hook?a=b";
const B: &str = "https://b.example.invalid/hook";
const TEST: &str = "resource_event.test";

fn scope() -> Value {
    json!({"run":"webhooks","account":"synthetic","mode":"test"})
}

fn call(c: &Client, method: &str, path: &str, body: Option<Value>, status: u16) -> Value {
    let reply = c.twin.call(
        path,
        Options {
            method,
            body,
            ..Options::default()
        },
    );
    assert_eq!(reply.status, status, "{method} {path}");
    if status != 201 {
        assert!(reply.body.get("secret").is_none());
    }
    reply.body
}

fn create(c: &Client, body: Value) -> Value {
    call(c, "POST", BASE, Some(body), 201)
}

fn path(endpoint: &Value) -> String {
    format!("{BASE}/{}", endpoint["id"].as_str().unwrap())
}

fn secret(endpoint: &Value) -> &str {
    endpoint["secret"].as_str().unwrap()
}

fn publish(c: &Client, event_type: &str, fields: Value) -> Value {
    c.ok(json!({"op":"webhook","event_type":event_type,"fields":fields}))
}

fn event(c: &Client) -> Value {
    publish(c, TEST, json!({"properties":{"message":"café 🌍 — 東京"}}))
}

fn drain(c: &Client) -> Value {
    c.ok(json!({"op":"drain","limit":500}))
}

fn advance(c: &Client, to: &str) -> Value {
    c.ok(json!({"op":"advance","to":to}))
}

#[test]
fn filtered_snapshots_and_secrets() {
    let c = Client::start(None, scope());
    let first = create(&c, json!({"url":A,"enabled_event_types":[TEST]}));
    let second = create(
        &c,
        json!({"url":B,"enabled_event_types":["customer.created"]}),
    );
    assert_ne!(secret(&first), secret(&second));
    assert_eq!(first["payload_style"], "standard");
    let a = Recorder::attach(&c, A, []);
    let b = Recorder::attach(&c, B, []);
    event(&c);
    assert_eq!(drain(&c)["count"], 1);
    a.next().checked(secret(&first));
    b.empty();
    let url = "https://snapshot.example.invalid/hook";
    let snapshot = create(&c, json!({"url":url}));
    let original = Recorder::attach(&c, url, []);
    assert_eq!(
        snapshot["enabled_event_types"].as_array().unwrap().len(),
        91
    );
    c.ok(json!({"op":"webhook_type","name":"fixture.new"}));
    let unchanged = call(
        &c,
        "PUT",
        &path(&first),
        Some(json!({"payload_style":"expanded"})),
        200,
    );
    assert_eq!(unchanged["enabled_event_types"], json!([TEST]));
    let refreshed = call(
        &c,
        "PUT",
        &path(&second),
        Some(json!({"enabled_event_types":null})),
        200,
    );
    assert_eq!(
        refreshed["enabled_event_types"].as_array().unwrap().len(),
        92
    );
    publish(&c, "fixture.new", json!({"properties":{}}));
    assert_eq!(drain(&c)["count"], 1);
    assert_eq!(b.next().checked(secret(&second))["type"], "fixture.new");
    a.empty();
    original.empty();
    let list = c.twin.get(BASE).body;
    assert_eq!(list["data"].as_array().unwrap().len(), 3);
    for row in list["data"].as_array().unwrap() {
        assert!(row.get("secret").is_none());
        assert_eq!(&call(&c, "GET", &path(row), None, 200), row);
    }
    let trace = c.inspect().to_string();
    assert!(!trace.contains(secret(&first)) && !trace.contains("café"));
}

#[test]
fn omitted_path_preserves_query_and_exact_receiver_on_create_and_edit() {
    let c = Client::start(None, scope());
    let implicit = "https://receiver.example.invalid?channel=events&tag=a%2Fb&tag=c+d";
    let explicit = "https://receiver.example.invalid/?channel=events&tag=a%2Fb&tag=c+d";
    let endpoint = create(&c, json!({"url":implicit,"enabled_event_types":[TEST]}));
    assert_eq!(endpoint["url"], implicit);
    // Both destinations have the same HTTP target but distinct private streams.
    let a = Recorder::attach(&c, implicit, [204, 204]);
    let b = Recorder::attach(&c, explicit, [204]);
    let deliver = |receiver: &Recorder| {
        let sent = event(&c);
        let report = drain(&c);
        assert_eq!(report["count"], 1);
        assert!(report["next_due"].is_null());
        assert_eq!(
            receiver.next().checked(secret(&endpoint))["id"],
            sent["event_id"]
        );
        a.empty();
        b.empty();
    };
    deliver(&a);
    for (url, receiver) in [(explicit, &b), (implicit, &a)] {
        let edited = call(&c, "PUT", &path(&endpoint), Some(json!({"url":url})), 200);
        assert_eq!(edited["url"], url);
        deliver(receiver);
    }
    assert_eq!(advance(&c, "2026-03-03T00:00:00Z")["count"], 0);
    let trace = c.inspect();
    assert_eq!(trace["pending"], json!([]));
    let attempts = trace["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 3);
    assert!(attempts.iter().all(|a| a["status"] == 204));
}

#[test]
fn retry_after_restart_freezes_bytes_and_signs_again() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("store");
    let c = Client::start(Some(&db), scope());
    let first = create(&c, json!({"url":A}));
    let second = create(&c, json!({"url":B,"payload_style":"expanded"}));
    let a = Recorder::attach(&c, A, [500]);
    let b = Recorder::attach(&c, B, [299]);
    let produced = event(&c);
    assert_eq!(drain(&c)["next_due"], "2026-03-01T00:00:05Z");
    let one = a.next();
    let body = one.checked(secret(&first));
    assert_eq!(body["id"], produced["event_id"]);
    assert_eq!(body["payload_style"], "standard");
    assert_eq!(body["properties"]["message"], "café 🌍 — 東京");
    assert!(std::str::from_utf8(&one.raw).unwrap().contains("東京"));
    assert_eq!(one.timestamp, "2026-03-01T00:00:00.000Z");
    let sibling = b.next().checked(secret(&second));
    assert_eq!(sibling["id"], body["id"]);
    assert_eq!(sibling["payload_style"], "expanded");
    let now: Instant = one.timestamp.parse().unwrap();
    let valid = |signature: &str, raw: &[u8], at: Instant| {
        verify(
            secret(&first),
            &one.timestamp,
            signature,
            raw,
            at,
            TimeDelta::seconds(60),
        )
    };
    assert!(valid(&format!("v1=bad {}", one.signature), &one.raw, now));
    assert!(!valid("v1=bad v1=wrong", &one.raw, now));
    assert!(!verify(
        secret(&first),
        "",
        &one.signature,
        &one.raw,
        now,
        TimeDelta::seconds(60)
    ));
    assert!(!valid(
        &one.signature,
        &[one.raw.as_slice(), b" "].concat(),
        now
    ));
    assert!(!valid(
        &one.signature,
        &one.raw,
        now + TimeDelta::seconds(61)
    ));
    assert!(!verify(
        secret(&second),
        &one.timestamp,
        &one.signature,
        &one.raw,
        now,
        TimeDelta::zero()
    ));
    call(
        &c,
        "PUT",
        &path(&first),
        Some(json!({"payload_style":"expanded"})),
        200,
    );
    drop(c);
    let c = Client::start(Some(&db), scope());
    let a = Recorder::attach(&c, A, [204]);
    let b = Recorder::attach(&c, B, []);
    assert_eq!(advance(&c, "2026-03-01T00:00:04.999Z")["count"], 0);
    assert_eq!(advance(&c, "2026-03-01T00:00:05Z")["count"], 1);
    let two = a.next();
    let retried = two.checked(secret(&first));
    assert_eq!(one.raw, two.raw);
    assert_eq!(two.timestamp, "2026-03-01T00:00:05.000Z");
    assert_ne!(one.signature, two.signature);
    let effects = BTreeSet::from([
        body["id"].as_str().unwrap(),
        retried["id"].as_str().unwrap(),
    ]);
    assert_eq!(effects.len(), 1);
    assert_eq!(advance(&c, "2026-03-03T00:00:00Z")["count"], 0);
    b.empty();
    assert_eq!(c.inspect()["outbox"].as_array().unwrap().len(), 1);
    event(&c);
    drain(&c);
    assert_eq!(
        a.next().checked(secret(&first))["payload_style"],
        "expanded"
    );
}

#[path = "webhooks/inventory.rs"]
mod inventory;

#[test]
fn registry_validation_pagination_limit_and_replay() {
    let c = Client::start(None, scope());
    for invalid in [
        json!({}),
        json!({"url":"http://127.0.0.1/"}),
        json!({"url":"https://"}),
        json!({"url":"https://user@a.invalid"}),
        json!({"url":format!("{A}{}", "x".repeat(2048))}),
        json!({"url":A,"unknown":1}),
        json!({"url":A,"payload_style":"small"}),
        json!({"url":A,"enabled_event_types":["invoice.issued.standard"]}),
        json!({"url":A,"enabled_event_types":[TEST,TEST]}),
    ] {
        call(&c, "POST", BASE, Some(invalid), 400);
    }
    let post = |headers| {
        c.twin.call(
            BASE,
            Options {
                method: "POST",
                headers,
                body: Some(json!({"url":"https://a.example.invalid/hook",
                    "enabled_event_types":["invoice.issued"],"payload_style":"standard"})),
                ..Options::default()
            },
        )
    };
    let preview = post(&[("Dry-Run", "True")]);
    assert_eq!(preview.status, 201);
    assert_eq!(preview.headers["orb-dry-run"], "true");
    assert_eq!(c.twin.get(BASE).body["data"], json!([]));
    let first = post(&[("Idempotency-Key", "create")]);
    let again = post(&[("Idempotency-Key", "create")]);
    assert_eq!((first.status, again.status), (201, 201));
    assert!(!secret(&first.body).is_empty());
    assert_eq!(again.headers["idempotent-replayed"], "true");
    assert!(first.body == again.body);
    let id = path(&first.body);
    let expected = json!({"id":first.body["id"],"created_at":"2026-03-01T00:00:00Z",
        "enabled":true,"url":"https://a.example.invalid/hook",
        "enabled_event_types":["invoice.issued"],"payload_style":"standard"});
    assert_eq!(call(&c, "GET", &id, None, 200), expected);
    let single = call(&c, "GET", &format!("{BASE}?limit=1"), None, 200);
    assert_eq!(single["data"], json!([expected]));
    assert_eq!(single["pagination_metadata"]["has_more"], false);
    call(&c, "PUT", &id, Some(json!({"url":null})), 400);
    call(
        &c,
        "PUT",
        &id,
        Some(json!({"url":B,"enabled_event_types":["bad"]})),
        400,
    );
    assert_eq!(call(&c, "GET", &id, None, 200), expected);
    advance(&c, "2026-03-01T00:00:01Z");
    for i in 1..20 {
        create(
            &c,
            json!({"url":format!("https://example.invalid/{i}"),"enabled_event_types":[]}),
        );
    }
    let full = call(&c, "GET", BASE, None, 200);
    assert_eq!(full["data"].as_array().unwrap().len(), 20);
    let error = call(&c, "POST", BASE, Some(json!({"url":B})), 400);
    assert_eq!(
        error["type"],
        "https://docs.withorb.com/reference/error-responses#400-constraint-violation"
    );
    assert_eq!(call(&c, "GET", BASE, None, 200), full);
    let newest = call(&c, "GET", &format!("{BASE}?limit=1"), None, 200);
    assert_eq!(newest["data"], json!([full["data"][0]]));
    assert_eq!(newest["pagination_metadata"]["has_more"], true);
    let cursor = newest["pagination_metadata"]["next_cursor"]
        .as_str()
        .unwrap();
    let next = call(
        &c,
        "GET",
        &format!("{BASE}?limit=1&cursor={cursor}"),
        None,
        200,
    );
    assert_eq!(next["data"], json!([full["data"][1]]));
    assert!(
        full["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e.get("secret").is_none())
    );
    let page = call(&c, "GET", &format!("{BASE}?limit=19"), None, 200);
    assert_eq!(page["data"].as_array().unwrap().len(), 19);
    let token = page["pagination_metadata"]["next_cursor"].as_str().unwrap();
    let last = call(&c, "GET", &format!("{BASE}?cursor={token}"), None, 200);
    assert_eq!(
        last["pagination_metadata"],
        json!({"has_more":false,"next_cursor":null})
    );
    assert_eq!(last["data"][0]["id"], first.body["id"]);
    call(&c, "DELETE", &id, None, 204);
    let missing = call(&c, "GET", &id, None, 404);
    assert_eq!(
        missing["type"],
        "https://docs.withorb.com/reference/error-responses#404-resource-not-found"
    );
    call(&c, "DELETE", &id, None, 404);
    create(&c, json!({"url":B}));
}

#[test]
fn cancellation_and_unmapped_receivers() {
    let c = Client::start(None, scope());
    let first = create(&c, json!({"url":A}));
    let second = create(&c, json!({"url":B}));
    let a = Recorder::attach(&c, A, [500]);
    let b = Recorder::attach(&c, B, [302]);
    let before = c.inspect();
    for bad in [
        json!({"event_type":"no.such","fields":{"properties":{}}}),
        json!({"event_type":"invoice.issued","fields":{"properties":{}}}),
        json!({"event_type":TEST,"fields":{"id":"spoof","properties":{}}}),
    ] {
        let mut command = bad;
        command["op"] = json!("webhook");
        assert_eq!(c.call(command)["error"], "control_rejected");
    }
    assert_eq!(c.inspect(), before);
    event(&c);
    assert_eq!(drain(&c)["count"], 2);
    a.next().checked(secret(&first));
    b.next().checked(secret(&second));
    assert_eq!(c.inspect()["pending"].as_array().unwrap().len(), 2);
    call(&c, "POST", &format!("{}/disable", path(&first)), None, 200);
    call(&c, "DELETE", &path(&second), None, 204);
    event(&c);
    call(&c, "POST", &format!("{}/enable", path(&first)), None, 200);
    assert_eq!(advance(&c, "2026-03-02T00:00:00Z")["count"], 0);
    a.empty();
    b.empty();
    event(&c);
    assert_eq!(drain(&c)["count"], 1);
    a.next().checked(secret(&first));
    call(
        &c,
        "PUT",
        &path(&first),
        Some(json!({"url":"https://not-designated.invalid/no"})),
        200,
    );
    event(&c);
    assert_eq!(advance(&c, "2026-03-05T00:00:00Z")["count"], 8);
    let trace = c.inspect();
    let attempts = &trace["attempts"].as_array().unwrap()[3..];
    let mut due: Instant = "2026-03-02T00:00:00Z".parse().unwrap();
    for (i, delay) in [0, 5, 300, 1800, 7200, 18000, 36000, 36000]
        .into_iter()
        .enumerate()
    {
        due += TimeDelta::seconds(delay);
        assert_eq!(attempts[i]["at"], json!(due));
        assert_eq!(attempts[i]["number"], i + 1);
        assert_eq!(attempts[i]["outcome"], "timeout");
    }
    assert_eq!(trace["pending"], json!([]));
    a.empty();
    b.empty();
}

#[test]
fn cancellation_during_delivery_keeps_only_the_dispatched_attempt() {
    enum Change {
        Disable,
        Delete,
        Reenable,
    }
    for change in [Change::Disable, Change::Delete, Change::Reenable] {
        let c = Client::launch(None, scope());
        // A single stale 500 would immediately disable a re-enabled endpoint.
        c.ok(json!({"op":"initialize","revision":"synthetic-1",
            "settings":{"providers":{"webhooks":{"minimum_attempts":1}}}}));
        let endpoint = create(&c, json!({"url":A}));
        let url = path(&endpoint);
        let (respond, reply) = tokio::sync::oneshot::channel();
        let receiver = Recorder::with_replies(&c, A, [async { reply.await.unwrap() }]);
        let sent = event(&c);
        event(&c);
        let pending = c.inspect()["pending"].clone();
        assert_eq!(pending.as_array().unwrap().len(), 2);
        let (status, outcome) = std::thread::scope(|s| {
            let driver = s.spawn(|| drain(&c));
            let body = receiver.next().checked(secret(&endpoint));
            assert_eq!(body["id"], sent["event_id"]);
            // Hold the response until the management transaction has committed.
            let result = match change {
                Change::Delete => {
                    call(&c, "DELETE", &url, None, 204);
                    (204, "success")
                }
                Change::Disable | Change::Reenable => {
                    call(&c, "POST", &format!("{url}/disable"), None, 200);
                    if matches!(change, Change::Reenable) {
                        call(&c, "POST", &format!("{url}/enable"), None, 200);
                    }
                    (500, "rejection")
                }
            };
            respond.send(result.0).unwrap();
            let report = driver.join().unwrap();
            assert_eq!(report["count"], 1);
            assert!(report["next_due"].is_null());
            result
        });
        assert_eq!(advance(&c, "2026-03-02T00:00:00Z")["count"], 0);
        receiver.empty();
        let trace = c.inspect();
        assert_eq!(trace["pending"], json!([]));
        assert_eq!(trace["executed"], json!([pending[0]]));
        assert_eq!(
            trace["attempts"],
            json!([{
                "id":sent["event_id"], "endpoint_id":endpoint["id"],
                "correlation":sent["correlation"], "at":pending[0]["due"],
                "number":1, "status":status, "outcome":outcome
            }])
        );
        match change {
            Change::Delete => {
                call(&c, "GET", &url, None, 404);
            }
            Change::Disable => assert_eq!(call(&c, "GET", &url, None, 200)["enabled"], false),
            Change::Reenable => {
                assert_eq!(call(&c, "GET", &url, None, 200)["enabled"], true);
                let fresh = event(&c);
                assert_eq!(drain(&c)["count"], 1);
                assert_eq!(
                    receiver.next().checked(secret(&endpoint))["id"],
                    fresh["event_id"]
                );
            }
        }
    }
}

#[test]
fn seven_day_window_is_strict_and_per_endpoint() {
    let c = Client::start(None, scope());
    let first = create(&c, json!({"url":A}));
    let second = create(&c, json!({"url":B}));
    let a = Recorder::attach(
        &c,
        A,
        std::iter::once(204).chain([500; 99]).chain([204, 500]),
    );
    let b = Recorder::attach(&c, B, std::iter::once(204).chain([503; 100]));
    // This success must age out of the denominator.
    event(&c);
    assert_eq!(drain(&c)["count"], 2);
    advance(&c, "2026-03-08T00:00:00Z");
    for _ in 0..12 {
        event(&c);
    }
    // Bound each control round trip to a single wave of 24 HTTP requests.
    let mut wave = drain(&c);
    assert_eq!(wave["count"], 24);
    for _ in 0..7 {
        wave = advance(&c, wave["next_due"].as_str().unwrap());
        assert_eq!(wave["count"], 24);
    }
    assert!(wave["next_due"].is_null());
    advance(&c, "2026-03-10T00:00:00Z");
    assert_eq!(c.inspect()["pending"], json!([]));
    let enabled = |endpoint: &Value| call(&c, "GET", &path(endpoint), None, 200)["enabled"] == true;
    assert!(enabled(&first) && enabled(&second));
    event(&c);
    assert_eq!(advance(&c, "2026-03-10T00:35:04Z")["count"], 6);
    assert!(enabled(&first) && enabled(&second));
    assert_eq!(advance(&c, "2026-03-10T00:35:05Z")["count"], 2);
    assert!(enabled(&first) && !enabled(&second));
    let trace = c.inspect();
    assert_eq!(trace["pending"], json!([]));
    for (endpoint, recorder, errors) in [(&first, &a, 99), (&second, &b, 100)] {
        let attempts: Vec<_> = trace["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|attempt| attempt["endpoint_id"] == endpoint["id"])
            .collect();
        assert_eq!(attempts.len(), 101);
        assert_eq!(
            attempts
                .iter()
                .filter(|attempt| attempt["status"].as_u64().unwrap() >= 500)
                .count(),
            errors
        );
        for attempt in attempts {
            let capture = recorder.next();
            assert_eq!(capture.checked(secret(endpoint))["id"], attempt["id"]);
        }
    }
    // At 100/101 even rounding to one decimal place would miss the crossing.
    let crossing = event(&c);
    assert_eq!(drain(&c)["count"], 1);
    assert_eq!(a.next().checked(secret(&first))["id"], crossing["event_id"]);
    b.empty();
    assert!(!enabled(&first));
    assert_eq!(c.inspect()["pending"], json!([]));
    call(&c, "POST", &format!("{}/enable", path(&first)), None, 200);
    call(&c, "POST", &format!("{}/enable", path(&second)), None, 200);
    event(&c);
    assert_eq!(drain(&c)["count"], 2);
    a.next().checked(secret(&first));
    b.next().checked(secret(&second));
    assert!(enabled(&first) && enabled(&second));
}

#[test]
fn checkpoint_replays_one_delivery_without_repeating_the_producer() {
    let c = Client::start(None, scope());
    let endpoint = create(&c, json!({"url":A}));
    let recorder = Recorder::attach(&c, A, [429, 204, 204]);
    let produced = event(&c);
    drain(&c);
    let initial = recorder.next();
    c.ok(json!({"op":"checkpoint","label":"pending"}));
    advance(&c, "2026-03-01T00:00:05Z");
    let retry = recorder.next();
    let after = c.inspect();
    c.ok(json!({"op":"restore","label":"pending"}));
    advance(&c, "2026-03-01T00:00:05Z");
    let restored = recorder.next();
    assert_eq!(restored.raw, retry.raw);
    assert_eq!(restored.signature, retry.signature);
    assert_eq!(after, c.inspect());
    let mut processed = BTreeSet::new();
    let mut balance = 0;
    for captured in [initial, retry, restored] {
        let body = captured.checked(secret(&endpoint));
        assert_eq!(body["id"], produced["event_id"]);
        if processed.insert(body["id"].as_str().unwrap().to_owned()) {
            balance += 7;
        }
    }
    assert_eq!(balance, 7);
    assert_eq!(after["outbox"].as_array().unwrap().len(), 1);
    assert_eq!(after["pending"], json!([]));
}

#[test]
fn no_cross_scope_delivery_or_secret_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("store");
    let c = Client::start(Some(&db), scope());
    let first = create(&c, json!({"url":A}));
    let recorder = Recorder::attach(&c, A, []);
    event(&c);
    for other in [
        json!({"run":"webhooks","account":"other","mode":"test"}),
        json!({"run":"webhooks","account":"synthetic","mode":"live"}),
    ] {
        let isolated = Client::start(Some(&db), other);
        call(&isolated, "GET", &path(&first), None, 404);
        assert_eq!(c.twin.get(BASE).body["data"].as_array().unwrap().len(), 1);
        assert_eq!(isolated.twin.get(BASE).body["data"], json!([]));
        assert_eq!(drain(&isolated)["count"], 0);
        let endpoint = create(&isolated, json!({"url":A}));
        assert_ne!(secret(&first), secret(&endpoint));
        event(&isolated);
        assert_eq!(drain(&isolated)["count"], 1);
        assert_eq!(isolated.inspect()["attempts"][0]["outcome"], "timeout");
    }
    recorder.empty();
    assert_eq!(drain(&c)["count"], 1);
    recorder.next().checked(secret(&first));
}

#[test]
fn lost_ack_times_out_and_can_retry_on_a_fresh_stream() {
    use std::{
        io::{BufRead, BufReader, Write},
        os::unix::net::UnixStream,
        time::Duration,
    };
    let c = Client::start(None, scope());
    let endpoint = create(&c, json!({"url":A}));
    let stalled = Recorder::attach(&c, A, [0]);
    event(&c);
    // Allow the real transport timeout to expire. No virtual time passes.
    let mut stream = UnixStream::connect(&c.socket).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let command = json!({"scope":scope(),"command":{"op":"drain","limit":1}});
    writeln!(stream, "{command}").unwrap();
    let initial = stalled.next();
    initial.checked(secret(&endpoint));
    let mut line = String::new();
    BufReader::new(stream).read_line(&mut line).unwrap();
    let report: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(report["next_due"], "2026-03-01T00:00:05Z");
    assert_eq!(c.inspect()["attempts"][0]["outcome"], "timeout");
    let ready = Recorder::attach(&c, A, [200]);
    assert_eq!(advance(&c, "2026-03-01T00:00:05Z")["count"], 1);
    let next = ready.next();
    next.checked(secret(&endpoint));
    assert_eq!(initial.raw, next.raw);
    assert_eq!(c.inspect()["pending"], json!([]));
}
