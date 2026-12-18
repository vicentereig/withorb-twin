//! Production service, synthetic identities and a private virtual clock.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;

use common::{Options, Reply, Twin};
use control::Client;
use serde_json::{Value, json};
use std::{path::Path, sync::Barrier, thread};

const AT: &str = "2026-02-28T23:30:00Z";
const VOLUME: &str = "/events/volume?timeframe_start=2026-02-28T23:00:00Z";
const ALIAS: &str = "Unresolved/?%+";

fn start(db: Option<&Path>, account: &str, mode: &str, settings: Value) -> Client {
    let c = Client::launch(db, json!({"run":"events","account":account,"mode":mode}));
    c.ok(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
    c
}

fn event(key: &str) -> Value {
    json!({"event_name":"request completed", "timestamp":AT, "idempotency_key":key,
        "external_customer_id":ALIAS, "properties":{"quantity":2.5,"matrix":"003","ok":true}})
}

fn post(t: &Twin, path: &str, body: Value, headers: &[(&str, &str)]) -> Reply {
    t.call(
        path,
        Options {
            method: "POST",
            body: Some(body),
            headers,
            ..Default::default()
        },
    )
}

fn ingest(t: &Twin, events: Value, key: &str) -> Reply {
    post(
        t,
        "/ingest",
        json!({"events":events}),
        &[("Idempotency-Key", key)],
    )
}

fn accepted(r: &Reply) {
    assert_eq!(r.status, 200, "{r:?}");
    assert_eq!(r.body, json!({"validation_failed":[]}));
}

fn problem(r: &Reply, status: u16, suffix: &str) {
    assert_eq!(r.status, status, "{r:?}");
    assert_eq!(r.body["status"], status);
    assert_eq!(
        r.body["type"],
        format!("https://docs.withorb.com/reference/error-responses#{status}-{suffix}")
    );
}

fn data(r: Reply) -> Value {
    assert_eq!(r.status, 200, "{r:?}");
    assert!(r.body["data"].is_array());
    r.body["data"].clone()
}

fn search(t: &Twin, ids: Value) -> Value {
    data(post(t, "/events/search", json!({"event_ids":ids}), &[]))
}

fn calls() -> Value {
    json!({"event_name":"calls","external_customer_id":"a","timestamp":AT,
        "idempotency_key":"E1","properties":{"units":4,"region":"004","paid":true}})
}

#[test]
fn late_unresolved_calls_land_once_in_february_after_subscription_creation() {
    let c = start(
        None,
        "synthetic",
        "test",
        json!({"clock":"2026-03-01T00:15:00Z"}),
    );
    let t = &c.twin;
    let create = |path: &str, body| {
        let r = post(t, path, body, &[]);
        assert_eq!(r.status, 201, "{path} {r:?}");
        r.body
    };
    let item = create("/items", json!({"name":"Requests"}));
    let metric = create(
        "/metrics",
        json!({"name":"Calls","item_id":item["id"],"description":null,
        "sql":"SELECT SUM(units) FROM events WHERE event_name = 'calls'"}),
    );
    let plan = create(
        "/plans",
        json!({"name":"Metered","currency":"USD","prices":[{"price":{
            "name":"Calls","item_id":item["id"],"billable_metric_id":metric["id"],
            "currency":"USD","cadence":"monthly","model_type":"unit","unit_config":{"unit_amount":"0.25"}
        }}]}),
    );

    let alias = "/customers/external_customer_id/a";
    assert_eq!(t.get(alias).status, 404);
    assert_eq!(search(t, json!(["E1"])), json!([]));
    let upload = post(
        t,
        "/ingest",
        json!({"events":[calls()]}),
        &[("Dry-Run", "True")],
    );
    accepted(&upload);
    assert!(!upload.headers.contains_key("orb-dry-run"));
    let original = json!([{"id":"E1","external_customer_id":"a","customer_id":null,
        "timestamp":AT,"event_name":"calls","properties":calls()["properties"],"deprecated":false}]);
    assert_eq!(search(t, json!(["E1"])), original);
    assert_eq!(search(t, json!(["e1"])), json!([]));
    assert_eq!(t.get(alias).status, 404);
    let volume = "/events/volume?timeframe_start=2026-02-28T23:15:00Z&limit=1";
    let first = t.get(volume);
    assert_eq!(first.status, 200);
    assert_eq!(
        first.body["data"],
        json!([{"timeframe_start":"2026-03-01T00:00:00Z",
        "timeframe_end":"2026-03-01T01:00:00Z","count":0}])
    );
    assert_eq!(first.body["pagination_metadata"]["has_more"], true);
    let cursor = first.body["pagination_metadata"]["next_cursor"]
        .as_str()
        .unwrap();
    let last = t.get(&format!("{volume}&cursor={cursor}"));
    assert_eq!(last.status, 200);
    assert_eq!(
        last.body,
        json!({"data":[{"timeframe_start":"2026-02-28T23:00:00Z",
        "timeframe_end":"2026-03-01T00:00:00Z","count":1}],
        "pagination_metadata":{"has_more":false,"next_cursor":null}})
    );

    let customer = create(
        "/customers",
        json!({"name":"A","email":"a@example.invalid",
        "external_customer_id":"a","timezone":"UTC"}),
    );
    assert_eq!(t.get(alias).body["id"], customer["id"]);
    assert_eq!(search(t, json!(["E1"])), original);
    let february = "2026-02-01T00:00:00Z";
    let march = "2026-03-01T00:00:00Z";
    let sub = create(
        "/subscriptions",
        json!({"external_customer_id":"a",
        "plan_id":plan["id"],"start_date":february}),
    );
    assert_eq!(sub["current_billing_period_start_date"], march);
    let id = sub["id"].as_str().unwrap();
    let check_usage = |from: &str, until: &str, units: u32| {
        let rows = data(t.get(&format!(
            "/subscriptions/{id}/usage?timeframe_start={from}&timeframe_end={until}"
        )));
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["billable_metric"]["id"], metric["id"]);
        assert_eq!(
            rows[0]["usage"],
            json!([{"timeframe_start":from,"timeframe_end":until,"quantity":units}])
        );
    };
    let check_periods = || {
        check_usage(february, march, 4);
        check_usage(march, "2026-04-01T00:00:00Z", 0);
        let costs = data(t.get(&format!(
            "/subscriptions/{id}/costs?timeframe_start=2026-02-28T00:00:00Z&timeframe_end=2026-03-02T00:00:00Z"
        )));
        assert_eq!(costs.as_array().unwrap().len(), 2);
        // Default cumulative costs start at the billing boundary, even when
        // the requested range begins on the final day of February.
        for (day, from, until, units, total) in [
            (&costs[0], february, march, 4, "1.00"),
            (&costs[1], march, "2026-03-02T00:00:00Z", 0, "0.00"),
        ] {
            assert_eq!(day["timeframe_start"], from);
            assert_eq!(day["timeframe_end"], until);
            assert_eq!(day["total"], total);
            let lines = day["per_price_costs"].as_array().unwrap();
            assert_eq!(lines.len(), 1);
            assert_eq!(lines[0]["price"]["currency"], "USD");
            assert_eq!(lines[0]["quantity"], units);
        }
        assert_eq!(search(t, json!(["E1"])), original);
    };
    check_periods();
    let mut sibling = calls();
    sibling["idempotency_key"] = json!("sibling");
    let mut invalid = calls();
    invalid["idempotency_key"] = json!("invalid");
    invalid["properties"]["units"] = Value::Null;
    let rejected = ingest(t, json!([sibling, invalid]), "mixed");
    problem(&rejected, 400, "request-validation-errors");
    assert_eq!(search(t, json!(["sibling", "invalid"])), json!([]));
    check_periods();
    accepted(&ingest(t, json!([calls()]), "retry"));
    check_periods();
    let mut changed = calls();
    changed["properties"]["units"] = json!(200);
    problem(
        &ingest(t, json!([changed]), "retry"),
        409,
        "resource-conflict",
    );
    check_periods();
    let replay = ingest(t, json!([calls()]), "retry");
    accepted(&replay);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    check_periods();
    // Twin policy across requests: the first report wins even if only
    // the quantity changes and the HTTP key is new.
    let duplicate = ingest(t, json!([changed]), "fresh");
    accepted(&duplicate);
    assert!(!duplicate.headers.contains_key("idempotent-replayed"));
    check_periods();
}

#[test]
fn separate_reporters_race_retry_and_restart_keep_one_original() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("reports.db");
    let open = || start(Some(&db), "synthetic", "test", json!({}));
    let a = open();
    let b = open();
    let rows = json!([calls(), event("b-only")]);
    let other = json!([event("a-only"), calls()]);
    let barrier = Barrier::new(2);
    let send = |t: &Twin, batch: &Value, key: &str| {
        barrier.wait();
        ingest(t, batch.clone(), key)
    };
    thread::scope(|scope| {
        // Simulate a lost acknowledgment by discarding the second response.
        let lost = scope.spawn(|| drop(send(&b.twin, &rows, "two")));
        accepted(&send(&a.twin, &other, "one"));
        lost.join().unwrap();
    });
    let ids = json!(["E1", "a-only", "b-only"]);
    let before = search(&a.twin, ids.clone());
    assert_eq!(before.as_array().unwrap().len(), 3);
    assert_eq!(before[0]["properties"], calls()["properties"]);
    assert_eq!(before[1]["id"], "a-only");
    assert_eq!(before[2]["id"], "b-only");
    assert_eq!(data(a.twin.get(VOLUME))[0]["count"], 3);
    drop((a, b));
    let c = open();
    let t = &c.twin;
    let retry = ingest(t, rows.clone(), "two");
    accepted(&retry);
    assert_eq!(retry.headers["idempotent-replayed"], "true");
    assert_eq!(search(t, ids.clone()), before);
    accepted(&ingest(t, rows.clone(), "three"));
    assert_eq!(search(t, ids.clone()), before);
    let mut changed = rows.clone();
    changed[0]["properties"]["units"] = json!(200);
    problem(&ingest(t, changed.clone(), "two"), 409, "resource-conflict");
    assert_eq!(search(t, ids.clone()), before);
    changed[0]["external_customer_id"] = json!("Another");
    accepted(&ingest(t, changed.clone(), "four"));
    assert_eq!(search(t, ids.clone()), before);
    drop(c);
    let c = open();
    let t = &c.twin;
    assert_eq!(search(t, ids.clone()), before);
    let original = search(t, json!(["E1", "E1"]));
    assert_eq!(
        original,
        json!([{"id":"E1","customer_id":null,"external_customer_id":"a",
        "event_name":"calls","timestamp":AT,"properties":rows[0]["properties"],"deprecated":false}])
    );
    assert_eq!(
        data(t.get(VOLUME)),
        json!([{"timeframe_start":"2026-02-28T23:00:00Z","timeframe_end":"2026-03-01T00:00:00Z","count":3}])
    );
    c.ok(json!({"op":"advance","to":"2026-03-03T00:00:00Z"}));
    for row in changed.as_array_mut().unwrap() {
        row["timestamp"] = json!("2026-03-02T23:30:00Z");
    }
    let expired = ingest(t, changed, "two");
    accepted(&expired);
    assert!(!expired.headers.contains_key("idempotent-replayed"));
    assert_eq!(search(t, ids), before);
    assert_eq!(
        data(t.get("/events/volume?timeframe_start=2026-03-02T23:00:00Z"))[0]["count"],
        0
    );
}

#[test]
fn conflicts_rollback_and_correction_reuses_event_and_http_keys() {
    let t = Twin::start();
    let a = event("a");
    let b = event("b");
    let mut conflict = a.clone();
    conflict["properties"]["quantity"] = json!(3);
    let bad = ingest(&t, json!([a, b, conflict]), "batch");
    problem(&bad, 400, "request-validation-errors");
    assert_eq!(bad.body["validation_failed"][0]["idempotency_key"], "a");
    assert_eq!(search(&t, json!(["a", "b"])), json!([]));
    assert_eq!(data(t.get(VOLUME))[0]["count"], 0);
    accepted(&ingest(&t, json!([a, b, a]), "batch"));
    assert_eq!(search(&t, json!(["a", "b"])).as_array().unwrap().len(), 2);
    assert_eq!(data(t.get(VOLUME))[0]["count"], 2);
}

fn batch(start: usize, count: usize) -> Value {
    Value::Array(
        (start..start + count)
            .map(|i| event(&i.to_string()))
            .collect(),
    )
}

#[test]
fn quota_counts_rows_across_keys_resets_at_utc_minute_and_respects_batch_cap() {
    let c = start(
        None,
        "synthetic",
        "test",
        json!({"flags":{"throttle":true},"keys":[common::KEY,"twin-other"]}),
    );
    let t = &c.twin;
    // Reject before charging. A full 2,000 rows must still fit this minute.
    problem(
        &ingest(t, batch(2001, 501), "oversize"),
        413,
        "request-too-large",
    );
    assert_eq!(data(t.get(VOLUME))[0]["count"], 0);
    for i in 0..4 {
        accepted(&ingest(t, batch(i * 500, 500), &i.to_string()));
        assert_eq!(data(t.get(VOLUME))[0]["count"], (i + 1) * 500);
    }
    let next = || {
        t.call(
            "/ingest",
            Options {
                method: "POST",
                key: Some("twin-other"),
                body: Some(json!({"events":[event("2000")]})),
                headers: &[("Idempotency-Key", "next")],
            },
        )
    };
    problem(&next(), 429, "too-many-requests");
    problem(
        &ingest(t, batch(2001, 501), "oversize"),
        413,
        "request-too-large",
    );
    assert_eq!(search(t, json!(["2000", "2001"])), json!([]));
    let ids = (0..500).map(|id| id.to_string()).collect::<Vec<_>>();
    assert_eq!(search(t, json!(ids)).as_array().unwrap().len(), 500);
    assert_eq!(data(t.get(VOLUME))[0]["count"], 2000);
    // Exponential virtual backoff, then probe the last instant of the window.
    for seconds in ["04", "12", "28", "59.999999999"] {
        c.ok(json!({"op":"advance","to":format!("2026-03-01T00:00:{seconds}Z")}));
        problem(&next(), 429, "too-many-requests");
        assert_eq!(search(t, json!(["2000", "2001", "2501"])), json!([]));
    }
    c.ok(json!({"op":"advance","to":"2026-03-01T00:01:00Z"}));
    accepted(&next());
    problem(
        &ingest(t, batch(2001, 501), "oversize"),
        413,
        "request-too-large",
    );
    assert_eq!(data(t.get(VOLUME))[1]["count"], 2001);
    let hits = search(t, json!(["2000", "2001", "2501"]));
    assert_eq!(hits.as_array().unwrap().len(), 1);
    assert_eq!(hits[0]["id"], "2000");
}

#[test]
fn simulated_live_quota_charges_attempted_rows_before_deduplication() {
    let c = start(
        None,
        "synthetic",
        "live",
        json!({"flags":{"throttle":true}}),
    );
    let t = &c.twin;
    // Repeated rows keep the snapshot small. Counting duplicate attempts is
    // a twin policy, while the 200,000 default is from the rate limits guide.
    let batch = json!({"events":vec![calls(); 500]});
    for _ in 0..400 {
        accepted(&post(t, "/ingest", batch.clone(), &[]));
    }
    assert_eq!(data(t.get(VOLUME))[0]["count"], 1);
    let next = || ingest(t, json!([event("overflow")]), "retry");
    problem(&next(), 429, "too-many-requests");
    assert_eq!(search(t, json!(["overflow"])), json!([]));
    c.ok(json!({"op":"advance","to":"2026-03-01T00:01:00Z"}));
    accepted(&next());
    assert_eq!(search(t, json!(["overflow"]))[0]["id"], "overflow");
    assert_eq!(data(t.get(VOLUME))[1]["count"], 2);
}

#[test]
fn scalar_boundaries_exact_fractions_and_empty_properties_round_trip() {
    let t = Twin::start();
    let mut edge = event("edge");
    edge["properties"] = serde_json::from_str(
        r#"{"lo":-9223372036854775808,"hi":9223372036854775807,
        "fraction":9223372036854775806.99999999999,"exp":-9.223372036854775808e18,
        "tiny":1.1e-50,"ok":true,"string":"004"}"#,
    )
    .unwrap();
    let mut empty = event("empty");
    empty["properties"] = json!({});
    accepted(&ingest(&t, json!([edge, empty]), "valid"));
    let found = search(&t, json!(["empty", "edge"]));
    assert_eq!(found[0]["properties"], json!({}));
    assert_eq!(found[1]["properties"], edge["properties"]);
    for raw in [
        "-9223372036854775809",
        "9223372036854775808",
        "9.223372036854775808e18",
        "-9223372036854775808.00001",
        "1e25",
        "null",
        "[]",
        "{}",
    ] {
        let mut bad = event("bad");
        bad["properties"]["v"] = serde_json::from_str(raw).unwrap();
        let reply = ingest(&t, json!([bad, event("other")]), "reusable");
        problem(&reply, 400, "request-validation-errors");
        assert_eq!(
            reply.body["validation_failed"][0]["idempotency_key"], "bad",
            "{raw}"
        );
    }
    assert_eq!(search(&t, json!(["bad", "other"])), json!([]));
    assert_eq!(data(t.get(VOLUME))[0]["count"], 2);
}

#[test]
fn nested_number_lookalike_rejects_batch_and_releases_keys_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("nested.db");
    let open = || start(Some(&db), "synthetic", "test", json!({}));
    let c = open();
    let mut batch = json!([event("good"), event("bad")]);
    batch[1]["properties"]["quantity"] = json!({"$serde_json::private::Number":"7"});
    let rejected = ingest(&c.twin, batch.clone(), "batch");
    problem(&rejected, 400, "request-validation-errors");
    assert_eq!(
        rejected.body["validation_failed"][0]["idempotency_key"],
        "bad"
    );
    drop(c);

    let c = open();
    assert_eq!(search(&c.twin, json!(["good", "bad"])), json!([]));
    assert_eq!(data(c.twin.get(VOLUME))[0]["count"], 0);
    let mut corrected = batch.clone();
    corrected[1]["properties"]["quantity"] = json!(7);
    accepted(&ingest(&c.twin, corrected, "batch"));
    // The real number and the nested object must also fingerprint differently.
    problem(&ingest(&c.twin, batch, "batch"), 409, "resource-conflict");
    assert_eq!(data(c.twin.get(VOLUME))[0]["count"], 2);
}

#[test]
fn literal_property_names_and_precise_numbers_survive_search_replay_and_restart() {
    // Decode the wire map independently. A generic Value decoder interprets
    // the first key as an internal arbitrary-precision number marker.
    #[derive(serde::Deserialize)]
    struct Search {
        data: Vec<Hit>,
    }
    #[derive(serde::Deserialize)]
    struct Hit {
        properties: std::collections::BTreeMap<String, Value>,
    }
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("literal.db");
    let open = || start(Some(&db), "synthetic", "test", json!({}));
    let c = open();
    let name = "$serde_json::private::Number";
    let exact: Value = serde_json::from_str("9223372036854775806.99999999999").unwrap();
    let mut row = event("literal");
    row["properties"] =
        json!({(name):"blue","precise":exact,"$serde_json::private::RawValue":true});
    let rows = json!([row]);
    accepted(&ingest(&c.twin, rows.clone(), "write"));
    let lookup = |t: &Twin| {
        let (status, headers, bytes) = common::request_bytes(
            t.startup["baseUrl"].as_str().unwrap(),
            "/events/search",
            Options {
                method: "POST",
                headers: &[("Idempotency-Key", "lookup")],
                body: Some(json!({"event_ids":["literal"]})),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(status, 200);
        let result: Search = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(result.data.len(), 1);
        assert_eq!(json!(result.data[0].properties), row["properties"]);
        (headers, bytes)
    };
    let (_, original) = lookup(&c.twin);
    drop(c);
    let c = open();
    assert_eq!(
        ingest(&c.twin, rows, "write").headers["idempotent-replayed"],
        "true"
    );
    let (headers, replay) = lookup(&c.twin);
    assert_eq!(headers["idempotent-replayed"], "true");
    assert_eq!(original, replay);
    assert_eq!(data(c.twin.get(VOLUME))[0]["count"], 1);
}

#[test]
fn envelope_shape_and_customer_validation_preserve_unresolved_aliases() {
    let t = Twin::start();
    let mut pending = event("pending");
    pending["customer_id"] = Value::Null;
    let r = post(
        &t,
        "/ingest",
        json!({"events":[pending]}),
        &[("Dry-Run", "True")],
    );
    accepted(&r);
    assert!(!r.headers.contains_key("orb-dry-run"));
    let cust = post(
        &t,
        "/customers",
        json!({"name":"A","email":"a@example.invalid","external_customer_id":ALIAS}),
        &[],
    );
    assert_eq!(cust.status, 201);
    let id = &cust.body["id"];
    let mut both = event("both");
    both["customer_id"] = id.clone();
    let mut internal = both.clone();
    internal["idempotency_key"] = json!("internal");
    internal["external_customer_id"] = Value::Null;
    let mut neither = event("neither");
    neither["external_customer_id"] = Value::Null;
    let mut unknown = neither.clone();
    unknown["customer_id"] = json!("unknown");
    unknown["idempotency_key"] = json!("unknown");
    let r = ingest(&t, json!([both, neither, unknown, internal]), "batch");
    problem(&r, 400, "request-validation-errors");
    let failures = ["both", "neither", "unknown"].map(|id| {
        json!({"idempotency_key":id,
            "validation_errors":["Expected one active customer ID or external ID"]})
    });
    assert_eq!(r.body["validation_failed"], json!(failures));
    assert_eq!(
        search(&t, json!(["both", "neither", "unknown", "internal"])),
        json!([])
    );
    for field in ["timestamp", "properties", "event_name", "idempotency_key"] {
        let mut row = event("broken");
        row.as_object_mut().unwrap().remove(field);
        let r = ingest(&t, json!([internal, row]), "batch");
        problem(&r, 400, "request-validation-errors");
        if field != "idempotency_key" {
            assert_eq!(r.body["validation_failed"][0]["idempotency_key"], "broken");
        } else {
            assert_eq!(r.body["validation_failed"], json!([]));
        }
        assert_eq!(search(&t, json!(["broken", "internal"])), json!([]));
    }
    for (field, val) in [
        ("extra", json!(true)),
        ("event_name", json!("")),
        ("idempotency_key", json!("")),
        ("external_customer_id", json!("")),
        ("properties", json!([])),
        ("timestamp", json!("bad")),
    ] {
        let mut row = event("broken");
        row[field] = val;
        problem(
            &ingest(&t, json!([internal, row]), "batch"),
            400,
            "request-validation-errors",
        );
        assert_eq!(search(&t, json!(["broken", "internal"])), json!([]));
    }
    for body in [
        json!({"events":[]}),
        json!({}),
        json!({"events":[internal],"extra":true}),
    ] {
        problem(
            &post(&t, "/ingest", body, &[]),
            400,
            "request-validation-errors",
        );
        assert_eq!(search(&t, json!(["internal"])), json!([]));
    }
    problem(
        &post(
            &t,
            "/ingest?backfill_id=missing",
            json!({"events":[internal]}),
            &[],
        ),
        404,
        "resource-not-found",
    );
    assert_eq!(data(t.get(VOLUME))[0]["count"], 1);
    accepted(&ingest(&t, json!([pending, internal]), "batch"));
    let found = search(&t, json!(["pending", "internal"]));
    assert_eq!(found[0]["external_customer_id"], ALIAS);
    assert_eq!(found[1]["customer_id"], *id);
    assert!(found[1]["external_customer_id"].is_null());
    assert_eq!(data(t.get(VOLUME))[0]["count"], 2);
    assert_eq!(
        t.call(
            &format!("/customers/{}", id.as_str().unwrap()),
            Options {
                method: "DELETE",
                ..Default::default()
            }
        )
        .status,
        204
    );
    internal["idempotency_key"] = json!("deleted");
    problem(
        &ingest(&t, json!([internal]), "deleted"),
        400,
        "request-validation-errors",
    );
}

fn at(key: &str, timestamp: &str) -> Value {
    let mut row = event(key);
    row["timestamp"] = json!(timestamp);
    row
}

#[test]
fn utc_grace_boundaries_and_search_half_open_ranges() {
    let c = start(None, "synthetic", "test", json!({}));
    let t = &c.twin;
    let begin = "2026-02-28T12:00:00+00:00";
    let end = "2026-03-01T00:05:00Z";
    let range = |start: &str, stop: &str| {
        post(
            t,
            "/events/search",
            json!({"event_ids":["lo","hi"],"timeframe_start":start,"timeframe_end":stop}),
            &[],
        )
    };
    for time in [
        "2026-02-28T11:59:59Z",
        "2026-03-01T00:05:01Z",
        "2026-03-01T00:05:00.000000001Z",
        "2026-03-01T00:05:00.0000000001Z",
        "2026-03-01T01:00:00+01:00",
        "2026-03-01T00:00:00-00:00",
    ] {
        let reply = ingest(t, json!([at("lo", time)]), "time");
        problem(&reply, 400, "request-validation-errors");
        assert_eq!(reply.body["validation_failed"][0]["idempotency_key"], "lo");
        // Default search ends at now and would miss a persisted future row.
        assert_eq!(
            data(range("2026-02-28T11:00:00Z", "2026-03-01T01:00:00Z")),
            json!([])
        );
    }
    accepted(&ingest(t, json!([at("lo", begin), at("hi", end)]), "time"));
    let found = data(range(begin, end));
    assert_eq!(found.as_array().unwrap().len(), 1);
    assert_eq!(found[0]["id"], "lo");
    assert_eq!(search(t, json!(["lo", "hi"])), found);
    assert_eq!(
        data(range(end, "2026-03-01T00:05:00.000000001Z"))[0]["id"],
        "hi"
    );
    assert_eq!(data(range(begin, begin)), json!([]));
    problem(&range(end, begin), 400, "request-validation-errors");
    for ids in [json!([]), json!(vec!["lo"; 501]), json!([123])] {
        problem(
            &post(t, "/events/search", json!({"event_ids":ids}), &[]),
            400,
            "request-validation-errors",
        );
    }
    assert_eq!(search(t, json!(vec!["lo"; 500])), found);
    c.ok(json!({"op":"advance","to":"2026-03-07T12:00:00Z"}));
    assert_eq!(search(t, json!(["lo"])), found);
    c.ok(json!({"op":"advance","to":"2026-03-07T12:00:00.000000001Z"}));
    assert_eq!(search(t, json!(["lo"])), json!([]));
    assert_eq!(data(range(begin, end)), found);
    let short = start(
        None,
        "synthetic",
        "test",
        json!({"grace_seconds":{"reports":1800}}),
    );
    accepted(&ingest(&short.twin, json!([event("exact")]), "short"));
    problem(
        &ingest(
            &short.twin,
            json!([at("older", "2026-02-28T23:29:59Z")]),
            "older",
        ),
        400,
        "request-validation-errors",
    );
}

#[test]
fn whole_utc_hours_include_partial_edges_empty_hours_and_bound_cursors() {
    let t = Twin::start();
    accepted(&ingest(
        &t,
        json!([event("a"), at("b", "2026-02-28T21:15:00Z")]),
        "hours",
    ));
    let path = "/events/volume?timeframe_start=2026-02-28T22:45:00%2B01:00&timeframe_end=2026-03-01T00:10:00%2B01:00";
    let page = t.get(&format!("{path}&limit=2"));
    assert_eq!(page.status, 200);
    assert_eq!(
        page.body["data"],
        json!([
            {"timeframe_start":"2026-02-28T23:00:00Z","timeframe_end":"2026-03-01T00:00:00Z","count":1},
            {"timeframe_start":"2026-02-28T22:00:00Z","timeframe_end":"2026-02-28T23:00:00Z","count":0}
        ])
    );
    assert_eq!(page.body["pagination_metadata"]["has_more"], true);
    let cursor = page.body["pagination_metadata"]["next_cursor"]
        .as_str()
        .unwrap();
    let last = t.get(&format!("{path}&cursor={cursor}"));
    assert_eq!(
        last.body,
        json!({"data":[{"timeframe_start":"2026-02-28T21:00:00Z","timeframe_end":"2026-02-28T22:00:00Z","count":1}],
        "pagination_metadata":{"has_more":false,"next_cursor":null}})
    );
    for path in [
        "/events/volume".into(),
        format!("{VOLUME}&cursor={cursor}"),
        format!("{path}&limit=101"),
        format!("{path}&cursor=invalid"),
        format!("{VOLUME}&timeframe_end=2026-02-28T22:00:00Z"),
    ] {
        problem(&t.get(&path), 400, "request-validation-errors");
    }
    assert_eq!(
        data(t.get("/events/volume?timeframe_start=0001-01-01T00:00:00Z"))
            .as_array()
            .unwrap()
            .len(),
        20
    );
}

#[test]
fn rounded_volume_boundaries_must_fit_four_digit_utc_years() {
    let t = Twin::start();
    let volume = |start, end| {
        t.get(&format!(
            "/events/volume?timeframe_start={start}&timeframe_end={end}&limit=1"
        ))
    };
    for (start, end) in [
        ("9999-12-31T23:00:00Z", "9999-12-31T23:00:00.000000001Z"),
        ("9999-12-31T22:00:00Z", "9999-12-31T22:30:00-01:00"),
        ("9999-12-31T22:00:00Z", "9999-12-31T23:00:00-01:00"),
        ("0000-01-01T00:30:00%2B01:00", "0000-01-01T04:00:00Z"),
    ] {
        problem(&volume(start, end), 400, "request-validation-errors");
    }
    let last = data(volume("9999-12-31T22:15:00Z", "9999-12-31T23:00:00Z"));
    assert_eq!(last[0]["timeframe_end"], "9999-12-31T23:00:00Z");
    let first = data(volume(
        "0000-01-01T01:00:00%2B01:00",
        "0000-01-01T00:30:00Z",
    ));
    assert_eq!(first[0]["timeframe_start"], "0000-01-01T00:00:00Z");
    assert_eq!(
        data(volume("9999-12-31T23:30:00Z", "9999-12-31T23:30:00Z")),
        json!([])
    );
}

#[test]
fn isolation_read_only_search_and_trial_quota() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("scopes.db");
    let open = |account, mode| {
        start(
            Some(&db),
            account,
            mode,
            json!({"keys":[common::KEY,"twin-reader"],
        "permissions":{"twin-reader":{"resources":{"events":"read"}}},"flags":{"throttle":true,"trial":true}}),
        )
    };
    for (account, mode) in [("a", "test"), ("a", "live"), ("b", "test")] {
        let c = open(account, mode);
        let t = &c.twin;
        assert_eq!(search(t, json!(["0"])), json!([]));
        accepted(&ingest(t, batch(0, 100), "same"));
        problem(
            &ingest(t, batch(100, 1), "overflow"),
            429,
            "too-many-requests",
        );
        assert_eq!(search(t, json!(["100"])), json!([]));
        let read = |path, body| {
            t.call(
                path,
                Options {
                    method: "POST",
                    key: Some("twin-reader"),
                    body: Some(body),
                    ..Default::default()
                },
            )
        };
        assert_eq!(read("/ingest", json!({"events":[event("0")]})).status, 403);
        assert_eq!(
            data(read("/events/search", json!({"event_ids":["0"]})))[0]["id"],
            "0"
        );
        assert_eq!(data(t.get(VOLUME))[0]["count"], 100);
    }
}

#[test]
fn assigning_an_alias_later_resolves_one_unchanged_report_and_restores_with_checkpoint() {
    use orb_twin::{events, runtime::State};
    use rusqlite::{Connection, OpenFlags};

    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("attribution.db");
    let c = start(Some(&db), "synthetic", "test", json!({}));
    let t = &c.twin;
    // Inspect the downstream domain projection without adding a test HTTP route.
    // This disposable file contains only one scope and its named checkpoints.
    let reader = Connection::open_with_flags(db, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    let attribution = || {
        let bytes: Vec<u8> = reader
            .query_row("SELECT state FROM twin_v1 WHERE label=''", [], |r| r.get(0))
            .unwrap();
        let state: State = serde_json::from_slice(&bytes).unwrap();
        let mut originals = events::originals(&state);
        let report = originals.next().unwrap();
        assert!(originals.next().is_none());
        assert_eq!(report["sequence"], 1);
        assert_eq!(report["received_at"], "2026-03-01T00:00:00Z");
        assert_eq!(report["body"], event("pending"));
        events::customer(&state, &report["body"])
    };
    accepted(&ingest(t, json!([event("pending")]), "early"));
    assert!(attribution().is_none());
    c.ok(json!({"op":"checkpoint","label":"unmapped"}));
    let created = post(
        t,
        "/customers",
        json!({"name":"A","email":"a@example.invalid"}),
        &[],
    );
    assert_eq!(created.status, 201);
    assert!(attribution().is_none());
    let edit = t.call(
        &format!("/customers/{}", created.body["id"].as_str().unwrap()),
        Options {
            method: "PUT",
            body: Some(json!({"external_customer_id":ALIAS})),
            ..Default::default()
        },
    );
    assert_eq!(edit.status, 200);
    accepted(&ingest(t, json!([event("pending")]), "later"));
    assert_eq!(attribution().unwrap()["id"], created.body["id"]);
    c.ok(json!({"op":"restore","label":"unmapped"}));
    assert!(attribution().is_none());
    assert_eq!(data(t.get(VOLUME))[0]["count"], 1);
}
