//! Compare both release bills across transports and execution modes, then
//! interrupt the mixed-input credit bill during out-of-order publication.
use super::{
    delivery::{advance, effective, letters},
    receiver::Recorder,
    *,
};

const START: &str = "2026-03-01T00:00:00Z";
const READY: &str = "2026-04-01T12:00:01Z";
const URL: &str = "https://matrix.example.invalid/receiver";
const DROP: &str = "customer.credit_balance_dropped";
const ISSUE: &str = "invoice.issued";

#[derive(Clone, Copy, Debug, PartialEq)]
enum Source {
    Http,
    Jsonl,
    Csv,
}

struct Case {
    store: Store,
    source: Source,
    queued: bool,
    customer: String,
    usage: String,
}

fn create(s: &Store, path: &str, body: Value) -> Value {
    let reply = s.post(path, body);
    assert_eq!(reply.status, 201, "{path}");
    reply.body
}

fn get(s: &Store, path: &str) -> Value {
    let reply = s.c.twin.get(path);
    assert_eq!(reply.status, 200, "{path}");
    reply.body
}

fn drain(s: &Store) {
    s.c.ok(json!({"op":"drain","limit":200}));
}

// Other domain events may go to the fixture's unsigned receiver.
fn signed_attempts(trace: &Value) -> Vec<&Value> {
    trace["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["endpoint_id"].is_string())
        .collect()
}

impl Case {
    fn open(db: &Path, workers: Option<usize>, event: &str) -> Store {
        let mut provider = fixture();
        provider["csv_types"] = json!({"units":"number"});
        let mut command = init(provider, false);
        if event == ISSUE {
            command["settings"]["providers"]["invoices"] =
                json!({"tax_fraction":"0.08","buffer_seconds":0});
        }
        if let Some(n) = workers {
            command["settings"]["execution"] = json!({"mode":"queued","workers":n});
        }
        Store::configured(Client::launch(Some(db), scope()), command)
    }

    fn new(db: &Path, source: Source, workers: Option<usize>, event: &str) -> Self {
        let s = Self::open(db, workers, event);
        let owner = create(
            &s,
            "/customers",
            json!({"name":"Calls","external_customer_id":"shared",
            "email":"a@example.invalid","currency":"USD"}),
        );
        let customer = format!("/customers/{}", owner["id"].as_str().unwrap());
        let item = create(&s, "/items", json!({"name":"Calls"}));
        let metric = create(
            &s,
            "/metrics",
            json!({"name":"Calls","item_id":item["id"],"status":"active",
            "description":null,"sql":"SELECT SUM(units) FROM events WHERE event_name = 'calls'"}),
        );
        let mut price = if event == DROP {
            create(
                &s,
                &format!("{customer}/credits/ledger_entry"),
                json!({"entry_type":"increment","currency":"credits","amount":100}),
            );
            json!({"currency":"credits","model_type":"unit","unit_config":{"unit_amount":"2"},"conversion_rate":0.25})
        } else {
            json!({"model_type":"tiered","tiered_config":{"tiers":[
                {"first_unit":0,"last_unit":10000,"unit_amount":"0.001"},
                {"first_unit":10000,"last_unit":100000,"unit_amount":"0.0008"},
                {"first_unit":100000,"last_unit":null,"unit_amount":"0.0005"}]}})
        };
        price["name"] = json!("Calls");
        price["cadence"] = json!("monthly");
        price["item_id"] = item["id"].clone();
        price["billable_metric_id"] = metric["id"].clone();
        let plan = create(
            &s,
            "/plans",
            json!({"name":"Metered","currency":"USD","prices":[{"price":price}]}),
        );
        let sub = create(
            &s,
            "/subscriptions",
            json!({"external_customer_id":"shared","plan_id":plan["id"],
            "start_date":START,"auto_issuance":event == DROP}),
        );
        let usage = format!("/subscriptions/{}/usage", sub["id"].as_str().unwrap());
        advance(&s, "2026-03-01T00:00:01Z");
        Self {
            store: s,
            source,
            queued: workers.is_some(),
            customer,
            usage,
        }
    }

    fn quantity(&self) -> u64 {
        get(&self.store, &self.usage)["data"][0]["usage"][0]["quantity"]
            .as_u64()
            .unwrap()
    }

    // Let both tiered inputs become eligible together, regardless of which
    // transport accepted them. A paused drain may still process S3 objects.
    fn publish(&self, reports: &[(&str, u64)]) {
        let s = &self.store;
        let before = self.quantity();
        if self.queued {
            s.c.ok(json!({"op":"pause","stage":"metering"}));
        }
        for &(key, units) in reports {
            self.report(key, units);
        }
        if self.queued {
            assert_eq!(self.quantity(), before);
            s.c.ok(json!({"op":"resume","stage":"metering"}));
        }
        drain(s);
    }

    fn report(&self, key: &str, units: u64) {
        let s = &self.store;
        let row = json!({"idempotency_key":key,"event_name":"calls","timestamp":START,
            "external_customer_id":"shared","properties":{"units":units}});
        match self.source {
            Source::Http => {
                let r = s.post("/ingest", json!({"events":[row]}));
                assert_eq!(r.status, 200);
                assert_eq!(r.body["validation_failed"], json!([]));
            }
            Source::Csv | Source::Jsonl => {
                let before = s.search(json!([key]));
                if self.source == Source::Csv {
                    s.put(&format!("{key}.csv"), &format!(
                        "id,action,external_customer_id,timestamp,units\r\n{key},calls,shared,{START},{units}\r\n"));
                } else {
                    s.put(&format!("{key}.jsonl"), &row.to_string());
                }
                // Object admission precedes report acceptance, even inline.
                s.counts(1, 0);
                assert_eq!(s.search(json!([key])), before);
                drain(s);
                s.counts(0, 0);
            }
        }
        let hits = s.search(json!([key]));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["id"], key);
        assert_eq!(hits[0]["properties"], row["properties"]);
    }

    fn invoice(&self) -> Value {
        let bills = get(&self.store, "/invoices");
        assert_eq!(bills["data"].as_array().unwrap().len(), 1);
        bills["data"][0].clone()
    }
}

// Job scheduling shares the resource ID sequence. Join IDs within a case,
// then compare business fields and the actual typed reports across cases.
fn matrix(event: &str, run: fn(&Case, &Recorder, &str) -> (Value, Value)) {
    let mut reference = None;
    for workers in [None, Some(1), Some(4)] {
        for source in [Source::Http, Source::Jsonl, Source::Csv] {
            let mode = workers.map_or("inline".to_owned(), |n| format!("queued-{n}"));
            let label = format!("{event}/{mode}/{source:?}");
            let dir = tempfile::tempdir().unwrap();
            let db = dir.path().join("matrix.db");
            let case = Case::new(&db, source, workers, event);
            let s = &case.store;
            let endpoint = create(
                s,
                "/webhook_endpoints",
                json!({"url":URL,"enabled_event_types":[event],"payload_style":"expanded"}),
            );
            let receiver = Recorder::attach(&s.c, URL, [500, 204]);
            let (payload, billing) = run(&case, &receiver, endpoint["secret"].as_str().unwrap());
            receiver.empty();
            assert!(letters(s, &db).is_empty());
            let trace = s.c.inspect();
            assert_eq!(payload["type"], event);
            assert!(payload["id"].is_string());
            assert_eq!(
                trace["outbox"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|e| e["id"] == payload["id"])
                    .count(),
                1
            );
            assert!(
                !trace["pending"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|j| j["endpoint_id"] == endpoint["id"])
            );
            let attempts = signed_attempts(&trace);
            assert_eq!(attempts.len(), 2);
            for (i, status) in [500, 204].into_iter().enumerate() {
                assert_eq!(attempts[i]["number"], i + 1);
                assert_eq!(attempts[i]["status"], status);
                assert_eq!(attempts[i]["endpoint_id"], endpoint["id"]);
                assert_eq!(attempts[i]["id"], payload["id"]);
            }
            let reports = effective(&db);
            if let Some(n) = workers {
                assert_eq!(s.c.ok(json!({"op":"workers"}))["capacity"], n);
                assert_eq!(trace["queue"]["exhausted"], json!([]));
                assert_eq!(
                    trace["outbox"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter(|e| e["event_type"] == event)
                        .count(),
                    1
                );
                let meters: Vec<_> = trace["executed"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|j| j["stage"] == "metering")
                    .collect();
                assert_eq!(meters.len(), reports.len());
                for job in meters {
                    assert_eq!(
                        job["cause"],
                        if source == Source::Http { "http" } else { "s3" }
                    );
                }
            } else {
                assert!(trace.get("queue").is_none());
            }
            let result = json!({"reports":reports,"billing":billing,
                "attempts":attempts.iter().map(|a|json!([a["at"],a["number"],a["status"]])).collect::<Vec<_>>()});
            if let Some(expected) = &reference {
                strict::compare(&label, 1, trace["now"].as_str().unwrap(), expected, &result)
                    .unwrap();
            } else {
                reference = Some(result.clone());
            }
            eprintln!("{label} {result}");
        }
    }
}

#[test]
fn tiered_settlement() {
    matrix(ISSUE, |case, receiver, secret| {
        let s = &case.store;
        case.publish(&[("a", 90000), ("a", 90000), ("b", 60000)]);
        assert_eq!(case.quantity(), 150000);
        advance(s, READY);
        let drafts = get(s, "/invoices?status=draft");
        assert_eq!(drafts["data"].as_array().unwrap().len(), 1);
        let draft = &drafts["data"][0];
        assert_eq!(draft["status"], "draft");
        let account = format!("{}/balance_transactions", case.customer);
        assert_eq!(
            s.post(&account, json!({"type":"increment","amount":"115.56"}))
                .status,
            200
        );
        let issue = format!("/invoices/{}/issue", draft["id"].as_str().unwrap());
        let r = s.c.twin.call(
            &issue,
            Options {
                method: "POST",
                ..Default::default()
            },
        );
        assert_eq!(r.status, 200);
        let bill = r.body;
        assert_eq!(bill["currency"], "USD");
        assert_eq!(bill["status"], "paid");
        assert_eq!(bill["subtotal"], "107.00");
        let line = &bill["line_items"][0];
        assert_eq!(line["quantity"], 150000);
        assert_eq!(line["tax_amounts"][0]["amount"], "8.56");
        assert_eq!(bill["total"], "115.56");
        assert_eq!(bill["amount_due"], "0.00");
        let tx = get(s, &account);
        let debits: Vec<_> = tx["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["type"] == "decrement")
            .collect();
        assert_eq!(debits.len(), 1);
        assert_eq!(debits[0]["amount"], "115.56");
        assert_eq!(debits[0]["invoice"]["id"], bill["id"]);
        drain(s);
        let payload = retry(s, receiver, secret, "2026-04-01T12:00:06Z");
        assert_eq!(payload["invoice"]["id"], bill["id"]);
        assert_eq!(payload["invoice"]["total"], bill["total"]);
        assert_eq!(get(s, &account), tx);
        assert_eq!(get(s, &case.customer)["balance"], "0.00");
        assert!(case.invoice() == bill);
        let tiers: Vec<_> = line["sub_line_items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| json!([t["quantity"], t["amount"]]))
            .collect();
        (
            payload,
            json!({"tiers":tiers,"debit":debits[0]["amount"],
            "tax":line["tax_amounts"][0]["amount"],"total":bill["total"],"due":bill["amount_due"]}),
        )
    });
}

fn retry(s: &Store, receiver: &Recorder, secret: &str, due: &str) -> Value {
    let first = receiver.next();
    let payload = first.checked(secret);
    receiver.empty();
    assert_eq!(s.c.ok(json!({"op":"drain","limit":200}))["next_due"], due);
    advance(s, due);
    let second = receiver.next();
    assert!(second.checked(secret) == payload);
    assert!(first.raw == second.raw && first.signature != second.signature);
    let start: orb_twin::runtime::Instant = first.timestamp.parse().unwrap();
    let end: orb_twin::runtime::Instant = second.timestamp.parse().unwrap();
    assert_eq!(end, due.parse::<orb_twin::runtime::Instant>().unwrap());
    assert_eq!(end - start, chrono::TimeDelta::seconds(5));
    receiver.empty();
    payload
}

fn balance_alert(s: &Store) -> Value {
    create(
        s,
        "/alerts/external_customer_id/shared",
        json!({"type":"credit_balance_dropped","currency":"credits","thresholds":[{"value":20}]}),
    )
}

#[test]
fn credit_threshold_and_overage() {
    matrix(DROP, |case, receiver, secret| {
        let s = &case.store;
        let alert = balance_alert(s);
        let rule = format!("/alerts/{}", alert["id"].as_str().unwrap());
        let balance = || {
            get(
                s,
                &format!("{}/credits/balance?currency=credits", case.customer),
            )["balance"]
                .clone()
        };
        let debits = || {
            get(
                s,
                &format!(
                    "{}/credits/ledger?currency=credits&entry_type=decrement",
                    case.customer
                ),
            )["data"]
                .clone()
        };
        let mut balances = vec![balance()];
        assert_eq!(balances[0], 100);
        let mut crossing = None;
        for (key, n, quantity, left) in [
            ("first", 40, 40, 20),
            ("cross", 5, 45, 10),
            ("cross", 5, 45, 10),
            ("overage", 15, 60, 0),
        ] {
            case.publish(&[(key, n)]);
            balances.push(balance());
            assert_eq!(balances.last().unwrap(), left);
            assert_eq!(case.quantity(), quantity);
            assert_eq!(
                get(s, &rule)["balance_alert_status"][0]["in_alert"],
                left < 20
            );
            if left == 20 {
                receiver.empty();
            }
            if key == "cross" {
                assert_eq!(signed_attempts(&s.c.inspect()).len(), 1);
                let ledger = debits();
                if let Some(before) = &crossing {
                    assert_eq!(before, &ledger);
                }
                crossing = Some(ledger);
            }
        }
        let posted = debits();
        assert_eq!(posted.as_array().unwrap().len(), 1);
        assert_eq!(posted[0]["amount"], 100);
        // Retry only after both the duplicate and the subsequent overage.
        let payload = retry(s, receiver, secret, "2026-03-01T00:00:06Z");
        let props = &payload["properties"];
        assert_eq!(props["alert_configuration"]["id"], alert["id"]);
        assert_eq!(props["pricing_unit"]["id"], "credits");
        assert_eq!(props["balance_threshold"], "20");
        assert_eq!(payload["customer"]["external_customer_id"], "shared");
        assert_eq!(debits(), posted);
        advance(s, READY);
        let bill = case.invoice();
        assert_eq!(bill["currency"], "USD");
        assert_eq!(bill["status"], "issued");
        let line = &bill["line_items"][0];
        assert_eq!(line["quantity"], 60);
        assert_eq!(line["adjusted_subtotal"], "120.00");
        assert_eq!(line["credits_applied"], "100.00");
        assert_eq!(line["amount"], "5.00");
        assert_eq!(bill["amount_due"], "5.00");
        assert_eq!(balance(), 0);
        let billing = json!({"balances":balances,"threshold":props["balance_threshold"],
            "debit":posted[0]["amount"],"credits_applied":line["credits_applied"],"due":bill["amount_due"]});
        (payload, billing)
    });
}

#[test]
fn out_of_order_posting_restarts_and_restores_before_signed_retry() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("interrupted.db");
    let mut case = Case::new(&db, Source::Http, Some(4), DROP);
    let balance = format!("{}/credits/balance?currency=credits", case.customer);
    let ledger = format!(
        "{}/credits/ledger?currency=credits&entry_type=decrement",
        case.customer
    );
    let alert = balance_alert(&case.store);
    let endpoint = create(
        &case.store,
        "/webhook_endpoints",
        json!({"url":URL,"enabled_event_types":[DROP],"payload_style":"expanded"}),
    );
    let c = &case.store.c;
    c.ok(json!({"op":"pause","stage":"webhook"}));
    c.ok(json!({"op":"delay","stage":"metering","seconds":2}));
    case.report("first", 40);
    c.ok(json!({"op":"delay","stage":"metering","seconds":0}));
    // Publish the last two reports first. A repeated key crosses transports.
    case.source = Source::Jsonl;
    case.report("cross", 5);
    case.source = Source::Http;
    case.report("cross", 5);
    case.source = Source::Csv;
    case.report("overage", 15);
    let s = &case.store;
    assert_eq!(case.quantity(), 20);
    assert_eq!(get(s, &balance)["balance"], 60);
    let before = get(s, &ledger);
    c.ok(json!({"op":"arrange","operation":"stage","stage":"ledger","outcomes":["timeout"]}));
    advance(s, "2026-03-01T00:00:03Z");
    assert_eq!(case.quantity(), 60);
    assert_eq!(get(s, &ledger), before);
    let pending = c.inspect();
    let failed = pending["pending"]
        .as_array()
        .unwrap()
        .iter()
        .find(|j| j["stage"] == "ledger" && j["attempt"] == 2)
        .unwrap();
    assert_eq!(failed["input_revision"], 1);
    assert_eq!(failed["usage_revision"], 3);
    assert_eq!(failed["due"], "2026-03-01T00:00:04Z");

    drop(case.store);
    case.store = Case::open(&db, Some(1), DROP);
    let s = &case.store;
    assert_eq!(s.c.inspect(), pending);
    s.c.ok(json!({"op":"checkpoint","label":"posting"}));
    let finish = || {
        advance(s, "2026-03-01T00:00:04Z");
        assert_eq!(get(s, &balance)["balance"], 0);
        let entries = get(s, &ledger);
        assert_eq!(entries["data"].as_array().unwrap().len(), 1);
        assert_eq!(entries["data"][0]["amount"], 100);
        let trace = s.c.inspect();
        assert_eq!(
            trace["outbox"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|e| e["event_type"] == DROP)
                .count(),
            1
        );
        assert!(signed_attempts(&trace).is_empty());
        (entries, trace)
    };
    let (posted, trace) = finish();
    // Restore before releasing the signed send. A receiver cannot roll back
    // external effects that it already observed.
    s.c.ok(json!({"op":"restore","label":"posting"}));
    assert_eq!(s.c.inspect(), pending);
    assert_eq!(get(s, &ledger), before);
    assert_eq!(finish(), (posted.clone(), trace));
    let receiver = Recorder::attach(&s.c, URL, [500, 204]);
    s.c.ok(json!({"op":"resume","stage":"webhook"}));
    drain(s);
    let payload = retry(
        s,
        &receiver,
        endpoint["secret"].as_str().unwrap(),
        "2026-03-01T00:00:09Z",
    );
    assert_eq!(
        payload["properties"]["alert_configuration"]["id"],
        alert["id"]
    );
    assert_eq!(signed_attempts(&s.c.inspect()).len(), 2);
    assert_eq!(get(s, &ledger), posted);
    assert_eq!(effective(&db).len(), 3);
    assert!(letters(s, &db).is_empty());
    advance(s, READY);
    let invoice = case.invoice();
    assert_eq!(invoice["status"], "issued");
    assert_eq!(invoice["amount_due"], "5.00");
    assert_eq!(invoice["line_items"][0]["credits_applied"], "100.00");
}
