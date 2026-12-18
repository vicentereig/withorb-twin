use super::*;
use audit::compare;
use common::Options;
use control::Client;
use receiver::Recorder;
use std::cell::RefCell;
use std::path::Path;
use vcr::strict;

const END: &str = "2026-04-01T00:00:00Z";
const READY: &str = "2026-04-01T12:00:01Z";
const URL: &str = "https://release.example.invalid/receiver";
const EVENT: &str = "invoice.issued";
const ALIAS: &str = "shared";
const KEY: &[(&str, &str)] = &[("Idempotency-Key", "issue")];

fn id(v: &Value) -> &str {
    v["id"].as_str().expect("missing ID")
}
fn rows(v: &Value) -> &[Value] {
    v["data"].as_array().expect("missing rows")
}
fn event(key: &str, n: u64) -> Value {
    json!({"external_customer_id":ALIAS,"event_name":"calls","timestamp":START,"idempotency_key":key,"properties":{"units":n}})
}

#[derive(Default)]
struct Trace(RefCell<Vec<Value>>);
impl Trace {
    fn push(&self, op: &str, at: &str, data: Value) {
        let kind = match op {
            "fixture" | "advance" => None,
            EVENT | "credit_note.issued" => Some("Webhook"),
            _ if data[0].as_u64().unwrap() < 300 => Some("HTTP"),
            _ => None,
        };
        self.0.borrow_mut().push(step(op, at, &data, kind));
    }
}

struct Run {
    scenario: String,
    c: Client,
    at: &'static str,
    trace: Trace,
}
impl Run {
    fn tiered(db: &Path, run: &str, queued: bool) -> Self {
        let mut settings =
            json!({"providers":{"invoices":{"tax_fraction":"0.08","buffer_seconds":0}}});
        if queued {
            settings["execution"] = json!({"mode":"queued"});
        }
        Self::configured(db, run, START, settings)
    }
    fn configured(db: &Path, run: &str, at: &'static str, mut settings: Value) -> Self {
        let c = Client::launch(
            Some(db),
            json!({"run":run,"account":"synthetic","mode":"test"}),
        );
        if at != START {
            settings["clock"] = json!(at);
        }
        let ready = c.ok(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
        let mut fixture = c.twin.startup["fixture"].clone();
        if at != START {
            fixture["clock"] = json!(at);
        }
        if settings["providers"].is_object() || settings["flags"].is_object() {
            fixture["settings"] = json!([
                {},
                settings.get("flags").cloned().unwrap_or(json!({})),
                settings.get("providers").cloned().unwrap_or(json!({}))
            ]);
        }
        if settings["execution"]["mode"] == "queued" {
            let mut execution = json!({"mode":"queued","delay_seconds":{},"paused":[]});
            execution
                .as_object_mut()
                .unwrap()
                .extend(settings["execution"].as_object().unwrap().clone());
            for transient in ["workers", "auto_tick_ms"] {
                execution.as_object_mut().unwrap().remove(transient);
            }
            fixture["execution"] = execution;
        }
        let fingerprint = format!(
            "{:x}",
            Sha256::digest(serde_json::to_vec(&fixture).unwrap())
        );
        assert_eq!(ready["fingerprint"], fingerprint);
        let s = Self {
            scenario: match run {
                "east" | "west" => format!("T1-{run}"),
                name => name.to_owned(),
            },
            c,
            at,
            trace: Trace::default(),
        };
        s.trace.push("fixture", at, json!(fingerprint));
        assert_eq!(s.get("/ping")["response"], "pong");
        assert_eq!(
            s.c.twin
                .call(
                    "/ping",
                    Options {
                        key: Some("wrong"),
                        ..Default::default()
                    }
                )
                .status,
            401
        );
        s
    }
    fn call(
        &self,
        method: &str,
        path: &str,
        body: Value,
        headers: &[(&str, &str)],
        status: u16,
    ) -> common::Reply {
        let path_only = path.split('?').next().unwrap();
        let mut candidates = API["paths"]
            .as_object()
            .unwrap()
            .iter()
            .filter_map(|(template, methods)| {
                let op = methods.get(method.to_ascii_lowercase())?;
                let mut parts = path_only.split('/');
                for part in template.split('/') {
                    let actual = parts.next()?;
                    if !part.starts_with('{') && actual != part {
                        return None;
                    }
                }
                parts.next().is_none().then(|| {
                    (
                        template
                            .split('/')
                            .map(|s| s.starts_with('{'))
                            .collect::<Vec<_>>(),
                        op["operationId"].as_str().unwrap(),
                    )
                })
            })
            .collect::<Vec<_>>();
        // Match the dispatcher: a literal wins at the first differing segment.
        candidates.sort_unstable();
        let (rank, op) = candidates.first().expect("unmapped operation");
        assert!(
            candidates.get(1).is_none_or(|(other, _)| other != rank),
            "ambiguous operation"
        );
        let op = *op;
        let reply = self.c.twin.call(
            path,
            Options {
                method,
                body: (!body.is_null()).then_some(body),
                headers,
                ..Default::default()
            },
        );
        assert_eq!(
            reply.status,
            status,
            "{} step {} {} at {}",
            self.scenario,
            self.trace.0.borrow().len() + 1,
            op,
            self.at
        );
        let mut normalized = reply.body.clone();
        if op == "create-webhook-endpoint" {
            assert!(
                normalized
                    .as_object_mut()
                    .unwrap()
                    .remove("secret")
                    .is_some()
            );
        }
        let replay = reply.headers.contains_key("idempotent-replayed");
        self.trace
            .push(op, self.at, json!([status, normalized, replay]));
        reply
    }
    // Give the first changed field and its trace position without printing
    // invoice links, credentials, or entire customer records on failure.
    fn readback(&self, expected: &Value, actual: &Value) {
        strict::compare(
            &self.scenario,
            self.trace.0.borrow().len(),
            self.at,
            expected,
            actual,
        )
        .unwrap();
    }
    fn get(&self, path: &str) -> Value {
        self.call("GET", path, Value::Null, &[], 200).body
    }
    fn post(&self, path: &str, body: Value) -> Value {
        self.call("POST", path, body, &[], 201).body
    }
    fn ok(&self, path: &str, body: Value) -> Value {
        self.call("POST", path, body, &[], 200).body
    }
    fn advance(&mut self, to: &'static str) {
        let result = self.c.ok(json!({"op":"advance","to":to}));
        self.at = to;
        self.trace.push("advance", to, result);
    }
    fn drain(&self) {
        self.c.ok(json!({"op":"drain","limit":200}));
    }
    fn customer(&self, name: &str) -> String {
        let body = json!({"name":name,"email":"a@example.invalid","external_customer_id":ALIAS,"currency":"USD"});
        let customer = self
            .call(
                "POST",
                "/customers",
                body,
                &[("Idempotency-Key", "customer")],
                201,
            )
            .body;
        assert_eq!(customer["name"], name);
        format!("/customers/{}", id(&customer))
    }
    fn price(&self, filter: &str) -> Value {
        let item = self.post("/items", json!({"name":"Requests"}));
        let metric = self.post(
            "/metrics",
            json!({"name":"Requests","description":null,"status":"draft","item_id":id(&item),
            "sql":format!("SELECT SUM(units) FROM events WHERE event_name='{filter}'")}),
        );
        assert_eq!(
            self.ok(&format!("/metrics/{}/publish", id(&metric)), Value::Null)["status"],
            "active"
        );
        json!({"name":"Requests","cadence":"monthly","item_id":id(&item),"billable_metric_id":id(&metric),
            "model_type":"unit","unit_config":{"unit_amount":"1"}})
    }
    fn subscribe(&self, prices: Value, auto: bool) -> String {
        let plan = self.post(
            "/plans",
            json!({"name":"Metered","currency":"USD","prices":prices}),
        );
        let sub=self.post("/subscriptions",json!({"external_customer_id":ALIAS,"plan_id":id(&plan),"start_date":START,"auto_issuance":auto}));
        format!("/subscriptions/{}", id(&sub))
    }
    fn report(&self, events: Value) {
        assert_eq!(
            self.ok("/ingest", json!({"events":events}))["validation_failed"],
            json!([])
        );
    }
    fn usage(&self, sub: &str) -> Value {
        self.usage_between(sub, START, END)
    }
    fn usage_between(&self, sub: &str, start: &str, end: &str) -> Value {
        let data = self.get(&format!(
            "{sub}/usage?timeframe_start={start}&timeframe_end={end}"
        ));
        assert_eq!(rows(&data).len(), 1);
        assert_eq!(data["data"][0]["usage"].as_array().unwrap().len(), 1);
        data["data"][0]["usage"][0]["quantity"].clone()
    }
    fn search(&self, ids: Value) -> Value {
        self.ok(
            "/events/search",
            json!({"event_ids":ids,"timeframe_start":START,"timeframe_end":END}),
        )
    }
    fn invoice(&self) -> Value {
        let data = self.get("/invoices");
        assert_eq!(rows(&data).len(), 1);
        data["data"][0].clone()
    }
    fn checkpoint(&self, label: &str) {
        self.c.ok(json!({"op":"checkpoint","label":label}));
    }
    fn restore(&mut self, label: &str, at: &'static str) {
        self.c.ok(json!({"op":"restore","label":label}));
        self.at = at;
    }
    fn register(&self, kind: &str) -> String {
        self.post(
            "/webhook_endpoints",
            json!({"url":URL,"enabled_event_types":[kind],"payload_style":"expanded"}),
        )["secret"]
            .as_str()
            .unwrap()
            .to_string()
    }
}

fn fixed(item: &str) -> Value {
    json!({"price":{"name":"Platform","cadence":"monthly","item_id":item,"billed_in_advance":true,
        "fixed_price_quantity":1,"model_type":"unit","unit_config":{"unit_amount":"31"}}})
}

fn settled(s: &Run, customer: &str, bill: &Value) {
    assert!(s.invoice() == *bill);
    assert!(s.get(&format!("/invoices/{}", id(bill))) == *bill);
    assert_eq!(bill["status"], "paid");
    assert!(bill["paid_at"].is_string() && bill["issued_at"].is_string());
    assert_eq!(bill["amount_due"], "0.00");
    assert_eq!(s.get(customer)["balance"], "0.00");
    let tx = s.get(&format!("{customer}/balance_transactions"));
    assert_eq!(rows(&tx).len(), 2);
    let debits: Vec<_> = rows(&tx)
        .iter()
        .filter(|v| v["type"] == "decrement")
        .collect();
    assert_eq!(debits.len(), 1);
    assert_eq!(debits[0]["amount"], "115.56");
    assert_eq!(debits[0]["invoice"]["id"], bill["id"]);
    assert_eq!(bill["customer_balance_transactions"], json!(debits));
}

fn t1(db: &Path, marker: &str, queued: bool) -> Vec<Value> {
    let mut s = Run::tiered(db, marker, queued);
    s.c.ok(json!({"op":"checkpoint","label":"clean"}));
    let mut reference: Option<Vec<Value>> = None;
    for split in [90000, 90000, 1] {
        let customer = s.customer(marker);
        let mut p = s.price("calls");
        p.as_object_mut().unwrap().remove("unit_config");
        p["name"] = json!(marker);
        p["model_type"] = json!("tiered");
        p["tiered_config"] = json!({"tiers":[{"first_unit":0,"last_unit":10000,"unit_amount":"0.001"},
            {"first_unit":10000,"last_unit":100000,"unit_amount":"0.0008"},{"first_unit":100000,"last_unit":null,"unit_amount":"0.0005"}]});
        let sub = s.subscribe(json!([{"price":p}]), false);
        // HTTP replay, a different payload under the same key, and row-level
        // deduplication are three independent paths through ingestion.
        let upload = [("Idempotency-Key", "upload")];
        let batch = json!({"events":[event("a", split)]});
        let first = s.call("POST", "/ingest", batch.clone(), &upload, 200);
        assert_eq!(first.body["validation_failed"], json!([]));
        assert!(!first.headers.contains_key("idempotent-replayed"));
        let retry = s.call("POST", "/ingest", batch, &upload, 200);
        assert_eq!(retry.headers["idempotent-replayed"], "true");
        assert_eq!(first.body, retry.body);
        let rejected = s.call(
            "POST",
            "/ingest",
            json!({"events":[event("conflict", 1)]}),
            &upload,
            409,
        );
        assert_eq!(rejected.body["title"], "Request key already in use");
        s.report(json!([event("a", split)]));
        s.report(json!([event("b", 150000 - split)]));
        s.advance(END);
        assert_eq!(s.usage(&sub), 150000);
        let found = s.search(json!(["a", "b", "conflict"]));
        assert_eq!(rows(&found).len(), 2);
        for (key, units) in [("a", split), ("b", 150000 - split)] {
            let raw = rows(&found).iter().find(|v| id(v) == key).unwrap();
            assert_eq!(raw["properties"]["units"], units);
        }
        let draft = s.get("/invoices?status=draft")["data"][0].clone();
        assert_eq!(draft["status"], "draft");
        let issue = format!("/invoices/{}/issue", id(&draft));
        s.call("POST", &issue, Value::Null, KEY, 400);
        s.readback(&draft, &s.get(&format!("/invoices/{}", id(&draft))));
        assert!(rows(&s.get(&format!("{customer}/balance_transactions"))).is_empty());
        s.advance(READY);
        s.ok(
            &format!("{customer}/balance_transactions"),
            json!({"type":"increment","amount":"115.56"}),
        );
        let secret = s.register(EVENT);
        let recorder = Recorder::attach(&s.c, URL, [500]);
        let original = s.call("POST", &issue, Value::Null, KEY, 200);
        assert!(!original.headers.contains_key("idempotent-replayed"));
        let bill = original.body;
        assert_eq!(bill["currency"], "USD");
        assert_eq!(bill["subtotal"], "107.00");
        assert_eq!(bill["line_items"][0]["quantity"], 150000);
        let tiers = bill["line_items"][0]["sub_line_items"].as_array().unwrap();
        assert_eq!(tiers.len(), 3);
        for (tier, (units, amount)) in
            tiers
                .iter()
                .zip([(10000, "10.00"), (90000, "72.00"), (50000, "25.00")])
        {
            assert_eq!(tier["quantity"], units);
            assert_eq!(tier["amount"], amount);
        }
        assert_eq!(bill["line_items"][0]["tax_amounts"][0]["amount"], "8.56");
        assert_eq!(bill["total"], "115.56");
        settled(&s, &customer, &bill);

        s.drain();
        let first = recorder.next();
        let payload = first.checked(&secret);
        assert_eq!(payload["type"], EVENT);
        assert_eq!(payload["payload_style"], "expanded");
        assert_eq!(payload["invoice"]["id"], bill["id"]);
        assert_eq!(payload["invoice"]["total"], "115.56");
        assert_eq!(payload["invoice"]["line_items"][0]["name"], marker);
        assert_eq!(first.timestamp, "2026-04-01T12:00:01.000Z");
        recorder.empty();
        drop(recorder);
        drop(s.c);
        let reopened = Run::tiered(db, marker, queued);
        s.c = reopened.c;
        let recorder = Recorder::attach(&s.c, URL, [204]);
        s.advance("2026-04-01T12:00:05Z");
        recorder.empty();
        s.advance("2026-04-01T12:00:06Z");
        let retry = recorder.next();
        assert_eq!(retry.timestamp, "2026-04-01T12:00:06.000Z");
        assert!(first.signature != retry.signature && first.raw == retry.raw);
        assert!(retry.checked(&secret) == payload);
        s.trace.push(
            EVENT,
            s.at,
            json!([first.timestamp, retry.timestamp, payload]),
        );
        s.advance("2026-04-01T13:00:00Z");
        recorder.empty();
        drop(recorder);
        let replay = s.call("POST", &issue, Value::Null, KEY, 200);
        assert_eq!(replay.headers["idempotent-replayed"], "true");
        assert!(replay.body == bill);
        settled(&s, &customer, &bill);
        let list = s.get("/customers");
        assert_eq!(rows(&list).len(), 1);
        assert_eq!(list["data"][0]["name"], marker);
        let trace = s.trace.0.into_inner();
        if let Some(expected) = &reference {
            if split == 90000 {
                compare("T1", expected, &trace).unwrap();
            }
        } else {
            reference = Some(trace);
        }
        if split == 1 {
            break;
        }
        s.c.ok(json!({"op":"restore","label":"clean"}));
        drop(s.c);
        s = Run::tiered(db, marker, queued);
    }
    reference.unwrap()
}

#[test]
fn queued_tiered_restore_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    t1(&dir.path().join("queued.db"), "tiered", true);
}

#[path = "queued.rs"]
mod queued;

#[test]
fn parallel_restore_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("release.db");
    std::thread::scope(|scope| {
        let first = scope.spawn(|| t1(&db, "east", false));
        let second = t1(&db, "west", false);
        let first = first.join().unwrap();
        assert_ne!(first, second);
        audit::finish("T1-east", &first).unwrap();
        audit::finish("T1-west", &second).unwrap();
    });
}

#[test]
fn t5_backdated_refund_rolls_back_before_retry() {
    repeat("T5", START, json!({}), |s, db, _| {
        let customer = s.customer("refund");
        let tx = format!("{customer}/balance_transactions");
        s.ok(&tx, json!({"type":"increment","amount":"31"}));
        let item = s.post("/items", json!({"name":"Platform"}));
        let sub = s.subscribe(json!([fixed(id(&item))]), true);
        let paid = s.invoice();
        assert_eq!(paid["status"], "paid");
        s.advance("2026-03-16T00:00:00Z");
        let secret = s.register("credit_note.issued");
        let receiver = Recorder::attach(&s.c, URL, [500, 204]);
        let path = format!("{sub}/cancel");
        let body = json!({"cancel_option":"requested_date","cancellation_date":"2026-03-11","allow_invoice_credit_or_void":true});
        let changed = ("Include-Changed-Resources", "true");
        let headers = [changed, ("Idempotency-Key", "cancel")];
        let history = s.get(&tx);
        let terms = s.get(&sub);
        assert!(rows(&s.get("/credit_notes")).is_empty());
        let unchanged = || {
            assert!(rows(&s.get("/credit_notes")).is_empty());
            s.readback(&history, &s.get(&tx));
            assert!(s.invoice() == paid);
            assert!(s.get(&sub) == terms);
            assert_eq!(s.get(&customer)["balance"], "0.00");
            receiver.empty();
        };
        let preview = s.call(
            "POST",
            &path,
            body.clone(),
            &[changed, ("Dry-Run", "true")],
            200,
        );
        assert_eq!(preview.headers["orb-dry-run"], "true");
        let note = &preview.body["changed_resources"]["created_credit_notes"][0];
        assert_eq!(note["total"], "21.00");
        assert_eq!(note["type"], "refund");
        // CreditNote.discounts is optional in the pin. This twin returns the
        // empty array explicitly on a correction without any discounts.
        assert_eq!(note["discounts"], json!([]));
        unchanged();
        // Reject the actual snapshot write containing the compensation. This
        // trigger is confined to this test's disposable SQLite database.
        let conn = rusqlite::Connection::open(db).unwrap();
        conn.execute_batch(
            r#"CREATE TRIGGER reject_refund BEFORE UPDATE OF state ON twin_v1
        WHEN instr(CAST(new.state AS TEXT), '"type":"refund"')>0
        BEGIN SELECT RAISE(ABORT, 'fixture'); END;"#,
        )
        .unwrap();
        s.call("POST", &path, body.clone(), &headers, 500);
        conn.execute_batch("DROP TRIGGER reject_refund").unwrap();
        unchanged();
        let committed = s.call("POST", &path, body.clone(), &headers, 200);
        let issued = &committed.body["changed_resources"]["created_credit_notes"][0];
        assert_eq!(issued["total"], note["total"]);
        assert_eq!(issued["discounts"], note["discounts"]);
        let compensated = |s: &Run| {
            let now = s.invoice();
            let mut frozen = paid.clone();
            frozen["credit_notes"] = now["credit_notes"].clone();
            s.readback(&frozen, &now);
            assert_eq!(now["credit_notes"].as_array().unwrap().len(), 1);
            assert_eq!(now["credit_notes"][0]["id"], issued["id"]);
            let refund = s.get(&format!("/credit_notes/{}", id(issued)));
            assert_eq!(refund["invoice_id"], paid["id"]);
            assert_eq!(refund["total"], "21.00");
            assert_eq!(refund["type"], "refund");
            s.readback(&json!([refund]), &s.get("/credit_notes")["data"]);
            let cash = s.get(&tx);
            assert_eq!(rows(&cash).len(), rows(&history).len() + 1);
            assert!(&rows(&cash)[1..] == rows(&history));
            assert_eq!(cash["data"][0]["credit_note"]["id"], issued["id"]);
            assert_eq!(cash["data"][0]["amount"], "21.00");
            assert_eq!(s.get(&customer)["balance"], "21.00");
            assert_eq!(s.get(&sub)["status"], "ended");
        };
        compensated(s);
        s.drain();
        let first = receiver.next();
        let payload = first.checked(&secret);
        assert_eq!(payload["type"], "credit_note.issued");
        assert_eq!(payload["credit_note"]["id"], issued["id"]);
        assert_eq!(payload["credit_note"]["discounts"], issued["discounts"]);
        assert_eq!(payload["credit_note"]["total"], "21.00");
        let replay = s.call("POST", &path, body, &headers, 200);
        assert_eq!(replay.headers["idempotent-replayed"], "true");
        assert!(committed.body == replay.body);
        compensated(s);
        s.advance("2026-03-16T00:00:05Z");
        let retry = receiver.next();
        assert!(first.raw == retry.raw);
        assert!(retry.checked(&secret) == payload);
        assert!(first.signature != retry.signature);
        s.trace.push(
            "credit_note.issued",
            s.at,
            json!([first.timestamp, retry.timestamp, payload]),
        );
        receiver.empty();
        compensated(s);
    });
}

fn grant(s: &Run, c: &str, currency: &str, amount: u64) {
    s.post(
        &format!("{c}/credits/ledger_entry"),
        json!({"entry_type":"increment","currency":currency,"amount":amount}),
    );
}

#[test]
fn usage_credits_alert_and_usd_overage() {
    const DROP: &str = "customer.credit_balance_dropped";
    let dir = tempfile::tempdir().unwrap();
    let mut s = Run::configured(&dir.path().join("credits.db"), "credits", START, json!({}));
    let customer = s.customer("credits");
    grant(&s, &customer, "credits", 100);
    let balance = format!("{customer}/credits/balance?currency=credits");
    let mut price = s.price("calls");
    price["currency"] = json!("credits");
    price["unit_config"]["unit_amount"] = json!("2");
    price["conversion_rate"] = json!(0.25);
    let sub = s.subscribe(json!([{"price":price}]), true);
    let alert = s.post(
        &format!("/alerts/external_customer_id/{ALIAS}"),
        json!({"type":"credit_balance_dropped","currency":"credits","thresholds":[{"value":20}]}),
    );
    let secret = s.register(DROP);
    let recorder = Recorder::attach(&s.c, URL, [204]);
    s.advance("2026-03-01T00:00:01Z");

    // Reaching the threshold is quiet. Crossing it triggers one webhook.
    s.report(json!([event("first", 40)]));
    s.drain();
    assert_eq!(s.get(&balance)["balance"], 20);
    recorder.empty();
    s.report(json!([event("cross", 5)]));
    s.drain();
    assert_eq!(s.get(&balance)["balance"], 10);
    let payload = recorder.next().checked(&secret);
    assert_eq!(payload["type"], DROP);
    assert_eq!(payload["customer"]["external_customer_id"], ALIAS);
    let properties = &payload["properties"];
    assert_eq!(properties["alert_configuration"]["id"], alert["id"]);
    assert_eq!(properties["pricing_unit"]["id"], "credits");
    assert_eq!(properties["balance_threshold"], "20");

    // Retry the crossing event, then consume the last 10 credits and owe 20.
    s.report(json!([event("cross", 5)]));
    s.drain();
    assert_eq!(s.get(&balance)["balance"], 10);
    recorder.empty();
    s.report(json!([event("overage", 15)]));
    s.advance(READY);
    assert_eq!(s.get(&balance)["balance"], 0);
    assert_eq!(s.usage(&sub), 60);
    let invoice = s.invoice();
    assert_eq!(invoice["currency"], "USD");
    assert_eq!(invoice["status"], "issued");
    let line = &invoice["line_items"][0];
    assert_eq!(line["quantity"], 60);
    assert_eq!(line["adjusted_subtotal"], "120.00");
    assert_eq!(line["credits_applied"], "100.00");
    assert_eq!(line["amount"], "5.00");
    assert_eq!(invoice["amount_due"], "5.00");
    recorder.empty();
}

#[test]
fn t6_open_and_issued_backfill_history() {
    for issued in [false, true] {
        repeat(
            if issued { "T6-issued" } else { "T6-open" },
            START,
            json!({}),
            |s, _, _| {
                let c = s.customer("history");
                grant(s, &c, "USD", 10);
                let sub = s.subscribe(json!([{"price":s.price("calls")}]), true);
                s.report(json!([event("original", 7)]));
                s.advance(if issued {
                    READY
                } else {
                    "2026-03-03T00:00:00Z"
                });
                let before = s.get("/invoices");
                if issued {
                    assert_eq!(rows(&before).len(), 1);
                    assert!(before["data"][0]["issued_at"].is_string());
                    assert_eq!(
                        before["data"][0]["line_items"][0]["credits_applied"],
                        "7.00"
                    );
                } else {
                    assert!(rows(&before).is_empty());
                }
                let bf=s.ok("/events/backfills",json!({"external_customer_id":ALIAS,"timeframe_start":START,"timeframe_end":"2026-03-02T00:00:00Z"}));
                let path = format!("/events/backfills/{}", id(&bf));
                let raw = || s.search(json!(["original", "replacement"]));
                let balance = format!("{c}/credits/balance?currency=USD");
                let ledger_path = format!("{c}/credits/ledger?currency=USD&entry_type=decrement");
                let deductions = s.get(&ledger_path);
                assert_eq!(rows(&deductions).len(), 1);
                assert_eq!(deductions["data"][0]["amount"], 7);
                let baseline = raw();
                assert_eq!(rows(&baseline).len(), 1);
                assert_eq!(id(&baseline["data"][0]), "original");
                s.ok(
                    &format!("/ingest?backfill_id={}", id(&bf)),
                    json!({"events":[event("replacement",9)]}),
                );
                assert_eq!(s.usage(&sub), 7);
                s.readback(&baseline, &raw());
                s.readback(&deductions, &s.get(&ledger_path));
                assert_eq!(s.get(&balance)["balance"], 3);
                s.readback(&before, &s.get("/invoices"));
                for (action, status, n) in [("close", "reflected", 9), ("revert", "reverted", 7)] {
                    s.ok(&format!("{path}/{action}"), Value::Null);
                    s.drain();
                    assert_eq!(s.get(&path)["status"], status);
                    if action == "close" {
                        let denied = s.call(
                            "POST",
                            &format!("/ingest?backfill_id={}", id(&bf)),
                            json!({"events":[event("late", 12)]}),
                            &[],
                            400,
                        );
                        assert_eq!(denied.body["title"], "Backfill is closed");
                    }
                    let search = s.search(json!(["original", "replacement", "late"]));
                    assert_eq!(rows(&search).len(), 2);
                    for (key, units) in [("original", 7), ("replacement", 9)] {
                        let row = rows(&search).iter().find(|r| id(r) == key).unwrap();
                        assert_eq!(row["properties"]["units"], units);
                        assert_eq!(row["deprecated"], n != units);
                    }
                    assert_eq!(s.usage(&sub), n);
                    let ledger = s.get(&ledger_path);
                    assert_eq!(rows(&ledger).len(), 1);
                    assert_eq!(ledger["data"][0]["amount"], n);
                    s.readback(&before, &s.get("/invoices"));
                    if !issued {
                        let upcoming = s.get(&format!(
                            "/invoices/upcoming?subscription_id={}",
                            sub.rsplit('/').next().unwrap()
                        ));
                        assert_eq!(upcoming["line_items"][0]["quantity"], n);
                        assert_eq!(
                            upcoming["line_items"][0]["credits_applied"],
                            format!("{n}.00")
                        );
                    }
                    assert_eq!(s.get(&balance)["balance"], 10 - n);
                }
            },
        );
    }
}

#[test]
fn onboarding_late_metric_mixed_terms_and_separate_pools() {
    let settings = json!({"providers":{
        "stripe":{"methods":{"legacy":{"cus":[{"external_payment_method_id":"card","payment_method_type":"card","default":true}]}}},
        "payments":{"outcomes":{"card":["succeeded"],"single":["declined","succeeded"]}}
    }});
    repeat("onboarding", START, settings, |s, _, branch| {
        let seller = s.get("/account/billing_entities")["data"][0].clone();
        assert_eq!(seller["legal_name"], "Synthetic Seller");
        assert!(
            !seller["payment_gateway_connections"]
                .as_array()
                .unwrap()
                .is_empty()
        );
        let c = s.customer("onboarding");
        s.call("PUT",&c,json!({"payment_provider":"stripe_charge","payment_provider_id":"cus","auto_collection":true}),&[],200);
        assert_eq!(s.get(&c)["email"], "a@example.invalid");
        grant(s, &c, "USD", 5);
        grant(s, &c, "tokens", 11);
        let tokens = format!("{c}/credits/ledger?currency=tokens");
        let untouched = s.get(&tokens);
        let mut excluded = event("excluded", 42);
        excluded["event_name"] = json!("other");
        s.report(json!([event("eligible", 7), excluded]));
        s.advance("2026-03-01T01:00:00Z");
        let raw = s.search(json!(["eligible", "excluded"]));
        assert_eq!(rows(&raw).len(), 2);
        for (key, name, units) in [("eligible", "calls", 7), ("excluded", "other", 42)] {
            let row = rows(&raw).iter().find(|row| id(row) == key).unwrap();
            assert_eq!(row["event_name"], name);
            assert_eq!(row["properties"]["units"], units);
        }
        let price = s.price("calls");
        let mut eval = vec![];
        for mut p in [price.clone(), s.price("other")] {
            p["currency"] = json!("USD");
            eval.push(json!({"price":p}));
        }
        let rated=s.ok("/prices/evaluate",json!({"external_customer_id":ALIAS,"timeframe_start":START,"timeframe_end":s.at,"price_evaluations":eval}));
        assert_eq!(rated["data"][0]["price_groups"][0]["quantity"], 7);
        assert_eq!(rated["data"][1]["price_groups"][0]["quantity"], 42);
        let mut fee = fixed(price["item_id"].as_str().unwrap());
        fee["price"]["billed_in_advance"] = json!(false);
        let plan = s.post(
            "/plans",
            json!({"name":"Mixed","currency":"USD","prices":[fee,{"price":price}]}),
        );
        let created = s.post(
            "/subscriptions",
            json!({"external_customer_id":ALIAS,"plan_id":id(&plan),"start_date":START,
        "auto_issuance":false,"auto_collection":true,"net_terms":0}),
        );
        let sub = format!("/subscriptions/{}", id(&created));
        assert_eq!(rows(&s.get(&format!("{sub}/schedule"))).len(), 1);
        assert_eq!(s.usage(&sub), 7);
        s.readback(&raw, &s.search(json!(["eligible", "excluded"])));
        let upcoming = s.get(&format!(
            "/invoices/upcoming?subscription_id={}",
            id(&created)
        ));
        let check_lines = |invoice: &Value| {
            assert_eq!(invoice["currency"], "USD");
            let lines = invoice["line_items"].as_array().unwrap();
            assert_eq!(lines.len(), 2);
            let usage = lines.iter().find(|l| l["name"] == "Requests").unwrap();
            assert_eq!(
                usage["price"]["billable_metric"]["id"],
                price["billable_metric_id"]
            );
            assert_eq!(usage["quantity"], 7);
            assert_eq!(usage["subtotal"], "7.00");
            let platform = lines.iter().find(|l| l["name"] == "Platform").unwrap();
            assert_eq!(platform["quantity"], 1);
            assert_eq!(platform["subtotal"], "31.00");
            assert_eq!(invoice["total"], "33.00");
        };
        check_lines(&upcoming);
        let usd = format!("{c}/credits/balance?currency=USD");
        let debits = format!("{c}/credits/ledger?currency=USD&entry_type=decrement");
        let pools = |s: &Run| {
            assert_eq!(s.get(&usd)["balance"], 0);
            assert_eq!(
                s.get(&format!("{c}/credits/balance?currency=tokens"))["balance"],
                11
            );
            s.readback(&untouched, &s.get(&tokens));
            let ledger = s.get(&debits);
            assert_eq!(rows(&ledger).len(), 1);
            assert_eq!(ledger["data"][0]["amount"], 5);
        };
        pools(s);
        s.advance(END);
        let draft = s.get("/invoices?status=draft")["data"][0].clone();
        assert_eq!(draft["will_auto_issue"], false);
        let path = format!("/invoices/{}/issue", id(&draft));
        s.call("POST", &path, Value::Null, &[], 400);
        s.readback(&draft, &s.get(&format!("/invoices/{}", id(&draft))));
        s.advance(READY);
        assert!(rows(&s.get("/invoices")).is_empty());
        s.checkpoint(branch);
        s.call(
            "POST",
            &format!("{c}/sync_payment_methods_from_gateway"),
            Value::Null,
            &[],
            204,
        );
        let bill = s.ok(&path, Value::Null);
        assert_eq!(bill["status"], "issued");
        check_lines(&bill);

        let bill_path = format!("/invoices/{}", id(&bill));
        for automatic in [true, false] {
            let issued = s.get(&bill_path);
            if !automatic {
                assert_eq!(issued["status"], "issued");
                assert!(issued["payment_failed_at"].is_string());
                assert_eq!(issued["payment_attempts"].as_array().unwrap().len(), 1);
                assert_eq!(issued["payment_attempts"][0]["succeeded"], false);
                assert_eq!(issued["payment_attempts"][0]["amount"], "33.00");
                pools(s);
                let session = s.post(
                    &format!("{c}/portal_sessions"),
                    json!({"expires_in_minutes":5}),
                );
                assert_eq!(session["customer_id"], s.get(&c)["id"]);
                // Stand in for a portal checkout with the public one-off token.
                let pay = format!("{bill_path}/pay");
                let body = json!({"shared_payment_token_id":"single"});
                let headers = [("Idempotency-Key", "checkout")];
                let paid = s.call("POST", &pay, body.clone(), &headers, 200);
                let again = s.call("POST", &pay, body, &headers, 200);
                assert_eq!(again.headers["idempotent-replayed"], "true");
                assert!(paid.body == again.body);
                s.call("POST", &pay, Value::Null, &[], 400);
            }
            s.advance("2026-04-12T00:00:00Z");
            let paid = s.get(&bill_path);
            assert_eq!(paid["status"], "paid");
            check_lines(&paid);
            pools(s);
            // amount_due is the historical charge after balance application.
            assert_eq!(paid["amount_due"], "33.00");
            assert!(paid["paid_at"].is_string() && paid["payment_received_at"].is_string());
            let attempts = paid["payment_attempts"].as_array().unwrap();
            assert_eq!(attempts.len(), if automatic { 1 } else { 2 });
            assert_eq!(
                attempts.iter().filter(|a| a["succeeded"] == true).count(),
                1
            );
            assert_eq!(attempts[0]["amount"], "33.00");
            assert_eq!(attempts[0]["succeeded"], true);
            if automatic {
                s.restore(branch, READY);
                s.ok(&path, Value::Null);
            } else {
                s.readback(&issued["payment_attempts"][0], &attempts[1]);
                assert_ne!(id(&attempts[0]), id(&attempts[1]));
            }
        }
    });
}

// Labels are immutable even across restores. Give each pass a fresh branch.
fn repeat(
    name: &'static str,
    at: &'static str,
    settings: Value,
    scenario: impl Fn(&mut Run, &Path, &str),
) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("run.db");
    let mut s = Run::configured(&db, name, at, settings);
    s.checkpoint("clean");
    let setup = s.trace.0.borrow().clone();
    scenario(&mut s, &db, "first");
    let reference = s.trace.0.replace(setup);
    s.restore("clean", at);
    scenario(&mut s, &db, "second");
    compare(name, &reference, &s.trace.0.borrow()).unwrap();
    audit::finish(name, &reference).unwrap();
}

#[test]
fn t2_timezone_periods_and_stepped_advance() {
    for (name, zone, boundaries, expected) in [
        (
            "T2-utc",
            "UTC",
            ["2026-02-01T00:00:00Z", START, END],
            [0, 1],
        ),
        (
            "T2-pacific",
            "America/Los_Angeles",
            [
                "2026-02-01T08:00:00Z",
                "2026-03-01T08:00:00Z",
                "2026-04-01T07:00:00Z",
            ],
            [1, 0],
        ),
    ] {
        repeat(name, "2026-02-01T10:00:00Z", json!({}), |s, _, branch| {
            s.post("/customers",json!({"external_customer_id":ALIAS,"name":"Boundary","email":"a@example.invalid","timezone":zone}));
            let plan = s.post(
                "/plans",
                json!({"name":"Monthly","currency":"USD","prices":[{"price":s.price("calls")}]}),
            );
            let created = s.post(
                "/subscriptions",
                json!({"external_customer_id":ALIAS,"plan_id":id(&plan),"auto_issuance":true}),
            );
            let sub = format!("/subscriptions/{}", id(&created));
            let intake = "2026-03-01T08:30:00Z";
            s.advance(intake);
            let mut row = event("boundary", 1);
            row["timestamp"] = json!("2026-03-01T07:00:00Z");
            s.report(json!([row]));
            s.checkpoint(branch);
            let finish = "2026-04-02T00:00:00Z";
            s.advance(finish);
            let bills = s.get("/invoices");
            assert_eq!(rows(&bills).len(), 2);
            let check_periods = |s: &Run| {
                for (window, units) in boundaries.windows(2).zip(expected) {
                    let invoice = rows(&bills)
                        .iter()
                        .find(|b| b["service_period_start"] == window[0])
                        .expect("billing month");
                    assert_eq!(invoice["service_period_end"], window[1]);
                    assert_eq!(invoice["line_items"][0]["quantity"], units);
                    assert_eq!(invoice["total"], format!("{units}.00"));
                    assert_eq!(s.usage_between(&sub, window[0], window[1]), units);
                }
            };
            check_periods(s);
            let state = s.c.inspect();
            s.restore(branch, intake);
            for t in [
                "2026-03-02T00:00:00Z",
                END,
                READY,
                "2026-04-01T19:00:01Z",
                finish,
            ] {
                s.advance(t);
            }
            s.readback(&bills, &s.get("/invoices"));
            check_periods(s);
            assert_eq!(s.c.inspect(), state);
        });
    }
}

#[test]
fn t3_preview_stage_and_branch() {
    repeat("T3", START, json!({}), |s, _, branch| {
        s.customer("advance");
        let item = s.post("/items", json!({"name":"Fee"}));
        let plan = s.post(
            "/plans",
            json!({"name":"Advance","currency":"USD","prices":[fixed(id(&item))]}),
        );
        let body = json!({"external_customer_id":ALIAS,"plan_id":id(&plan)});
        let changed = ("Include-Changed-Resources", "true");
        let before = s.c.inspect();
        let preview = s.call(
            "POST",
            "/subscriptions",
            body.clone(),
            &[changed, ("Dry-Run", "true")],
            201,
        );
        assert_eq!(preview.headers["orb-dry-run"], "true");
        assert_eq!(s.c.inspect(), before);
        let pending = "/subscription_changes?external_customer_id=shared&status=pending";
        assert!(rows(&s.get(pending)).is_empty());
        assert!(rows(&s.get("/subscriptions")).is_empty());
        assert!(rows(&s.get("/invoices")).is_empty());
        let stage = s
            .call(
                "POST",
                "/subscriptions",
                body,
                &[changed, ("Create-Pending-Subscription-Change", "true")],
                201,
            )
            .body;
        let change = format!(
            "/subscription_changes/{}",
            id(&stage["pending_subscription_change"])
        );
        let terms = format!("/subscriptions/{}", id(&stage));
        for v in [&preview.body, &stage] {
            let invoice = &v["changed_resources"]["created_invoices"][0];
            assert_eq!(invoice["total"], "31.00");
            assert_eq!(invoice["line_items"][0]["amount"], "31.00");
        }
        let detail = s.get(&change);
        assert_eq!(detail["status"], "pending");
        assert_eq!(detail["expiration_time"], "2026-03-02T00:00:00Z");
        s.readback(&stage, &detail["subscription"]);
        s.call("GET", &terms, Value::Null, &[], 404);
        let conflict = s.call("PUT", &terms, json!({"net_terms":1}), &[], 404);
        // The pin requires blocking the edit but does not settle this error.
        assert_eq!(
            conflict.body,
            json!({"status":404, "title":"Subscription not found",
            "detail":"Subscription not found",
            "type":"https://docs.withorb.com/reference/error-responses#404-resource-not-found"})
        );
        s.readback(&detail, &s.get(&change));
        let listed = s.get(pending);
        assert_eq!(rows(&listed).len(), 1);
        assert_eq!(listed["data"][0]["id"], detail["id"]);
        assert!(rows(&s.get("/subscriptions")).is_empty());
        assert!(rows(&s.get("/invoices")).is_empty());
        s.checkpoint(branch);
        let apply = format!("{change}/apply");
        for action in ["cancel", "expire", "apply"] {
            s.restore(branch, START);
            match action {
                "cancel" => {
                    s.ok(&format!("{change}/cancel"), Value::Null);
                }
                "expire" => {
                    s.advance("2026-03-01T23:59:59Z");
                    assert_eq!(s.get(&change)["status"], "pending");
                    s.advance("2026-03-02T00:00:00Z");
                }
                _ => {
                    s.ok(&apply, json!({}));
                }
            }
            s.call("POST", &apply, json!({}), &[], 400);
            assert!(rows(&s.get(pending)).is_empty());
            let live = s.get("/subscriptions");
            if action == "apply" {
                assert_eq!(s.get(&change)["status"], "applied");
                assert_eq!(rows(&live).len(), 1);
                assert_eq!(live["data"][0]["id"], stage["id"]);
                assert_eq!(s.get(&terms)["id"], stage["id"]);
                assert_eq!(s.invoice()["total"], "31.00");
            } else {
                assert!(rows(&live).is_empty());
                assert_eq!(s.get(&change)["status"], "cancelled");
                s.call("GET", &terms, Value::Null, &[], 404);
                assert!(rows(&s.get("/invoices")).is_empty());
            }
        }
    });
}

#[test]
fn t4_discount_before_minimum_before_prepaid() {
    repeat("T4", START, json!({}), |s, _, branch| {
        let c = s.customer("minimum");
        grant(s, &c, "USD", 12);
        let mut metered = s.price("calls");
        metered["unit_config"]["unit_amount"] = json!("0.10");
        let item = metered["item_id"].clone();
        s.checkpoint(branch);
        for only_fixed in [false, true] {
            let price = if only_fixed {
                fixed(item.as_str().unwrap())
            } else {
                json!({"price":metered})
            };
            let plan=s.post("/plans",json!({"name":"Minimum","currency":"USD","prices":[price],
                "adjustments":[{"adjustment":{"adjustment_type":"minimum","minimum_amount":"50","currency":"USD","item_id":item,"applies_to_all":true}},
                {"adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.1,"applies_to_all":true}}]}));
            s.post(
                "/subscriptions",
                json!({"external_customer_id":ALIAS,"plan_id":id(&plan),"auto_issuance":true}),
            );
            if !only_fixed {
                s.report(json!([event("usage", 200)]));
                s.advance(READY);
            }
            let bill = s.invoice();
            let line = &bill["line_items"][0];
            assert_eq!(bill["currency"], "USD");
            let balance = s.get(&format!("{c}/credits/balance?currency=USD"));
            let ledger = s.get(&format!(
                "{c}/credits/ledger?currency=USD&entry_type=decrement"
            ));
            assert_eq!(
                line["adjustments"][0]["adjustment_type"],
                "percentage_discount"
            );
            if only_fixed {
                assert!(bill["minimum"].is_null());
                assert_eq!(line["adjustments"].as_array().unwrap().len(), 1);
                assert_eq!(line["subtotal"], "31.00");
                assert_eq!(line["adjustments"][0]["amount"], "-3.10");
                assert_eq!(bill["total"], "27.90");
                assert_eq!(bill["amount_due"], "27.90");
                assert_eq!(balance["balance"], 12);
                assert!(rows(&ledger).is_empty());
            } else {
                assert_eq!(line["quantity"], 200);
                assert_eq!(line["subtotal"], "20.00");
                assert_eq!(line["adjustments"][0]["amount"], "-2.00");
                let decimal = |v: &Value| {
                    v.as_str()
                        .unwrap()
                        .parse::<rust_decimal::Decimal>()
                        .unwrap()
                };
                let discounted =
                    decimal(&line["subtotal"]) + decimal(&line["adjustments"][0]["amount"]);
                assert_eq!(discounted.to_string(), "18.00");
                assert_eq!(line["adjustments"][1]["adjustment_type"], "minimum");
                assert_eq!(line["adjustments"][1]["amount"], "32.00");
                assert_eq!(line["adjusted_subtotal"], "50.00");
                assert_eq!(line["credits_applied"], "12.00");
                assert_eq!(bill["total"], "38.00");
                assert_eq!(bill["amount_due"], "38.00");
                assert_eq!(balance["balance"], 0);
                assert_eq!(rows(&ledger).len(), 1);
                assert_eq!(ledger["data"][0]["amount"], 12);
                s.restore(branch, START);
            }
        }
    });
}
