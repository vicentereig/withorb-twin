use super::*;

// This test exercises the service process and its signed delivery transport.
// Abort the real SQLite commit after calculating the correction.
#[test]
fn t5_backdated_advance_refund_dry_run_rollback_commit_and_delivery_retry() {
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("refund.db");
    let client = control::Client::start(
        Some(&db),
        json!({"run":"checkout","account":"synthetic","mode":"test"}),
    );
    let post = |p: &str, b: Value, h: &[(&str, &str)], code: u16| {
        let r = client.twin.call(
            p,
            common::Options {
                method: "POST",
                body: Some(b),
                headers: h,
                ..Default::default()
            },
        );
        assert_eq!(r.status, code, "{p}: {r:?}");
        r.body
    };
    let get = |p: &str| {
        let r = client.twin.get(p);
        assert_eq!(r.status, 200);
        r.body
    };
    let c = post(
        "/customers",
        json!({"name":"Synthetic","email":"a@example.invalid","currency":"USD"}),
        &[],
        201,
    );
    let account = format!("/customers/{}", id(&c));
    let item = post("/items", json!({"name":"Seat"}), &[], 201);
    let plan = post(
        "/plans",
        json!({"name":"Plan","currency":"USD","prices":[{"price":{"name":"Seat","item_id":id(&item),"cadence":"monthly","model_type":"unit","unit_config":{"unit_amount":"31"},"fixed_price_quantity":1,"billed_in_advance":true}}]}),
        &[],
        201,
    );
    let sub = post(
        "/subscriptions",
        json!({"customer_id":id(&c),"plan_id":id(&plan),"auto_issuance":true}),
        &[],
        201,
    );
    let p = path(&get("/invoices")["data"][0]);
    let paid = post(
        &format!("{p}/mark_paid"),
        json!({"payment_received_date":"2026-03-01"}),
        &[],
        200,
    );
    assert_eq!(paid["total"], "31.00");
    client.ok(json!({"op":"advance","to":"2026-03-15T00:00:00Z"}));
    let url = "https://synthetic.example.invalid/refunds";
    let endpoint = post(
        "/webhook_endpoints",
        json!({"url":url,"enabled_event_types":["credit_note.issued"]}),
        &[],
        201,
    );
    let receiver = receiver::Recorder::attach(&client, url, [500, 204]);
    let cancel = format!("/subscriptions/{}/cancel", id(&sub));
    let body = json!({"cancel_option":"requested_date","cancellation_date":"2026-03-11","allow_invoice_credit_or_void":true});
    let preview = ("Include-Changed-Resources", "true");
    let before = client.inspect();
    let dry = post(&cancel, body.clone(), &[preview, ("Dry-Run", "true")], 200);
    assert_eq!(
        dry["changed_resources"]["created_credit_notes"][0]["total"],
        "21.00"
    );
    assert_eq!(client.inspect(), before);
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch("CREATE TRIGGER stop_commit BEFORE UPDATE ON twin_v1 BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;").unwrap();
    let keyed = [preview, ("Idempotency-Key", "cancel")];
    post(&cancel, body.clone(), &keyed, 500);
    sql.execute_batch("DROP TRIGGER stop_commit").unwrap();
    assert_eq!(client.inspect(), before);
    assert_eq!(get(&p), paid);
    assert_eq!(get(&account)["balance"], "0.00");
    let committed = post(&cancel, body.clone(), &keyed, 200);
    let mut projected = dry["changed_resources"]["created_credit_notes"][0].clone();
    for field in ["id", "credit_note_number"] {
        projected[field] = json!(
            projected[field]
                .as_str()
                .unwrap()
                .strip_prefix("preview_")
                .unwrap()
        );
    }
    for line in projected["line_items"].as_array_mut().unwrap() {
        line["id"] = json!(id(line).strip_prefix("preview_").unwrap());
    }
    assert_eq!(
        committed["changed_resources"]["created_credit_notes"],
        json!([projected])
    );
    assert_eq!(post(&cancel, body, &keyed, 200), committed);
    client.ok(json!({"op":"drain","limit":1000}));
    let first = receiver.next();
    let secret = endpoint["secret"].as_str().unwrap();
    assert_eq!(first.checked(secret)["credit_note"]["total"], "21.00");
    client.ok(json!({"op":"advance","to":"2026-03-15T00:00:05Z"}));
    let second = receiver.next();
    assert_eq!(first.raw, second.raw);
    assert_ne!(first.signature, second.signature);
    second.checked(secret);
    receiver.empty();
    let final_bill = get(&p);
    for f in [
        "paid_at",
        "invoice_pdf",
        "payment_received_at",
        "amount_due",
        "total",
        "line_items",
    ] {
        assert_eq!(final_bill[f], paid[f]);
    }
    assert_eq!(get(&account)["balance"], "21.00");
    assert_eq!(
        get(&format!("{account}/balance_transactions"))["data"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(get("/credit_notes")["data"].as_array().unwrap().len(), 1);
}

fn price(s: &Server) -> Value {
    let it = s.post("/items", json!({"name":"Unit"}));
    let m=s.post("/metrics",json!({"name":"Calls","description":null,"item_id":id(&it),"sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}));
    json!({"name":"Usage","item_id":id(&it),"billable_metric_id":id(&m),"cadence":"monthly","model_type":"unit","unit_config":{"unit_amount":"1"}})
}
fn subscribe(s: &Server, prices: Value) -> Value {
    let plan = s.post(
        "/plans",
        json!({"name":"Plan","currency":"USD","prices":prices}),
    );
    s.post("/subscriptions",json!({"external_customer_id":"a","plan_id":id(&plan),"auto_issuance":true,"auto_collection":false}))
}
fn event(key: &str, n: u64) -> Value {
    json!({"event_name":"calls","timestamp":"2026-03-01T00:00:00Z","external_customer_id":"a","idempotency_key":key,"properties":{"units":n,"editor":"first"}})
}
fn ingest(s: &Server, n: u64) {
    assert_eq!(
        ok(s, "/ingest", json!({"events":[event("original",n)]}))["validation_failed"],
        json!([])
    );
}
fn grant(s: &Server, c: &str, n: u64) {
    s.entry(
        c,
        json!({"entry_type":"increment","currency":"USD","amount":n}),
    );
}
const AFTER: &str = "2026-04-02T00:00:00Z";

#[test]
fn t6_open_and_issued_backfill_reflection_and_revert() {
    for issued in [false, true] {
        let s = Server::open(None);
        let c = s.customer("a");
        grant(&s, &c, 10);
        let sub = subscribe(&s, json!([{"price":price(&s)}]));
        ingest(&s, 7);
        advance(
            &s,
            if issued {
                AFTER
            } else {
                "2026-03-03T00:00:00Z"
            },
        );
        let start = "2026-03-01T00:00:00Z";
        let end = "2026-03-02T00:00:00Z";
        let usage = format!(
            "/subscriptions/{}/usage?timeframe_start={start}&timeframe_end={end}",
            id(&sub)
        );
        let upcoming = format!("/invoices/upcoming?subscription_id={}", id(&sub));
        let original = if issued {
            s.get("/invoices")["data"][0].clone()
        } else {
            s.get(&upcoming)
        };
        assert_eq!(original["line_items"][0]["credits_applied"], "7.00");
        let bf = ok(
            &s,
            "/events/backfills",
            json!({"timeframe_start":start,"timeframe_end":end,"external_customer_id":"a"}),
        );
        ok(
            &s,
            &format!("/ingest?backfill_id={}", id(&bf)),
            json!({"events":[event("replacement",9)]}),
        );
        for (action, n, key) in [
            ("", 7, "original"),
            ("close", 9, "replacement"),
            ("revert", 7, "original"),
        ] {
            if !action.is_empty() {
                ok(
                    &s,
                    &format!("/events/backfills/{}/{action}", id(&bf)),
                    Value::Null,
                );
                s.control(json!({"op":"drain","limit":1000}));
            }
            let search = ok(
                &s,
                "/events/search",
                json!({"event_ids":["original","replacement"],"timeframe_start":start,"timeframe_end":end}),
            );
            let rows = search["data"].as_array().unwrap();
            assert_eq!(rows.len(), if action.is_empty() { 1 } else { 2 });
            for row in rows {
                assert_eq!(row["deprecated"], row["id"] != key);
            }
            assert_eq!(s.get(&usage)["data"][0]["usage"][0]["quantity"], n);
            assert_eq!(
                s.get(&format!("{c}/credits/balance?currency=USD"))["balance"],
                10 - n
            );
            if issued {
                assert_eq!(s.get(&path(&original)), original);
            } else {
                assert_eq!(
                    s.get(&upcoming)["line_items"][0]["credits_applied"],
                    format!("{n}.00")
                );
            }
        }
    }
}

#[test]
fn top_up_release_on_public_payment_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("topup.db");
    let s = Server::configured(Some(&db), config(json!(["declined", "succeeded"])));
    let c = stripe(&s);
    s.entry(&c, json!({"entry_type":"increment","amount":6}));
    s.post(
        &format!("{c}/credits/top_ups"),
        json!({"currency":"credits","amount":"10","threshold":"5","per_unit_cost_basis":"0.20",
    "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":true}}),
    );
    let spend = || s.entry(&c, json!({"entry_type":"decrement","amount":1}));
    spend();
    assert_eq!(s.balance(&c)["balance"], 5);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
    let p = path(&s.get("/invoices")["data"][0]);
    let declined = s.get(&p);
    assert_eq!(declined["status"], "issued");
    assert_eq!(declined["amount_due"], "2.00");
    assert_eq!(declined["payment_attempts"][0]["succeeded"], false);
    assert_eq!(
        declined["auto_collection"]["next_attempt_at"],
        "2026-03-02T00:00:00Z"
    );
    spend();
    let pending = s.balance(&c);
    assert_eq!(pending["balance"], 4);
    assert_eq!(pending["pending_payment_balance"], 10);
    let docs = s.get("/invoices");
    assert_eq!(docs["data"], json!([declined]));
    assert_eq!(s.get(&p), declined);
    let pay = format!("{p}/pay");
    // Fail the SQLite write after the simulated gateway accepted payment.
    // No application, released credits, callback or replay entry may survive.
    let before = s.runtime().read(|st| Ok(json!(st))).unwrap();
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch("CREATE TRIGGER stop_commit BEFORE UPDATE ON twin_v1 BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;").unwrap();
    let keyed = |status| {
        s.call(
            "POST",
            &pay,
            Value::Null,
            &[("Idempotency-Key", "topup")],
            status,
        )
    };
    let aborted = keyed(500);
    sql.execute_batch("DROP TRIGGER stop_commit").unwrap();
    assert_eq!(aborted.headers["transient-error"], "true");
    assert_eq!(
        aborted.body["type"],
        "https://docs.withorb.com/reference/error-responses#500-internal-server-error"
    );
    assert_eq!(s.runtime().read(|st| Ok(json!(st))).unwrap(), before);
    assert_eq!(s.get(&p), declined);
    assert_eq!(s.balance(&c), pending);
    let committed = keyed(200);
    assert!(!committed.headers.contains_key("idempotent-replayed"));
    let paid = committed.body;
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["payment_attempts"][0]["succeeded"], true);
    assert!(paid["auto_collection"]["next_attempt_at"].is_null());
    assert_eq!(s.get(&p), paid);
    let released = s.balance(&c);
    assert_eq!(released["balance"], 14);
    assert_eq!(released["pending_payment_balance"], 0);
    let replay = keyed(200);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, paid);
    assert_eq!(s.get(&p), paid);
    assert_eq!(s.balance(&c), released);
    rejected(&s, &pay, Value::Null, &paid);
    assert_eq!(s.balance(&c), released);
    advance(&s, "2026-03-12T00:00:00Z");
    assert_eq!(s.get(&p), paid);
    assert_eq!(s.get("/invoices")["data"], json!([paid]));
    assert_eq!(dispatches(&s, Kind::Charge), 2);
    assert_eq!(s.balance(&c)["balance"], 14);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    assert_eq!(s.get(&p)["payment_attempts"].as_array().unwrap().len(), 2);
}

#[test]
fn prepaid_then_tax_then_cash_and_void_once() {
    let s = Server::configured(None, tax());
    let c = s.customer("a");
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"}}),
    );
    grant(&s, &c, 30);
    s.cash(&c, "increment", "12");
    subscribe(&s, json!([{"price":price(&s)}]));
    ingest(&s, 80);
    advance(&s, AFTER);
    let doc = &s.get("/invoices")["data"][0];
    assert_eq!(doc["amount_due"], "43.00");
    assert_eq!(doc["line_items"][0]["credits_applied"], "30.00");
    assert_eq!(doc["line_items"][0]["tax_amounts"][0]["amount"], "5.00");
    let p = format!("{}/void", path(doc));
    ok(&s, &p, Value::Null);
    s.call("POST", &p, Value::Null, &[], 400);
    assert_eq!(s.get(&c)["balance"], "12.00");
}

#[test]
fn license_coverage_before_shared_credits_on_real_invoice() {
    for waive in [false, true] {
        let s = Server::open(None);
        let c = s.customer("a");
        let kind = s.post(
            "/license_types",
            json!({"name":"Editor","grouping_key":"editor"}),
        );
        let mut p = price(&s);
        p["license_type_id"] = kind["id"].clone();
        let seats = json!({"name":"Seats","item_id":p["item_id"],"model_type":"unit","unit_config":{"unit_amount":"75"},
        "cadence":"monthly","billed_in_advance":true,"fixed_price_quantity":2,"license_type_id":id(&kind),
        "license_allocations":[{"currency":"USD","amount":"10","write_off_overage":waive}]});
        let sub = subscribe(&s, json!([{"license_allocation_price":seats},{"price":p}]));
        for name in ["first", "second"] {
            s.post("/licenses",json!({"subscription_id":id(&sub),"license_type_id":id(&kind),"external_license_id":name}));
        }
        grant(&s, &c, 4);
        ingest(&s, 16);
        advance(&s, AFTER);
        let docs = s.get("/invoices");
        let latest = &docs["data"][0];
        let lines = latest["line_items"].as_array().unwrap();
        let service = lines.iter().find(|l| l["name"] == "Usage").unwrap();
        assert_eq!(service["amount"], if waive { "0.00" } else { "2.00" });
        assert_eq!(
            s.get(&format!("{c}/credits/balance?currency=USD"))["balance"],
            if waive { 4 } else { 0 }
        );
    }
}
