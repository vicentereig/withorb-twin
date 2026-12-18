//! One synthetic account, through the executable on the host or in the OCI image.
//! The private phases run beside the service. Only public phases cross the bridge.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "packaging/storage.rs"]
mod storage;
#[path = "packaging/transport.rs"]
mod transport;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::path::Path;
use transport::Endpoint;

const RUN: &str = "113d24fdfb7578812a3185fad325636675ce2ca67ea1998a18d947a8dc1fc1e1";
const START: &str = "2026-03-01T00:00:00Z";
const END: &str = "2026-04-01T00:00:00Z";
const EVENT: &str = "synthetic-usage";

struct Private<'a>(&'a Path);
impl Private<'_> {
    fn command(&self, command: Value) -> Value {
        let reply = control::exchange(
            self.0,
            json!({
                "scope":{"run":"packaging","account":"synthetic","mode":"test"}, "command":command
            }),
        );
        assert!(reply.get("error").is_none(), "{reply}");
        reply
    }

    fn initialize(&self) -> Value {
        let settings: Value =
            serde_json::from_str(include_str!("../packaging/settings.json")).unwrap();
        let reply =
            self.command(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
        assert_eq!(reply["fingerprint"], RUN);
        assert_eq!(reply["fixture"]["clock"], "2026-03-01T00:00:00.000Z");
        assert_eq!(reply["fixture"]["idSeed"], "orb-twin-1");
        assert_eq!(reply["fixture"]["tzdata"], "2026c");
        assert_eq!(reply["fixture"]["timezone"], "UTC");
        reply
    }

    fn advance(&self, to: &str) {
        self.command(json!({"op":"advance","to":to}));
    }

    fn branch(&self, source: &str) {
        let ready = self.initialize();
        let api = Endpoint::api(ready["baseUrl"].as_str().unwrap());
        if source == "http" {
            self.command(json!({"op":"checkpoint","label":"subscribed"}));
            let body = json!({"events":[event()]});
            api.lose_ingest_response(&body);
            let search = api.call(
                "/events/search",
                json!({"event_ids":[EVENT],"timeframe_start":START,"timeframe_end":END}),
                200,
            );
            assert_eq!(only(&search["data"])["id"], EVENT);
            let r = api.call("/ingest", body, 200);
            assert_eq!(r["validation_failed"], json!([]));
        } else {
            self.command(json!({"op":"restore","label":"subscribed"}));
            storage::deliver(self, &ready["s3"], source, &api);
        }
        self.advance("2026-04-01T12:00:01Z");
        self.command(json!({"op":"drain","limit":100}));
    }
}

fn event() -> Value {
    json!({"idempotency_key":EVENT,"event_name":"calls","timestamp":START,
        "external_customer_id":"a","properties":{"units":13,"label":"003"}})
}

fn setup(api: &Endpoint) {
    api.ping();
    api.call(
        "/customers",
        json!({"name":"Synthetic","email":"a@example.invalid",
            "currency":"USD","external_customer_id":"a"}),
        201,
    );
    let item = api.call("/items", json!({"name":"API"}), 201);
    let metric = api.call(
        "/metrics",
        json!({"name":"Calls","item_id":item["id"],"description":null,
        "sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
        201,
    );
    let plan = api.call(
        "/plans",
        json!({"name":"Usage","currency":"USD","prices":[{"price":{
        "name":"Calls","item_id":item["id"],"billable_metric_id":metric["id"],"cadence":"monthly",
        "model_type":"unit","unit_config":{"unit_amount":"0.25"}}}],"adjustments":[]}),
        201,
    );
    api.call(
        "/subscriptions",
        json!({"external_customer_id":"a","plan_id":plan["id"]}),
        201,
    );
}

fn only(rows: &Value) -> &Value {
    assert_eq!(rows.as_array().unwrap().len(), 1);
    &rows[0]
}

fn verify(api: &Endpoint) -> Value {
    let events = api.call(
        "/events/search",
        json!({"event_ids":[EVENT,"invalid"],"timeframe_start":START,"timeframe_end":END}),
        200,
    );
    let hit = only(&events["data"]);
    assert_eq!(hit["id"], EVENT);
    assert_eq!(hit["event_name"], "calls");
    assert_eq!(hit["properties"], event()["properties"]);
    let volume = api.get(&format!(
        "/events/volume?timeframe_start={START}&timeframe_end=2026-03-01T01:00:00Z"
    ));
    assert_eq!(only(&volume["data"])["count"], 1);
    let subs = api.get("/subscriptions");
    let subscription = only(&subs["data"]);
    let id = subscription["id"].as_str().unwrap();
    let interval = only(&subscription["price_intervals"]);
    let window = format!("timeframe_start={START}&timeframe_end={END}");
    let usage = api.get(&format!("/subscriptions/{id}/usage?{window}"));
    let costs = api.get(&format!("/subscriptions/{id}/costs?{window}"));
    assert_eq!(only(&only(&usage["data"])["usage"])["quantity"], 13);
    assert_eq!(
        costs["data"].as_array().unwrap().last().unwrap()["total"],
        "3.25"
    );
    let docs = api.get("/invoices");
    let invoice = only(&docs["data"]);
    assert_eq!(invoice["status"], "issued");
    assert_eq!(invoice["subscription"]["id"], id);
    assert_eq!(invoice["currency"], "USD");
    assert_eq!(invoice["total"], "3.25");
    assert_eq!(invoice["amount_due"], "3.25");
    let lines = &invoice["line_items"];
    let line = only(lines);
    assert_eq!(line["start_date"], START);
    assert_eq!(line["end_date"], END);
    assert_eq!(line["price"]["unit_config"]["unit_amount"], "0.25");
    assert_eq!(line["amount"], "3.25");
    assert_eq!(line["quantity"], 13);
    assert_eq!(line["price"], interval["price"]);
    // S3 objects and SQS receipts consume IDs before the invoice is allocated.
    // Validate the reference, then retain the entire stable line suffix.
    let prefix = format!("{}_", invoice["id"].as_str().unwrap());
    let suffix = line["id"].as_str().unwrap().strip_prefix(&prefix).unwrap();
    assert!(!suffix.is_empty());
    assert_eq!(
        suffix, interval["id"],
        "issued line references another interval"
    );
    let mut lines = lines.clone();
    lines[0]["id"] = json!(suffix);
    // Keep the synthetic wire fields available for diagnosing future pin drift.
    println!("normalized issued lines {lines}");
    let trace = json!({"usage":usage,"costs":costs,"lines":lines});
    // Synthetic baseline shared by native, published-port and DNS clients.
    for (field, expected) in [
        (
            "usage",
            "a1bb3df9c38682e63e18d30dae5d9237a6d79464a12192879f0b264e574d4a8f",
        ),
        (
            "costs",
            "ed9fed4e733b289173cd1c56cf98c4c6f37217062822b8de70d7ad2157ec4a44",
        ),
        (
            "lines",
            "2ecfce58004125bd89314944f9951e076b1e8f83a7033c5410d6bfd3d44e53a9",
        ),
    ] {
        let digest = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&trace[field]).unwrap())
        );
        assert_eq!(digest, expected, "{field} at 2026-04-01T12:00:01Z");
        println!("{field} {digest}");
    }
    trace
}

#[test]
fn offline_packaging() {
    let c = control::Client::launch(
        None,
        json!({"run":"packaging","account":"synthetic","mode":"test"}),
    );
    let private = Private(&c.socket);
    let ready = private.initialize();
    let api = Endpoint::api(ready["baseUrl"].as_str().unwrap());
    setup(&api);
    let mut previous = None;
    for source in ["http", "jsonl", "csv"] {
        println!("Checking {source}");
        private.branch(source);
        let trace = verify(&api);
        if let Some(first) = &previous {
            assert!(first == &trace, "divergent {source} trace");
        }
        previous = Some(trace);
    }
}

#[test]
fn wrong_snapshot_fails_before_readiness() {
    common::rejected(
        &mut common::Workspace::clean().command(&["--snapshot", "wrong"]),
        "Snapshot digest mismatch",
    );
}

#[test]
#[should_panic(expected = "only literal loopback allowed")]
fn reject_external_origin_before_dns() {
    Endpoint::api("http://api.withorb.com/v1");
}

#[test]
#[ignore = "packaging/check.sh supplies the isolated job context"]
fn image_phase() {
    let private = Private(Path::new("/tmp/private/control.sock"));
    let public = || Endpoint::api(&std::env::var("TWIN_URL").unwrap());
    match std::env::var("PHASE").unwrap().as_str() {
        "initialize" => {
            private.initialize();
        }
        "setup" => setup(&public()),
        source @ ("http" | "csv" | "jsonl") => private.branch(source),
        "verify" => {
            verify(&public());
        }
        _ => panic!("invalid packaging phase"),
    }
}
