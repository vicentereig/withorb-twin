//! Compiled service and synthetic HTTP inputs. A second runtime on the same
//! SQLite scope seeds downstream fixtures and reads the private projection.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "webhooks/receiver.rs"]
mod receiver;

use common::{Options, Reply};
use control::Client;
use orb_twin::{
    events, fixture,
    runtime::{Control, Runtime},
};
use serde_json::{Value, json};
use tempfile::TempDir;

const NOW: &str = "2026-03-01T00:00:00Z";
const AT: &str = "2026-02-28T23:30:00Z";
const AFTER_GRACE: &str = "2026-03-01T12:00:00Z";
const BACKFILLS: &str = "/events/backfills";

fn event(id: &str, alias: &str, n: i64) -> Value {
    json!({"event_name":"calls","timestamp":AT,"external_customer_id":alias,
        "idempotency_key":id,"properties":{"units":n,"region":"west","paid":true}})
}

fn amendment(n: i64) -> Value {
    let mut body = event("", "a", n);
    body.as_object_mut().unwrap().remove("idempotency_key");
    body
}

fn range() -> Value {
    json!({"timeframe_start":AT,"timeframe_end":NOW,"external_customer_id":"a"})
}

fn id(doc: &Value) -> &str {
    doc["id"].as_str().unwrap()
}
fn path(doc: &Value) -> String {
    format!("{BACKFILLS}/{}", id(doc))
}
fn stage(doc: &Value) -> String {
    format!("/ingest?backfill_id={}", id(doc))
}

struct Test {
    c: Client,
    db: Runtime,
    dir: TempDir,
    owner: String,
}

impl Test {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("test.db");
        let scope = json!({"run":"corrections","account":"synthetic","mode":"test"});
        let c = Client::start(Some(&db_path), scope.clone());
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let socket = dir.path().join("fixture");
        let active = rt.block_on(async {
            Control::start(
                fixture::load(Default::default()).unwrap(),
                String::new(),
                Some(&socket),
                Some(&db_path),
            )
            .unwrap()
        });
        let result = control::exchange(
            &socket.join("control.sock"),
            json!({"scope":scope,"command":{"op":"initialize","revision":"synthetic-1"}}),
        );
        assert_eq!(result["fingerprint"], common::DEFAULT);
        let mut s = Self {
            c,
            db: active.get().unwrap().clone(),
            dir,
            owner: String::new(),
        };
        s.owner = s.customer("a");
        s
    }

    fn restart(mut self) -> Self {
        let scope = self.c.scope.clone();
        drop(self.c);
        self.c = Client::start(Some(&self.dir.path().join("test.db")), scope);
        self
    }

    fn call(
        &self,
        method: &str,
        url: &str,
        body: Value,
        headers: &[(&str, &str)],
        status: u16,
    ) -> Reply {
        let r = self.c.twin.call(
            url,
            Options {
                method,
                body: (!body.is_null()).then_some(body),
                headers,
                ..Default::default()
            },
        );
        assert_eq!(r.status, status, "{method} {url} {r:?}");
        r
    }

    fn send(&self, method: &str, url: &str, body: Value, status: u16) -> Value {
        self.call(method, url, body, &[], status).body
    }
    fn post(&self, url: &str, body: Value) -> Value {
        self.send("POST", url, body, 200)
    }
    fn get(&self, url: &str) -> Value {
        self.send("GET", url, Value::Null, 200)
    }
    fn customer(&self, alias: &str) -> String {
        id(&self.send(
            "POST",
            "/customers",
            json!({"name":"Synthetic","email":"a@example.invalid","external_customer_id":alias}),
            201,
        ))
        .to_owned()
    }
    fn seed(&self, key: &str, v: Value) {
        self.db
            .transaction(|s| {
                s.resources.insert(key.into(), v);
                Ok(())
            })
            .unwrap();
    }
    fn period(&self) {
        self.seed("customer.subscription.seed",json!({"id":"seed","customer":{"id":self.owner},"status":"active",
            "previous_billing_period_start_date":"2026-02-01T00:00:00Z",
            "current_billing_period_start_date":NOW,"current_billing_period_end_date":"2026-04-01T00:00:00Z"}));
    }
    fn issued(&self) -> Value {
        let invoice = json!({"id":"fixed","status":"issued","customer":{"id":self.owner},"issued_at":NOW,
            "service_period_start":"2026-02-01T00:00:00Z","service_period_end":NOW,
            "line_items":[{"quantity":8,"credit_deduction":"8.00"}],"total":"0.00"});
        self.seed("customer.invoice.fixed", invoice.clone());
        invoice
    }
    fn drain(&self) {
        self.c.ok(json!({"op":"drain","limit":1000}));
    }
    fn advance(&self, to: &str) {
        self.c.ok(json!({"op":"advance","to":to}));
    }
    fn read(&self) -> (u64, i64) {
        self.db
            .read(|s| {
                Ok((
                    events::version(s),
                    events::effective(s)?
                        .iter()
                        .filter(|row| {
                            events::customer(s, row).is_some_and(|c| c["id"] == self.owner)
                        })
                        .map(|r| r["properties"]["units"].as_i64().unwrap())
                        .sum(),
                ))
            })
            .unwrap()
    }
    fn hooks(&self) -> Vec<Value> {
        self.db
            .read(|s| {
                Ok(serde_json::to_value(s)?["outbox"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|e| e["payload"]["standard"].as_str())
                    .map(|text| serde_json::from_str::<Value>(text).unwrap())
                    .filter(|e| e.get("backfill").is_some())
                    .collect())
            })
            .unwrap()
    }
    fn lookup(&self, ids: Value) -> Value {
        self.post(
            "/events/search",
            json!({"event_ids":ids,"timeframe_start":AT,"timeframe_end":NOW}),
        )["data"]
            .clone()
    }
    fn volume(&self) -> Value {
        self.get(&format!(
            "/events/volume?timeframe_start={AT}&timeframe_end={NOW}"
        ))["data"][0]["count"]
            .clone()
    }
    fn ingest(&self, rows: Value) {
        assert_eq!(
            self.post("/ingest", json!({"events":rows})),
            json!({"validation_failed":[]})
        );
    }
    fn stage(&self, doc: &Value, rows: Value) {
        assert_eq!(
            self.post(&stage(doc), json!({"events":rows})),
            json!({"validation_failed":[]})
        );
    }
    fn change(&self, doc: &Value, op: &str, status: &str) -> Value {
        let reply = self.post(&format!("{}/{op}", path(doc)), Value::Null);
        assert_eq!(reply["status"], status);
        assert_eq!(self.get(&path(doc)), reply);
        reply
    }
}

#[test]
fn amendment_history_identity_retries_and_deprecation() {
    let s = Test::new();
    let original = event("x", "a", 4);
    s.ingest(json!([original]));
    assert_eq!(s.read(), (1, 4));
    let put = |body, status| s.send("PUT", "/events/x", body, status);
    put(amendment(7), 400);
    s.period();
    let mut seven = amendment(7);
    seven
        .as_object_mut()
        .unwrap()
        .remove("external_customer_id");
    seven["customer_id"] = json!(s.owner);
    seven["timestamp"] = json!("2026-02-28T23:30:00+00:00");
    let r = s.call("PUT", "/events/x", seven, &[("Dry-Run", "true")], 200);
    assert!(!r.headers.contains_key("orb-dry-run"));
    assert_eq!(r.body, json!({"amended":"x"}));
    assert_eq!(s.read(), (2, 7));
    put(amendment(2), 200);
    put(amendment(2), 200);
    assert_eq!(s.lookup(json!(["x"])), json!([]));
    s.customer("b");
    for (field, v) in [
        ("timestamp", json!(NOW)),
        ("external_customer_id", json!("b")),
        ("idempotency_key", json!("x")),
        ("customer_id", json!(s.owner)),
        ("properties", json!({"nested":{}})),
        ("properties", json!({"n":9223372036854775808u64})),
    ] {
        let mut body = amendment(8);
        body[field] = v;
        put(body, 400);
    }
    assert_eq!(s.read(), (3, 2));
    for _ in 0..2 {
        assert_eq!(
            s.send("PUT", "/events/x/deprecate", Value::Null, 200),
            json!({"deprecated":"x"})
        );
    }
    put(amendment(10), 400);
    s.send(
        "POST",
        "/ingest",
        json!({"events":[original,event("sibling","a",8)]}),
        400,
    );
    assert_eq!(s.read(), (4, 0));
    assert_eq!(s.volume(), 1);
    s.db.read(|state| {
        assert_eq!(events::originals(state).next().unwrap()["body"], original);
        let rev = &state.resources["events.corrections.1"];
        assert_eq!(rev.as_array().unwrap().len(), 3);
        assert_eq!(rev[0]["body"]["properties"]["units"], 7);
        assert_eq!(rev[1]["body"]["properties"]["units"], 2);
        Ok(())
    })
    .unwrap();
}

#[test]
fn manual_replace_restart_revert_and_frozen_issued_evidence() {
    let s = Test::new();
    s.ingest(json!([event("one", "a", 8)]));
    s.advance(AFTER_GRACE);
    let invoice = s.issued();
    let url = "https://synthetic.example.invalid/backfills";
    let endpoint = s.send(
        "POST",
        "/webhook_endpoints",
        json!({"url":url,"enabled_event_types":["backfill.reflected","backfill.reverted"]}),
        201,
    );
    let secret = endpoint["secret"].as_str().unwrap();
    let bf = s.post(BACKFILLS, range());
    assert_eq!(bf["customer_id"], s.owner);
    assert_eq!(bf["replace_existing_events"], true);
    assert_eq!(bf["close_time"], "2026-03-02T12:00:00Z");
    let row = event("one", "a", 3);
    s.stage(&bf, json!([row, row]));
    s.stage(&bf, json!([row]));
    assert_eq!(s.get(&path(&bf))["events_ingested"], 1);
    assert_eq!(s.lookup(json!(["one"])).as_array().unwrap().len(), 1);
    assert_eq!(s.volume(), 1);
    assert_eq!(s.read(), (1, 8));
    let close = s.change(&bf, "close", "pending");
    assert_eq!(close["close_time"], AFTER_GRACE);
    s.send("POST", &stage(&bf), json!({"events":[row]}), 400);
    for op in ["close", "revert"] {
        s.send("POST", &format!("{}/{op}", path(&bf)), Value::Null, 400);
    }
    assert_eq!(s.read(), (1, 8));
    assert!(s.hooks().is_empty());
    let s = s.restart();
    let recorder = receiver::Recorder::attach(&s.c, url, [500, 204, 204]);
    s.drain();
    let reflected = s.get(&path(&bf));
    assert_eq!(reflected["status"], "reflected");
    assert_eq!(s.read(), (2, 3));
    assert_eq!(s.volume(), 2);
    let found = s.lookup(json!(["one"]));
    assert_eq!(found[0]["deprecated"], true);
    assert_eq!(found[1]["deprecated"], false);
    assert_eq!(found[1]["properties"]["units"], 3);
    assert_eq!(
        s.db.read(|st| Ok(st.resources["customer.invoice.fixed"].clone()))
            .unwrap(),
        invoice
    );
    s.change(&bf, "revert", "pending_revert");
    s.send("POST", BACKFILLS, range(), 400);
    assert_eq!(s.read(), (2, 3));
    s.drain();
    let reverted = s.get(&path(&bf));
    assert_eq!(reverted["status"], "reverted");
    assert_eq!(reverted["reverted_at"], AFTER_GRACE);
    assert_eq!(s.read(), (3, 8));
    let found = s.lookup(json!(["one"]));
    assert_eq!(found[0]["deprecated"], false);
    assert_eq!(found[1]["deprecated"], true);
    assert_eq!(s.volume(), 2);
    assert_eq!(
        s.db.read(|st| Ok(st.resources["customer.invoice.fixed"].clone()))
            .unwrap(),
        invoice
    );
    s.advance("2026-03-03T00:00:00Z");
    let hooks = s.hooks();
    assert_eq!(hooks.len(), 2);
    assert_eq!(hooks[0]["type"], "backfill.reflected");
    assert_eq!(hooks[0]["backfill"], reflected);
    assert_eq!(hooks[1]["type"], "backfill.reverted");
    assert_eq!(hooks[1]["backfill"], reverted);
    assert_ne!(id(&hooks[0]), id(&hooks[1]));
    // First delivery failed. Its retry carries the original reflected
    // snapshot even though the backfill has since reverted.
    for expected in [&hooks[0], &hooks[1], &hooks[0]] {
        assert_eq!(&recorder.next().checked(secret), expected);
    }
    recorder.empty();
    assert_eq!(s.read(), (3, 8));
}

#[test]
fn additive_schedule_scope_overlap_and_early_cancel() {
    let s = Test::new();
    let b = s.customer("b");
    s.ingest(json!([event("x", "a", 8), event("y", "b", 4)]));
    s.advance(AFTER_GRACE);
    let mut body = range();
    body["replace_existing_events"] = json!(false);
    body["close_time"] = json!("2026-03-01T12:01:00Z");
    let add = s.post(BACKFILLS, body);
    let mut end = event("outside", "a", 9);
    end["timestamp"] = json!(NOW);
    for bad in [event("wrong", "b", 9), end, event("x", "a", 10)] {
        s.send(
            "POST",
            &stage(&add),
            json!({"events":[event("x","a",3),bad]}),
            400,
        );
    }
    assert_eq!(s.get(&path(&add))["events_ingested"], 0);
    s.stage(&add, json!([event("x", "a", 3)]));
    let mut other = range();
    other
        .as_object_mut()
        .unwrap()
        .remove("external_customer_id");
    s.send("POST", BACKFILLS, other.clone(), 400);
    other["customer_id"] = json!(s.owner);
    s.send("POST", BACKFILLS, other.clone(), 400);
    other["customer_id"] = json!(b);
    let cancel = s.post(BACKFILLS, other);
    s.stage(&cancel, json!([event("x", "b", 99)]));
    s.change(&cancel, "revert", "reverted");
    assert_eq!(s.hooks()[0]["type"], "backfill.reverted");
    s.advance("2026-03-01T12:00:59.999999999Z");
    assert_eq!(s.read(), (1, 8));
    s.c.ok(json!({"op":"checkpoint","label":"before"}));
    for i in 0..2 {
        if i == 1 {
            s.c.ok(json!({"op":"restore","label":"before"}));
        }
        s.advance("2026-03-01T12:01:00Z");
        assert_eq!(s.get(&path(&add))["status"], "reflected");
        assert_eq!(s.read(), (2, 11));
        assert_eq!(s.hooks().len(), 2);
        assert_eq!(s.volume(), 3);
    }
    s.send("PUT", "/events/x/deprecate", Value::Null, 400);
    s.send(
        "POST",
        &stage(&add),
        json!({"events":[event("x","a",1)]}),
        400,
    );
}

#[test]
fn filtered_replacement_catches_matching_late_arrivals_only() {
    let s = Test::new();
    s.customer("b");
    let mut at_end = event("end", "a", 20);
    at_end["timestamp"] = json!(NOW);
    s.ingest(json!([
        event("initial", "a", 8),
        event("other", "b", 6),
        at_end
    ]));
    let mut spec = range();
    spec["deprecation_filter"] = json!(
        "(units > 2.000 AND properties.region IN ('west', 'east') AND paid = true) OR event_name = 'unused'"
    );
    let doc = s.post(BACKFILLS, spec);
    s.stage(&doc, json!([event("replacement", "a", 3)]));
    s.change(&doc, "close", "pending");
    s.drain();
    assert_eq!(s.read(), (2, 23));
    let mut keep = event("keep", "a", 4);
    keep["properties"]["region"] = json!("north");
    s.ingest(json!([event("late", "a", 9), event("edge", "a", 2), keep]));
    assert_eq!(s.read(), (3, 29));
    let found = s.lookup(json!([
        "late",
        "other",
        "initial",
        "replacement",
        "keep",
        "edge"
    ]));
    assert_eq!(
        found
            .as_array()
            .unwrap()
            .iter()
            .map(|r| r["deprecated"].as_bool().unwrap())
            .collect::<Vec<_>>(),
        [true, false, true, false, false, false]
    );
    s.change(&doc, "revert", "pending_revert");
    s.drain();
    assert_eq!(s.read(), (4, 43));
}

#[test]
fn validation_paging_dry_run_and_replay() {
    let s = Test::new();
    let mut spec = range();
    s.send("POST", BACKFILLS, spec.clone(), 400);
    for f in [
        "",
        "units",
        "units > 1; DELETE FROM events",
        "units = (SELECT 2)",
        "event_name = 'incomplete",
        "1 + 1",
    ] {
        spec["deprecation_filter"] = json!(f);
        s.send("POST", BACKFILLS, spec.clone(), 400);
    }
    spec["deprecation_filter"] = json!("region = 'west'");
    spec["replace_existing_events"] = json!(false);
    s.send("POST", BACKFILLS, spec, 400);
    s.advance(AFTER_GRACE);
    let mut valid = range();
    valid["timeframe_start"] = json!("2026-01-29T00:00:00Z");
    for (field, v) in [
        ("timeframe_start", json!(NOW)),
        ("timeframe_start", json!("2026-01-28T23:59:59Z")),
        ("timeframe_end", json!("2026-03-01T00:00:00.000000001Z")),
        ("close_time", json!(AFTER_GRACE)),
        ("customer_id", json!(s.owner)),
        ("external_customer_id", json!("missing")),
    ] {
        let mut bad = valid.clone();
        bad[field] = v;
        s.send("POST", BACKFILLS, bad, 400);
    }
    let dry = s.call(
        "POST",
        BACKFILLS,
        valid.clone(),
        &[("Dry-Run", "true")],
        200,
    );
    assert_eq!(dry.headers["orb-dry-run"], "true");
    assert_eq!(s.get(BACKFILLS)["data"], json!([]));
    let headers = [("Idempotency-Key", "create")];
    let first = s.call("POST", BACKFILLS, valid.clone(), &headers, 200);
    let replay = s.call("POST", BACKFILLS, valid, &headers, 200);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, first.body);
    let account = s.post(
        BACKFILLS,
        json!({"timeframe_start":"2026-01-28T00:00:00Z","timeframe_end":"2026-01-29T00:00:00Z"}),
    );
    assert!(account["customer_id"].is_null());
    let mut overlap = range();
    overlap["timeframe_start"] = json!("2026-01-28T23:00:00Z");
    overlap["timeframe_end"] = json!("2026-01-29T00:00:00Z");
    s.send("POST", BACKFILLS, overlap, 400);
    let page = s.get(&format!("{BACKFILLS}?status=pending&limit=1"));
    let token = page["pagination_metadata"]["next_cursor"].as_str().unwrap();
    let next = s.get(&format!("{BACKFILLS}?status=pending&cursor={token}"));
    assert_ne!(id(&page["data"][0]), id(&next["data"][0]));
    assert_eq!(next["pagination_metadata"]["has_more"], false);
    s.send(
        "GET",
        &format!("{BACKFILLS}?status=reverted&cursor={token}"),
        Value::Null,
        400,
    );
    assert_eq!(
        s.get(&format!("{BACKFILLS}?customer_id={}", s.owner))["data"],
        json!([first.body])
    );
    s.change(&account, "revert", "reverted");
    s.advance("2026-03-02T12:00:00Z");
    assert_eq!(s.get(&path(&first.body))["status"], "reflected");
    assert_eq!(
        s.get(&format!("{BACKFILLS}?status=reverted"))["data"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    s.send("GET", "/events/backfills/unknown", Value::Null, 404);
}

#[test]
fn reverting_one_layer_preserves_later_replacements_and_earlier_edits() {
    let s = Test::new();
    s.period();
    s.ingest(json!([event("x", "a", 8)]));
    s.send("PUT", "/events/x", amendment(5), 200);
    s.advance(AFTER_GRACE);
    let replace = |n| {
        let doc = s.post(BACKFILLS, range());
        if n > 0 {
            s.stage(&doc, json!([event("x", "a", n)]));
        }
        s.change(&doc, "close", "pending");
        s.drain();
        assert_eq!(s.read().1, n);
        doc
    };
    let first = replace(3);
    let second = replace(0);
    s.change(&first, "revert", "pending_revert");
    s.drain();
    assert_eq!(s.read().1, 0);
    s.change(&second, "revert", "pending_revert");
    s.drain();
    assert_eq!(s.read().1, 5);
}

#[test]
fn subscription_calendar_grace_issue_guard_and_unresolved_alias() {
    let s = Test::new();
    let item = s.send("POST", "/items", json!({"name":"Calls"}), 201);
    let price = json!({"model_type":"unit","name":"Calls","item_id":id(&item),"cadence":"monthly",
        "unit_config":{"unit_amount":"1"},"billable_metric_id":"metric_synthetic"});
    let plan = s.send(
        "POST",
        "/plans",
        json!({"name":"Metered","currency":"USD","prices":[{"price":price}]}),
        201,
    );
    let subscription = s.send(
        "POST",
        "/subscriptions",
        json!({"customer_id":s.owner,"plan_id":id(&plan),
        "start_date":"2026-02-01T00:00:00Z"}),
        201,
    );
    assert_eq!(subscription["current_billing_period_start_date"], NOW);
    let mut current = event("current", "a", 3);
    current["timestamp"] = json!(NOW);
    s.ingest(json!([
        event("prior", "a", 8),
        current,
        event("late", "unknown", 4)
    ]));
    s.send("PUT", "/events/unknown", amendment(2), 404);
    s.send("PUT", "/events/late/deprecate", Value::Null, 400);
    s.advance("2026-03-01T11:59:59.999999999Z");
    let issued = s.issued();
    s.send("PUT", "/events/prior/deprecate", Value::Null, 400);
    s.send("PUT", "/events/prior", amendment(5), 200);
    assert_eq!(
        s.db.read(|st| Ok(st.resources["customer.invoice.fixed"].clone()))
            .unwrap(),
        issued
    );
    s.advance(AFTER_GRACE);
    s.send("PUT", "/events/prior", amendment(4), 400);
    s.send("PUT", "/events/current/deprecate", Value::Null, 200);
    assert_eq!(s.read().1, 5);
}

#[test]
fn distinct_rolling_quotas_per_operation_and_customer() {
    let s = Test::new();
    let b = s.customer("b");
    for owner in [&s.owner, &b] {
        s.seed(&format!("customer.subscription.{owner}"),json!({"id":owner,"customer":{"id":owner},"status":"active",
            "current_billing_period_start_date":"2026-02-01T00:00:00Z","current_billing_period_end_date":"2027-01-01T00:00:00Z"}));
    }
    let mut rows: Vec<_> = (0..=100).map(|i| event(&format!("e{i}"), "a", 1)).collect();
    rows.push(event("b", "b", 9));
    s.ingest(Value::Array(rows));
    for i in 0..100 {
        s.send("PUT", &format!("/events/e{i}"), amendment(2), 200);
    }
    s.send("PUT", "/events/e0", amendment(3), 200);
    s.send("PUT", "/events/e100", amendment(2), 400);
    assert_eq!(s.read().1, 202);
    for i in 0..100 {
        s.send("PUT", &format!("/events/e{i}/deprecate"), Value::Null, 200);
    }
    s.send("PUT", "/events/e100/deprecate", Value::Null, 400);
    s.send("PUT", "/events/b/deprecate", Value::Null, 200);
    assert_eq!(s.lookup(json!(["b"]))[0]["deprecated"], true);
    assert_eq!(s.read().1, 1);
    s.advance("2026-06-08T23:59:59.999999999Z");
    s.send("PUT", "/events/e100", amendment(2), 400);
    s.advance("2026-06-09T00:00:00Z");
    s.send("PUT", "/events/e100", amendment(2), 200);
    s.send("PUT", "/events/e100/deprecate", Value::Null, 200);
    assert_eq!(s.read().1, 0);
}

#[test]
fn filter_exact_decimals_missing_fields_and_escaped_strings() {
    let s = Test::new();
    let mut old = event("old", "a", 5);
    old["properties"]["region"] = json!("côte d'azur");
    old["properties"]["large"] = json!(9223372036854775807i64);
    let mut other = old.clone();
    other["idempotency_key"] = json!("other");
    other["properties"]["large"] = json!(9223372036854775806i64);
    s.ingest(json!([old, other]));
    let mut spec = range();
    spec["deprecation_filter"] = json!(
        "NOT (large <= 9223372036854775806.99999999999) AND missing IS NULL AND region = 'côte d''azur' OR NOT (absent = 1)"
    );
    let doc = s.post(BACKFILLS, spec);
    s.change(&doc, "close", "pending");
    s.drain();
    let rows = s.lookup(json!(["old", "other"]));
    assert_eq!(rows[0]["deprecated"], true);
    assert_eq!(rows[1]["deprecated"], false);
    assert_eq!(s.read().1, 5);
}

#[test]
fn filtered_replacement_preserves_extreme_decimal_order_across_restart() {
    let s = Test::new();
    let rates = [
        "1e-9223372036854775808",
        "1e-9223372036854775809",
        "0.1e-9223372036854775808",
        "0.01e-9223372036854775808",
        "-1e-9223372036854775809",
        "0",
    ];
    let ids = rates.map(|rate| format!("rate-{rate}"));
    let rows = ids.iter().zip(rates).map(|(key, rate)| {
        let mut row = event(key, "a", 8);
        row["properties"]["rate"] = serde_json::from_str(rate).unwrap();
        row
    });
    s.ingest(Value::Array(rows.collect()));
    let s = s.restart();
    assert_eq!(s.read(), (1, 48));

    for (filter, flags, units) in [
        ("rate > 0", [true, true, true, true, false, false], 16),
        (
            "rate = 1e-9223372036854775809",
            [false, true, true, false, false, false],
            32,
        ),
        (
            "rate < -0.01e-9223372036854775808",
            [false, false, false, false, true, false],
            40,
        ),
    ] {
        let version = s.read().0;
        let mut spec = range();
        spec["deprecation_filter"] = json!(filter);
        let doc = s.post(BACKFILLS, spec);
        s.change(&doc, "close", "pending");
        s.drain();
        assert_eq!(s.get(&path(&doc))["status"], "reflected");
        let found = s.lookup(json!(ids));
        assert_eq!(found.as_array().unwrap().len(), rates.len());
        for (i, rate) in rates.iter().enumerate() {
            assert_eq!(found[i]["properties"]["rate"].to_string(), *rate);
            assert_eq!(found[i]["deprecated"], flags[i], "{filter} on {rate}");
        }
        assert_eq!(s.read(), (version + 1, units));
        s.change(&doc, "revert", "pending_revert");
        s.drain();
        assert_eq!(s.read(), (version + 2, 48));
    }
}

#[test]
fn longest_filter_orders_longer_and_zero_padded_exponents() {
    let s = Test::new();
    let prefix = "rate <= 1e-";
    let exponent = "9".repeat(4096 - prefix.len());
    let rated = |key, rate: String| {
        let mut row = event(key, "a", 8);
        row["properties"]["rate"] = serde_json::from_str(&rate).unwrap();
        row
    };
    s.ingest(json!([
        rated("smaller", format!("1e-{}", "1".repeat(5000))),
        rated("equal", format!("1e-{}{exponent}", "0".repeat(5000))),
        rated("larger", format!("2e-{exponent}")),
    ]));
    let mut spec = range();
    spec["deprecation_filter"] = json!(format!("{prefix}{exponent}0"));
    s.send("POST", BACKFILLS, spec.clone(), 400);
    spec["deprecation_filter"] = json!(format!("{prefix}{exponent}"));
    let doc = s.post(BACKFILLS, spec);
    s.change(&doc, "close", "pending");
    s.drain();
    let found = s.lookup(json!(["smaller", "equal", "larger"]));
    assert_eq!(found[0]["deprecated"], true);
    assert_eq!(found[1]["deprecated"], true);
    assert_eq!(found[2]["deprecated"], false);
    assert_eq!(s.read(), (2, 8));
}

#[test]
fn scoped_keys_and_concurrent_overlap_reservation() {
    let s = Test::new();
    s.advance(AFTER_GRACE);
    let other = Client::start(
        Some(&s.dir.path().join("test.db")),
        json!({"run":"corrections","account":"synthetic","mode":"live"}),
    );
    let racer = Client::start(Some(&s.dir.path().join("test.db")), s.c.scope.clone());
    let barrier = std::sync::Barrier::new(2);
    let create = |client: &Client| {
        barrier.wait();
        client.twin.call(
            BACKFILLS,
            Options {
                method: "POST",
                body: Some(range()),
                ..Options::default()
            },
        )
    };
    let mut replies = std::thread::scope(|scope| {
        let handle = scope.spawn(|| create(&racer));
        [create(&s.c), handle.join().unwrap()]
    });
    replies.sort_by_key(|r| r.status);
    assert_eq!([replies[0].status, replies[1].status], [200, 400]);
    assert_eq!(s.get(BACKFILLS)["data"], json!([replies[0].body]));
    assert_eq!(other.twin.get(&path(&replies[0].body)).status, 404);
    assert_eq!(other.twin.get(BACKFILLS).body["data"], json!([]));
}
