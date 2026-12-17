//! Exercise the private S3 and SQS fixture over loopback alongside the public
//! API. The packaging jobs separately exercise published ports and service DNS.
use super::*;
use std::path::Path;
#[path = "storage/wire.rs"]
mod wire;

const ARN: &str = "arn:aws:sqs:eu-west-1:000000000000:events";
const EVENT: &str = "synthetic-usage";
const END: &str = "2026-04-01T00:00:00Z";
const READY: &str = "2026-04-01T12:00:01Z";
const RETRY: &str = "2026-03-01T00:00:05Z";
const NOTIFY: &str = "S3 ObjectCreated via SQS";
const REDELIVER: &str = "S3 dead-letter bucket and redelivery";
const PARITY: &str = "S3 local/GHA equivalence";

#[track_caller]
fn only(rows: &Value) -> &Value {
    assert_eq!(rows.as_array().unwrap().len(), 1);
    &rows[0]
}

fn event(key: &str) -> Value {
    json!({"idempotency_key":key,"event_name":"calls","timestamp":START,
        "external_customer_id":"a","properties":{"units":13,"label":"003"}})
}

fn row(key: &str) -> Value {
    json!({"id":key,"action":"calls","timestamp":START,
        "external_customer_id":"a","units":13,"label":"003"})
}

struct Run<'a> {
    client: control::Client,
    store: wire::Store,
    db: &'a Path,
    trace: Vec<Value>,
    at: &'static str,
}

fn repeat(name: &'static str, filtered: bool, scenario: impl Fn(&mut Run, &str)) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("storage.db");
    let client = control::Client::launch(
        Some(&db),
        json!({"run":name,"account":"synthetic","mode":"test"}),
    );
    let mut settings = json!({"flags":{"throttle":true,"trial":filtered},
    "providers":{"invoices":{"buffer_seconds":0},"s3":{
        "bucket":"source-bucket","dead_letter_bucket":"failure-bucket",
        "region":"eu-west-1","queue_arn":ARN,
        "source_access":["s3:ListBucket","s3:GetObject","s3:GetObjectAcl"],
        "dead_letter_access":["s3:ListBucket","s3:GetObject","s3:GetObjectAcl","s3:PutObject","s3:PutObjectAcl"],
        "mapping":{"id":"idempotency_key","action":"event_name"},"csv_types":{"units":"number"}
    }}});
    if filtered {
        settings["providers"]["s3"]["prefix"] = json!("events/");
    }
    let ready = client.ok(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
    let mut fixture = client.twin.startup["fixture"].clone();
    fixture["settings"] = json!([{}, settings["flags"], settings["providers"]]);
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&fixture).unwrap())
    );
    assert_eq!(ready["fingerprint"], fingerprint);
    if !filtered {
        // Match the independently launched packaging fixture, including its ID seed.
        assert_eq!(
            fingerprint,
            "113d24fdfb7578812a3185fad325636675ce2ca67ea1998a18d947a8dc1fc1e1"
        );
    }
    let store = wire::Store::new(&ready["s3"]);
    client.ok(json!({"op":"checkpoint","label":"clean"}));
    let mut run = Run {
        client,
        store,
        db: &db,
        at: START,
        trace: vec![],
    };
    let mut execute = |label: &str| {
        run.restore("clean");
        run.record("fixture", &ready["fingerprint"], None);
        assert_eq!(run.get("/ping"), json!({"response":"pong"}));
        run.record("routing", &run.store.routing(filtered), None);
        scenario(&mut run, label);
        std::mem::take(&mut run.trace)
    };
    let first = execute("subscribed");
    audit::compare(name, &first, &execute("repeated")).unwrap();
    audit::finish(name, &first).unwrap();
}

impl Run<'_> {
    fn record(&mut self, operation: &str, data: &Value, claim: Option<&str>) {
        self.trace
            .push(super::step(operation, self.at, data, claim));
    }

    fn call(&mut self, path: &str, body: Value, status: u16) -> Value {
        let method = if body.is_null() { "GET" } else { "POST" };
        let target = path.split('?').next().unwrap();
        let route = match target.split('/').collect::<Vec<_>>().as_slice() {
            ["", "subscriptions", id, "usage"] if !id.is_empty() => {
                "/subscriptions/{subscription_id}/usage"
            }
            ["", "subscriptions", id, "costs"] if !id.is_empty() => {
                "/subscriptions/{subscription_id}/costs"
            }
            _ => target,
        };
        let op = API["paths"][route][method.to_ascii_lowercase()]["operationId"]
            .as_str()
            .expect("pinned operation");
        let reply = self.client.twin.call(
            path,
            common::Options {
                method,
                body: (!body.is_null()).then(|| body.clone()),
                ..Default::default()
            },
        );
        assert_eq!(reply.status, status, "{op} at {}", self.at);
        let claim = (200..300).contains(&reply.status).then_some("HTTP");
        self.record(
            op,
            &json!([method, path, body, reply.status, reply.body]),
            claim,
        );
        reply.body
    }

    fn get(&mut self, path: &str) -> Value {
        self.call(path, Value::Null, 200)
    }

    fn search(&mut self, ids: Value) -> Value {
        self.call(
            "/events/search",
            json!({"event_ids":ids,"timeframe_start":START,"timeframe_end":END}),
            200,
        )
    }

    fn volume(&mut self, count: u64) {
        let result = self.get(&format!(
            "/events/volume?timeframe_start={START}&timeframe_end=2026-03-01T01:00:00Z"
        ));
        assert_eq!(only(&result["data"])["count"], count);
    }

    fn restore(&mut self, label: &str) {
        self.client.ok(json!({"op":"restore","label":label}));
        self.at = START;
    }

    fn advance(&mut self, to: &'static str) -> Value {
        let result = self.client.ok(json!({"op":"advance","to":to}));
        self.at = to;
        self.record("advance", &result, None);
        result
    }

    fn drain(&mut self) {
        let result = self.client.ok(json!({"op":"drain","limit":100}));
        self.record("drain", &result, None);
    }

    fn snapshot(&self) -> orb_twin::runtime::State {
        let sql = rusqlite::Connection::open_with_flags(
            self.db,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )
        .unwrap();
        let bytes: Vec<u8> = sql
            .query_row("SELECT state FROM twin_v1 WHERE label=''", [], |r| r.get(0))
            .unwrap();
        serde_json::from_slice(&bytes).unwrap()
    }

    fn effective(&self) -> Value {
        json!(orb_twin::events::effective(&self.snapshot()).unwrap())
    }

    fn setup(&mut self) -> Value {
        let customer = self.call(
            "/customers",
            json!({"name":"Synthetic","email":"a@example.invalid",
            "currency":"USD","external_customer_id":"a"}),
            201,
        );
        assert_eq!(customer["external_customer_id"], "a");
        let item = self.call("/items", json!({"name":"API"}), 201);
        assert_eq!(item["name"], "API");
        let metric = self.call(
            "/metrics",
            json!({"name":"Calls","item_id":item["id"],"description":null,
            "sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
            201,
        );
        assert_eq!(metric["status"], "active");
        let price = json!({
            "name":"Calls","item_id":item["id"],"billable_metric_id":metric["id"],
            "cadence":"monthly","model_type":"unit","unit_config":{"unit_amount":"0.25"}
        });
        let plan = self.call(
            "/plans",
            json!({"name":"Usage","currency":"USD","prices":[{"price":price}],"adjustments":[]}),
            201,
        );
        assert_eq!(plan["currency"], "USD");
        let sub = self.call(
            "/subscriptions",
            json!({"external_customer_id":"a","plan_id":plan["id"]}),
            201,
        );
        assert_eq!(sub["customer"]["id"], customer["id"]);
        assert_eq!(sub["plan"]["id"], plan["id"]);
        sub
    }

    fn letters(&self, bad: &str, invalid: &str) -> Value {
        // The wire fixture has no ListObjects. Count keys and versions in the
        // live snapshot and fetch each actual letter from the separate bucket.
        let state = serde_json::to_value(self.snapshot()).unwrap();
        let current = state["storage"]["current"].as_object().unwrap();
        assert_eq!(
            current
                .keys()
                .filter(|k| k.starts_with("failure-bucket/"))
                .count(),
            2
        );
        let mut letters = Vec::new();
        for (id, key, reason, row) in [
            (bad, "broken.jsonl", "parse", Value::Null),
            (invalid, "rejected.jsonl", "validation", json!(1)),
        ] {
            let path = format!("failure-bucket/{id}.json");
            let body = self.store.get(&format!("/{path}"), 200);
            let record: Value = serde_json::from_str(&body).unwrap();
            assert_eq!(
                record,
                json!({"message_id":id,"bucket":"source-bucket","key":key,"offset":0,"row":row,"reason":reason})
            );
            letters.push(json!([current[&path], record]));
        }
        json!(letters)
    }

    fn deliver(&mut self, format: &str) {
        self.client.ok(
            json!({"op":"arrange","operation":"s3_ack","outcomes":["success","success","timeout"]}),
        );
        let broken = format!("{}\n{{", row("partial"));
        let mut rejected = row("invalid");
        rejected["units"] = json!({"nested":true});
        let rejected = rejected.to_string();
        let (key, encoded, body) = match format {
            "jsonl" => (
                "incoming/march/usage.jsonl",
                "incoming%2Fmarch%2Fusage%2Ejsonl",
                format!("{}\n", row(EVENT)),
            ),
            "csv" => (
                "archive/usage.csv",
                "archive%2Fusage%2Ecsv",
                format!(
                    "id,action,external_customer_id,timestamp,units,label\r\n{EVENT},calls,a,{START},13,003\r\n"
                ),
            ),
            _ => unreachable!(),
        };
        let bad = self.store.upload("broken.jsonl", &broken);
        let invalid = self.store.upload("rejected.jsonl", &rejected);
        let valid = self.store.upload(key, &body);
        let notices = self.store.notifications(&[
            (&bad, "broken%2Ejsonl", broken.len()),
            (&invalid, "rejected%2Ejsonl", rejected.len()),
            (&valid, encoded, body.len()),
        ]);
        assert_eq!(
            self.search(json!([EVENT, "partial", "invalid"]))["data"],
            json!([])
        );
        self.drain();
        let waiting = self.store.pending(0, 1);
        let letters = self.letters(&bad, &invalid);
        self.volume(1);
        let committed = self.effective();
        assert_eq!(committed, json!([event(EVENT)]));
        self.record(NOTIFY, &json!([notices, waiting, committed]), Some("S3"));

        self.store.delete(key);
        let before = self.advance("2026-03-01T00:00:04Z");
        assert_eq!(before["next_due"], RETRY);
        self.store.pending(0, 1);
        assert_eq!(self.advance(RETRY)["count"], 1);
        let empty = self.store.pending(0, 0);
        let history = self
            .client
            .ok(json!({"op":"inspect","query":{"correlation":valid}}));
        let jobs = history["executed"].as_array().unwrap();
        assert_eq!(jobs.len(), 2);
        for job in jobs {
            assert_eq!(job["kind"], "s3");
            assert_eq!(job["correlation"], valid);
        }
        assert_eq!(jobs[1]["parent"], jobs[0]["id"]);
        assert_eq!(jobs[1]["due"], RETRY);
        assert_eq!(self.letters(&bad, &invalid), letters);
        assert_eq!(self.effective(), committed);
        self.volume(1);
        self.record(
            REDELIVER,
            &json!([letters, jobs, empty, committed]),
            Some("S3"),
        );
    }

    fn issued(&mut self, sub: &Value) -> Value {
        self.advance(READY);
        self.drain();
        let hits = self.search(json!([EVENT, "partial", "invalid"]));
        let hit = only(&hits["data"]);
        assert_eq!(hit["id"], EVENT);
        assert_eq!(hit["event_name"], "calls");
        assert_eq!(hit["properties"], event(EVENT)["properties"]);
        assert_eq!(hit["deprecated"], false);
        self.volume(1);
        let effective = self.effective();
        assert_eq!(effective, json!([event(EVENT)]));
        let id = sub["id"].as_str().unwrap();
        let interval = only(&sub["price_intervals"]);
        let window = format!("timeframe_start={START}&timeframe_end={END}");
        let usage = self.get(&format!("/subscriptions/{id}/usage?{window}"));
        let costs = self.get(&format!("/subscriptions/{id}/costs?{window}"));
        assert_eq!(only(&only(&usage["data"])["usage"])["quantity"], 13);
        assert_eq!(
            costs["data"].as_array().unwrap().last().unwrap()["total"],
            "3.25"
        );
        let invoices = self.get("/invoices");
        let invoice = only(&invoices["data"]);
        assert_eq!(invoice["subscription"]["id"], id);
        assert_eq!(invoice["status"], "issued");
        assert_eq!(invoice["currency"], "USD");
        assert_eq!(invoice["amount_due"], "3.25");
        assert_eq!(invoice["total"], "3.25");
        let mut lines = invoice["line_items"].clone();
        let line = only(&lines);
        assert_eq!(line["amount"], "3.25");
        assert_eq!(line["quantity"], 13);
        assert_eq!(line["price"], interval["price"]);
        // Notification IDs advance the allocator. Check the full reference
        // before removing the invoice-specific prefix for branch comparison.
        let prefix = format!("{}_", invoice["id"].as_str().unwrap());
        let suffix = line["id"].as_str().unwrap().strip_prefix(&prefix).unwrap();
        assert!(!suffix.is_empty());
        assert_eq!(suffix, interval["id"]);
        lines[0]["id"] = json!(suffix);
        json!({"search":hits,"effective":effective,"usage":usage,"costs":costs,"lines":lines})
    }
}

#[test]
fn storage_parity() {
    repeat("storage_parity", false, |run, label| {
        let sub = run.setup();
        run.client.ok(json!({"op":"checkpoint","label":label}));
        let mut results = Vec::new();
        for source in ["http", "jsonl", "csv"] {
            run.restore(label);
            assert_eq!(run.effective(), json!([]));
            run.store.pending(0, 0);
            if source == "http" {
                for _ in 0..2 {
                    let reply = run.call("/ingest", json!({"events":[event(EVENT)]}), 200);
                    assert_eq!(reply, json!({"validation_failed":[]}));
                }
            } else {
                run.deliver(source);
            }
            let actual = run.issued(&sub);
            if let Some(http) = results.first() {
                assert_eq!(&actual, http, "{source} differs from HTTP");
            }
            results.push(actual);
        }
        // Same synthetic wire pins as tests/packaging.rs on both runner layouts.
        // Each OS contributes its own observation. Cross-platform verification
        // still requires independent manifests and the packaging jobs.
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
            let hash = Sha256::digest(serde_json::to_vec(&results[0][field]).unwrap());
            assert_eq!(format!("{hash:x}"), expected, "{field} at {READY}");
        }
        run.record(PARITY, &json!(results), Some("S3"));
    });
}

#[test]
fn storage_quota() {
    repeat("storage_quota", true, |run, _| {
        run.store
            .upload("events-other/ignored.jsonl", &row("ignored").to_string());
        run.store.pending(0, 0);
        let rows = (0..99)
            .map(|i| row(&format!("file{i}")).to_string())
            .collect::<Vec<_>>()
            .join("\n");
        let version = run.store.upload("events/window.jsonl", &rows);
        let messages =
            run.store
                .notifications(&[(&version, "events%2Fwindow%2Ejsonl", rows.len())]);
        run.drain();
        let empty = run.store.pending(0, 0);
        run.volume(99);
        let effective = run.effective();
        assert_eq!(
            effective,
            json!(
                (0..99)
                    .map(|i| event(&format!("file{i}")))
                    .collect::<Vec<_>>()
            )
        );
        run.record(NOTIFY, &json!([messages, empty, effective]), Some("S3"));
        let accepted = run.call("/ingest", json!({"events":[event("hundred")]}), 200);
        assert_eq!(accepted, json!({"validation_failed":[]}));
        let denied = run.call("/ingest", json!({"events":[event("blocked")]}), 429);
        assert_eq!(denied["status"], 429);
        assert_eq!(
            denied["type"],
            "https://docs.withorb.com/reference/error-responses#429-too-many-requests"
        );
        run.volume(100);
        let hits = run.search(json!(["ignored", "hundred", "blocked"]));
        assert_eq!(only(&hits["data"])["id"], "hundred");

        // The HTTP event also exhausted the file worker's quota. The mixed
        // object must resume at the next minute and isolate the invalid row.
        let mut invalid = row("bad");
        invalid["action"] = json!("");
        let mixed = format!("{invalid}\n{}", row("sibling"));
        let version = run.store.upload("events/mixed.jsonl", &mixed);
        let notices = run
            .store
            .notifications(&[(&version, "events%2Fmixed%2Ejsonl", mixed.len())]);
        run.drain();
        let waiting = run.store.pending(0, 1);
        let path = format!("/failure-bucket/{version}.json");
        run.store.get(&path, 404);
        run.volume(100);
        run.advance("2026-03-01T00:01:00Z");
        let empty = run.store.pending(0, 0);
        let letter: Value = serde_json::from_str(&run.store.get(&path, 200)).unwrap();
        assert_eq!(
            letter,
            json!({"message_id":version,"bucket":"source-bucket",
            "key":"events/mixed.jsonl","offset":0,"row":1,"reason":"validation"})
        );
        run.volume(101);
        let hits = run.search(json!(["bad", "sibling"]));
        let hit = only(&hits["data"]);
        assert_eq!(hit["id"], "sibling");
        assert_eq!(hit["properties"], event("sibling")["properties"]);
        run.record(
            NOTIFY,
            &json!([notices, waiting, empty, letter, hits]),
            Some("S3"),
        );
    });
}
