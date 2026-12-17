//! Offline integrations through the public router, virtual scheduler and SQLite.
#[path = "invoices/arrears.rs"]
mod arrears;
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "invoices/distribution.rs"]
mod distribution;
#[path = "invoices/minimum.rs"]
mod minimum;
#[path = "invoices/nonlinear.rs"]
mod nonlinear;
#[path = "invoices/reconciliation.rs"]
mod reconciliation;
#[allow(dead_code)]
#[path = "ledger/server.rs"]
mod server;
#[path = "invoices/threshold_order.rs"]
mod threshold_order;
#[path = "invoices/tiers.rs"]
mod tiers;
use orb_twin::{http, ledger, runtime};
use serde_json::{Value, json};
use server::Server;
include!(concat!(env!("OUT_DIR"), "/routes.rs"));

const START: &str = "2026-03-01T00:00:00Z";
const END: &str = "2026-04-01T00:00:00Z";
const READY: &str = "2026-04-01T12:00:01Z";
const ALL: &[(&str, &str)] = &[("Include-Changed-Resources", "true")];
fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap()
}
fn path(v: &Value) -> String {
    format!("/invoices/{}", id(v))
}
fn rows(v: &Value) -> &[Value] {
    v["data"].as_array().unwrap()
}
fn advance(s: &Server, to: &str) {
    s.control(json!({"op":"advance","to":to}));
}
fn snapshot(s: &Server, op: &str) {
    s.control(json!({"op":op,"label":"base"}));
}
fn ok(s: &Server, p: &str, b: Value) -> Value {
    s.call("POST", p, b, &[], 200).body
}
fn bad(s: &Server, p: &str, b: Value) {
    s.call("POST", p, b, &[], 400);
}
fn usage(s: &Server) -> Value {
    let item = s.post("/items", json!({"name":"API"}));
    let metric=s.post("/metrics",json!({"name":"Calls","item_id":id(&item),"description":null,"sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}));
    json!({"price":{"name":"Calls","item_id":id(&item),"billable_metric_id":id(&metric),"cadence":"monthly","model_type":"unit","unit_config":{"unit_amount":"1"}}})
}
fn fixed(s: &Server) -> Value {
    let item = s.post("/items", json!({"name":"Seats"}));
    json!({"price":{"name":"Fixed","item_id":id(&item),"cadence":"monthly","model_type":"unit","unit_config":{"unit_amount":"40"},"fixed_price_quantity":1,"billed_in_advance":true}})
}
fn plan(s: &Server, prices: Value, adj: Value) -> Value {
    let plan = s.post(
        "/plans",
        json!({"name":"Plan","currency":"USD","prices":prices,"adjustments":adj}),
    );
    json!({"external_customer_id":"a","plan_id":id(&plan)})
}
fn sub(s: &Server, prices: Value) -> Value {
    s.post("/subscriptions", plan(s, prices, json!([])))
}
fn report(s: &Server, k: &str, t: &str, n: u64) {
    let r = ok(
        s,
        "/ingest",
        json!({"events":[{"event_name":"calls","timestamp":t,"external_customer_id":"a","idempotency_key":k,"properties":{"units":n}}]}),
    );
    assert_eq!(r["validation_failed"], json!([]));
}
fn one(s: &Server) -> Value {
    let item = s.post("/items", json!({"name":"Item"}));
    json!({"currency":"USD","external_customer_id":"a","invoice_date":"2026-03-01","net_terms":30,
        "line_items":[{"item_id":id(&item),"name":"Seats","quantity":2,"start_date":"2026-03-01","end_date":"2026-04-01",
        "model_type":"unit","unit_config":{"unit_amount":"6"}}]})
}

#[test]
fn one_off_precision_before_percentage_discount() {
    let s = Server::open(None);
    s.customer("a");
    let mut body = one(&s);
    body["discount"] = json!({"discount_type":"percentage","percentage_discount":0.5});
    body["line_items"][0]["quantity"] = json!(3);
    body["will_auto_issue"] = json!(true);
    for (rate, subtotal, adjusted) in [
        ("0.33", "0.99", "0.495"),
        ("0.334", "1.00", "0.501"),
        ("0.335", "1.01", "0.5025"),
    ] {
        body["line_items"][0]["unit_config"]["unit_amount"] = json!(rate);
        let issued = s.post("/invoices", body.clone());
        assert_eq!(issued["status"], "issued");
        let line = &issued["line_items"][0];
        assert_eq!(line["subtotal"], subtotal);
        assert_eq!(line["adjusted_subtotal"], adjusted);
        assert_eq!(line["amount"], "0.50");
        assert_eq!(issued["amount_due"], "0.50");
    }
}

#[test]
fn one_off_precision_survives_scaled_and_total_line_edits_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("draft.db");
    let s = Server::open(Some(&db));
    s.customer("a");
    let mut body = one(&s);
    body["discount"] = json!({"discount_type":"percentage","percentage_discount":0.5});
    body["line_items"][0]["unit_config"] = json!({"unit_amount":"0.335","scaling_factor":1.5});
    let draft = s.post("/invoices", body);
    let p = path(&draft);
    assert_eq!(draft["total"], "0.50");
    let add = |amount: &str| {
        json!({"invoice_id":id(&draft),"name":"Extra","quantity":3,
        "amount":amount,"start_date":"2026-03-01","end_date":"2026-04-01"})
    };
    // The total is exact even though dividing by three gives a repeating rate.
    let extra = s.post("/invoice_line_items", add("1.004"));
    assert_eq!(extra["adjusted_subtotal"], "0.502");
    let correction = s.post("/invoice_line_items", add("-0.011"));
    assert_eq!(correction["adjusted_subtotal"], "-0.0055");
    drop(s);

    let s = Server::open(Some(&db));
    s.delete(&format!("{p}/invoice_line_items/{}", id(&correction)));
    let restored = s.get(&p);
    assert_eq!(restored["line_items"][0], draft["line_items"][0]);
    assert_eq!(restored["line_items"][1], extra);
    assert_eq!(restored["total"], "1.00");
    s.delete(&format!("{p}/invoice_line_items/{}", id(&extra)));
    assert_eq!(s.get(&p), draft);
    let summary = ok(
        &s,
        &format!("/invoices/summary/{}/issue", id(&draft)),
        json!({"synchronous":true}),
    );
    assert!(summary.get("line_items").is_none());
    assert_eq!(summary["total"], "0.50");
    let issued = s.get(&p);
    assert_eq!(issued["line_items"][0]["adjusted_subtotal"], "0.5025");
    assert_eq!(issued["amount_due"], "0.50");
}

#[test]
fn one_off_precision_on_filtered_scheduled_invoice_settles_exactly_once() {
    let s = Server::open(None);
    let customer = s.customer("a");
    s.cash(&customer, "increment", "1.52");
    let item = s.post("/items", json!({"name":"Discounted"}));
    let mut body = one(&s);
    body["invoice_date"] = json!("2026-03-02");
    body["will_auto_issue"] = json!(true);
    body["line_items"][0]["unit_config"]["unit_amount"] = json!("0.5025");
    body["discount"] = json!({"discount_type":"percentage","percentage_discount":0.5,
        "filters":[{"field":"item_id","operator":"includes","values":[id(&item)]}]});
    let draft = s.post("/invoices", body);
    let added = json!({"invoice_id":id(&draft),"item_id":id(&item),"quantity":3,
        "amount":"1.03","start_date":"2026-03-01","end_date":"2026-04-01"});
    let headers = [("Idempotency-Key", "discounted-line")];
    let add = || {
        s.call("POST", "/invoice_line_items", added.clone(), &headers, 201)
            .body
    };
    let line = add();
    assert_eq!(add(), line);
    assert_eq!(line["adjusted_subtotal"], "0.515");
    assert_eq!(line["amount"], "0.52");
    // The full-price line contributes 1.005. Its rounded display of 1.01
    // would leave a cent unpaid if substituted before summing the charges.
    let p = path(&draft);
    assert_eq!(s.get(&p)["total"], "1.52");
    advance(&s, "2026-03-02T00:00:00Z");
    let paid = s.get(&p);
    assert_eq!(paid["line_items"][0]["adjusted_subtotal"], "1.005");
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["amount_due"], "0.00");
    advance(&s, "2026-03-03T00:00:00Z");
    assert_eq!(s.get(&p), paid);
    assert_eq!(s.get(&customer)["balance"], "0.00");
    let history = s.get(&format!("{customer}/balance_transactions"));
    assert_eq!(rows(&history).len(), 2);
    assert_eq!(history["data"][0]["invoice"]["id"], draft["id"]);
    assert_eq!(history["data"][0]["amount"], "1.52");
}

#[test]
fn one_off_precision_rounds_after_allocating_amount_discount() {
    let s = Server::open(None);
    s.customer("a");
    let mut body = one(&s);
    let mut line = body["line_items"][0].clone();
    line["quantity"] = json!(1);
    line["unit_config"]["unit_amount"] = json!("0.335");
    body["line_items"] = json!([line, line, line]);
    body["discount"] = json!({"discount_type":"amount","amount_discount":"0.02"});
    let draft = s.post("/invoices", body);
    // Each line's share is 0.985 / 3. Adding finite displays loses the half-cent tie.
    assert_eq!(draft["total"], "0.99");
    let issued = ok(&s, &format!("{}/issue", path(&draft)), Value::Null);
    assert_eq!(issued["amount_due"], "0.99");
}

#[test]
fn manual_one_off_total_line_delete_issue_summary_and_artifacts() {
    let s = Server::open(None);
    s.customer("a");
    let mut body = one(&s);
    body["due_date"] = json!("2026-04-01");
    bad(&s, "/invoices", body.clone());
    body["due_date"] = Value::Null;
    let inv = s.post("/invoices", body);
    assert_eq!(inv["total"], "12.00");
    let p = path(&inv);
    let add = json!({"name":"Extra","invoice_id":id(&inv),"quantity":2,"amount":"3","start_date":"2026-02-01","end_date":"2026-02-28"});
    let line = s.post("/invoice_line_items", add.clone());
    assert_eq!(line["amount"], "3.00");
    assert_eq!(s.get(&p)["total"], "15.00");
    s.delete(&format!("{p}/invoice_line_items/{}", id(&line)));
    assert_eq!(s.get(&p)["total"], "12.00");
    let action = format!("/invoices/summary/{}/issue", id(&inv));
    let summary = ok(&s, &action, json!({"synchronous":true}));
    assert_eq!(summary["status"], "issued");
    assert_eq!(summary["due_date"], "2026-03-30T00:00:00Z");
    for k in [
        "line_items",
        "subtotal",
        "discount",
        "minimum",
        "maximum",
        "hidden_line_item_count",
    ] {
        assert!(summary.get(k).is_none())
    }
    assert_eq!(s.get("/invoices/summary")["data"][0], summary);
    bad(&s, &action, Value::Null);
    bad(&s, "/invoice_line_items", add);
    s.call("PUT", &p, json!({"net_terms":5}), &[], 400);
    s.call("PUT", &p, json!({"metadata":{"a":"b"}}), &[], 200);
    let new = ok(&s, &format!("{p}/reset_hosted_invoice_url"), Value::Null);
    assert_ne!(new["hosted_invoice_url"], summary["hosted_invoice_url"]);
    let pdf = ok(&s, &format!("{p}/regenerate_invoice_pdf"), Value::Null);
    assert_ne!(pdf["invoice_pdf"], summary["invoice_pdf"]);
    assert_eq!(pdf["metadata"]["a"], "b");
    assert_eq!(pdf["issued_at"], summary["issued_at"]);
}

#[test]
fn backdate_only_replaces_unpaid_and_rejects_paid_atomically() {
    let s = Server::configured(None, json!({"clock":"2026-01-01T00:00:00Z"}));
    s.customer("a");
    let subscription = sub(&s, json!([usage(&s), fixed(&s)]));
    report(&s, "one", "2026-01-01T00:00:00Z", 17);
    advance(&s, "2026-02-15T00:00:00Z");
    let invoices = s.get("/invoices");
    assert_eq!(rows(&invoices).len(), 2);
    let feb = &invoices["data"][0];
    assert_eq!(feb["total"], "57.00");
    let cancel = format!("/subscriptions/{}/cancel", id(&subscription));
    let mut body = json!({"cancel_option":"requested_date","cancellation_date":"2026-02-01","allow_invoice_credit_or_void":false});
    bad(&s, &cancel, body.clone());
    assert_eq!(s.get("/invoices"), invoices);
    snapshot(&s, "checkpoint");
    body["allow_invoice_credit_or_void"] = json!(true);
    let changes = s.call("POST", &cancel, body.clone(), ALL, 200).body;
    assert_eq!(
        changes["changed_resources"]["voided_invoices"][0]["id"],
        feb["id"]
    );
    assert_eq!(s.get(&path(feb))["status"], "void");
    let next = s.get("/invoices");
    assert_eq!(rows(&next).len(), 2);
    let new = &next["data"][0];
    assert_ne!(new["id"], feb["id"]);
    assert_eq!(new["total"], "17.00");
    assert_eq!(new["line_items"].as_array().unwrap().len(), 1);
    assert_eq!(new["line_items"][0]["name"], "Calls");
    assert_eq!(next["data"][1], invoices["data"][1]);
    for external in [false, true] {
        snapshot(&s, "restore");
        if external {
            ok(
                &s,
                &format!("{}/mark_paid", path(feb)),
                json!({"payment_received_date":"2026-02-15"}),
            );
        } else {
            s.runtime()
                .transaction(|state| ledger::pay_invoice(state, id(feb)))
                .unwrap();
        }
        assert_eq!(s.get(&path(feb))["status"], "paid");
        let before = s.get("/invoices");
        let url = format!("/subscriptions/{}", id(&subscription));
        let terms = s.get(&url);
        let cash = format!("/customers/{}/balance_transactions", id(&feb["customer"]));
        let history = s.get(&cash);
        bad(&s, &cancel, body.clone());
        assert_eq!(s.get("/invoices"), before);
        assert_eq!(s.get(&url), terms);
        assert_eq!(s.get(&cash), history);
        assert!(rows(&s.get("/credit_notes")).is_empty());
        assert!(rows(&s.get("/invoices?status=void")).is_empty());
    }
}

#[test]
fn incremental_threshold_high_water_and_grace_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bills.db");
    let cfg = json!({"providers":{"invoices":{"buffer_seconds":0}}});
    let s = Server::configured(Some(&db), cfg.clone());
    s.customer("a");
    let mut body = plan(&s, json!([usage(&s)]), json!([]));
    body["invoicing_threshold"] = json!("500");
    let sub = s.post("/subscriptions", body);
    let url = format!("/subscriptions/{}", id(&sub));
    report(&s, "a", START, 520);
    let partial = s.get("/invoices");
    assert_eq!(partial["data"][0]["total"], "520.00");
    assert_eq!(partial["data"][0]["invoice_source"], "partial");
    advance(&s, "2026-03-15T00:00:00Z");
    s.call("PUT", &url, json!({"invoicing_threshold":"130"}), &[], 200);
    report(&s, "b", "2026-03-15T00:00:00Z", 130);
    assert_eq!(s.get("/invoices")["data"][0]["total"], "130.00");
    s.call(
        "PUT",
        &url,
        json!({"invoicing_threshold":null,"auto_issuance":false}),
        &[],
        200,
    );
    advance(&s, END);
    let draft = s.get("/invoices?status=draft")["data"][0].clone();
    assert_eq!(draft["total"], "0.00");
    advance(&s, "2026-04-01T11:00:00Z");
    report(&s, "c", "2026-03-31T23:59:59Z", 150);
    let p = path(&draft);
    assert_eq!(s.get(&p)["total"], "150.00");
    advance(&s, "2026-04-01T11:59:00Z");
    let issue = format!("{p}/issue");
    bad(&s, &issue, Value::Null);
    drop(s);
    let s = Server::configured(Some(&db), cfg);
    advance(&s, READY);
    bad(&s, &issue, json!({"synchronous":true}));
    let doc = ok(&s, &issue, Value::Null);
    assert_eq!(doc["status"], "issued");
    assert_eq!(doc["line_items"][0]["partially_invoiced_amount"], "650.00");
    assert_eq!(doc["subtotal"], "800.00");
    assert_eq!(doc["total"], "150.00");
    bad(&s, &issue, Value::Null);
    assert_eq!(rows(&s.get("/invoices")).len(), 3);
    assert_eq!(s.get(&p), doc);
}

#[test]
fn t1_split_tiered_reports_replay_and_synthetic_tax() {
    let s = Server::configured(
        None,
        json!({"providers":{"invoices":{"tax_fraction":"0.08"}}}),
    );
    s.customer("a");
    let mut p = usage(&s);
    p["price"].as_object_mut().unwrap().remove("unit_config");
    p["price"]["model_type"] = json!("tiered");
    p["price"]["tiered_config"] = json!({"tiers":[{"first_unit":0,"last_unit":10000,"unit_amount":"0.001"},
        {"first_unit":10000,"last_unit":100000,"unit_amount":"0.0008"},{"first_unit":100000,"last_unit":null,"unit_amount":"0.0005"}]});
    let sub = sub(&s, json!([p]));
    snapshot(&s, "checkpoint");
    for n in [90000, 1] {
        snapshot(&s, "restore");
        report(&s, "r", START, n);
        report(&s, "r", START, n);
        report(&s, "q", START, 150000 - n);
        let upcoming = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
        assert_eq!(upcoming["target_date"], END);
        assert!(upcoming.get("invoice_date").is_none());
        assert_eq!(upcoming["subtotal"], "107.00");
        advance(&s, READY);
        let docs = s.get("/invoices");
        assert_eq!(rows(&docs).len(), 1);
        let bill = &docs["data"][0];
        let line = &bill["line_items"][0];
        assert_eq!(line["quantity"], 150000);
        assert_eq!(line["sub_line_items"].as_array().unwrap().len(), 3);
        assert_eq!(bill["subtotal"], "107.00");
        assert_eq!(line["tax_amounts"][0]["amount"], "8.56");
        assert_eq!(bill["total"], "115.56");
    }
}

#[test]
fn t2_timezone_anchored_months_and_checkpoint_determinism() {
    for (zone, month) in [("UTC", "2026-03"), ("America/Los_Angeles", "2026-02")] {
        let s = Server::configured(None, json!({"clock":"2026-02-01T10:00:00Z"}));
        s.post("/customers",json!({"external_customer_id":"a","email":"a@example.invalid","timezone":zone,"name":"A"}));
        sub(&s, json!([usage(&s)]));
        advance(&s, "2026-03-01T08:30:00Z");
        report(&s, "march", "2026-03-01T07:00:00Z", 1);
        snapshot(&s, "checkpoint");
        let end = "2026-04-02T00:00:00Z";
        advance(&s, end);
        let bills = s.get("/invoices");
        assert_eq!(rows(&bills).len(), 2);
        let positive = rows(&bills)
            .iter()
            .filter(|v| v["total"] == "1.00")
            .collect::<Vec<_>>();
        assert_eq!(positive.len(), 1);
        assert!(
            positive[0]["service_period_start"]
                .as_str()
                .unwrap()
                .starts_with(month)
        );
        snapshot(&s, "restore");
        for t in ["2026-03-02T00:00:00Z", END, READY, end] {
            advance(&s, t);
        }
        assert_eq!(s.get("/invoices"), bills);
    }
}

#[test]
fn t3_preview_stage_cancel_expire_and_apply_with_cash() {
    let s = Server::open(None);
    let c = s.customer("a");
    let body = plan(&s, json!([fixed(&s)]), json!([]));
    let preview = s
        .call(
            "POST",
            "/subscriptions",
            body.clone(),
            &[ALL[0], ("Dry-Run", "true")],
            201,
        )
        .body;
    let pending = s
        .call(
            "POST",
            "/subscriptions",
            body,
            &[ALL[0], ("Create-Pending-Subscription-Change", "true")],
            201,
        )
        .body;
    let p = format!(
        "/subscription_changes/{}",
        id(&pending["pending_subscription_change"])
    );
    let terms = format!("/subscriptions/{}", id(&pending));
    assert_eq!(
        preview["changed_resources"]["created_invoices"][0]["total"],
        "40.00"
    );
    assert_eq!(
        pending["changed_resources"]["created_invoices"][0]["total"],
        "40.00"
    );
    s.call("GET", &terms, Value::Null, &[], 404);
    s.call("PUT", &terms, json!({"net_terms":3}), &[], 404);
    assert!(s.invoices().is_empty());
    snapshot(&s, "checkpoint");
    ok(&s, &format!("{p}/cancel"), Value::Null);
    bad(&s, &format!("{p}/apply"), json!({}));
    assert!(s.invoices().is_empty());
    snapshot(&s, "restore");
    advance(&s, "2026-03-02T00:00:00Z");
    assert_eq!(s.get(&p)["status"], "cancelled");
    assert!(s.invoices().is_empty());
    snapshot(&s, "restore");
    ok(
        &s,
        &format!("{p}/apply"),
        json!({"mark_as_paid":true,"previously_collected_amount":"45"}),
    );
    bad(&s, &format!("{p}/apply"), json!({}));
    assert_eq!(s.get(&terms)["id"], pending["id"]);
    assert_eq!(s.get(&c)["balance"], "5.00");
    let bills = s.get("/invoices");
    assert_eq!(rows(&bills).len(), 1);
    assert_eq!(bills["data"][0]["status"], "paid");
    assert_eq!(bills["data"][0]["total"], "40.00");
}

#[test]
fn t4_discount_minimum_and_prepaid_order_plus_fixed_exception() {
    for only_fixed in [false, true] {
        let s = Server::open(None);
        let c = s.customer("a");
        let mut p = if only_fixed { fixed(&s) } else { usage(&s) };
        if !only_fixed {
            p["price"]["unit_config"]["unit_amount"] = json!("0.10");
        }
        let adj = json!([{"adjustment":{"adjustment_type":"minimum","minimum_amount":"50","currency":"USD","item_id":p["price"]["item_id"],"applies_to_all":true}},
        {"adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.1,"applies_to_all":true}}]);
        s.entry(
            &c,
            json!({"entry_type":"increment","currency":"USD","amount":12}),
        );
        s.post("/subscriptions", plan(&s, json!([p]), adj));
        if !only_fixed {
            report(&s, "200", START, 200);
            advance(&s, READY);
        }
        let doc = s.get("/invoices")["data"][0].clone();
        let line = &doc["line_items"][0];
        assert_eq!(
            line["adjustments"][0]["adjustment_type"],
            "percentage_discount"
        );
        if only_fixed {
            assert_eq!(doc["total"], "36.00");
            assert!(doc["minimum"].is_null());
        } else {
            assert_eq!(line["subtotal"], "20.00");
            assert_eq!(line["adjustments"][0]["amount"], "-2.00");
            assert_eq!(line["adjustments"][1]["amount"], "32.00");
            assert_eq!(line["adjusted_subtotal"], "50.00");
            assert_eq!(line["credits_applied"], "12.00");
            assert_eq!(doc["total"], "38.00");
        }
    }
}

#[test]
fn monthly_cuts_use_quarterly_tier_prefixes() {
    let s = Server::open(None);
    s.customer("a");
    let mut p = usage(&s);
    let price = &mut p["price"];
    price["cadence"] = json!("quarterly");
    price["invoicing_cycle_configuration"] = json!({"duration_unit":"month","duration":1});
    price.as_object_mut().unwrap().remove("unit_config");
    price["model_type"] = json!("tiered");
    price["tiered_config"] = json!({"tiers":[{"first_unit":0,"last_unit":10,"unit_amount":"1"},{"first_unit":10,"last_unit":null,"unit_amount":"2"}]});
    sub(&s, json!([p]));
    for (start, end, amount) in [
        (START, READY, "10.00"),
        ("2026-04-15T00:00:00Z", "2026-05-01T12:00:01Z", "20.00"),
        ("2026-05-15T00:00:00Z", "2026-06-01T12:00:01Z", "20.00"),
        ("2026-06-15T00:00:00Z", "2026-07-01T12:00:01Z", "10.00"),
    ] {
        advance(&s, start);
        report(&s, start, start, 10);
        advance(&s, end);
        assert_eq!(s.get("/invoices")["data"][0]["total"], amount);
    }
}

#[test]
fn future_one_off_follows_draft_details_freezes_at_issue_and_pages() {
    let s = Server::open(None);
    let c = s.customer("a");
    let mut body = one(&s);
    body["discount"] = json!({"discount_type":"percentage","percentage_discount":0.25});
    body["invoice_date"] = json!("2026-03-05");
    body["will_auto_issue"] = json!(true);
    let first = s.post("/invoices", body.clone());
    assert_eq!(first["total"], "9.00");
    bad(&s, &format!("{}/issue", path(&first)), Value::Null);
    let update = json!({"invoice_date":"2026-03-03","net_terms":2,"auto_collection":true});
    s.call("PUT", &path(&first), update, &[], 200);
    let tax_id = json!({"type":"us_ein","value":"synthetic","country":"US"});
    s.call(
        "PUT",
        &c,
        json!({"billing_address":{"city":"First","country":"US"},"tax_ids":[tax_id]}),
        &[],
        200,
    );
    let draft = s.get(&path(&first));
    assert_eq!(draft["billing_address"]["city"], "First");
    assert_eq!(draft["customer_tax_id"], tax_id);
    assert_eq!(draft["scheduled_issue_at"], "2026-03-03T00:00:00Z");
    advance(&s, "2026-03-03T00:00:00Z");
    let issued = s.get(&path(&first));
    assert_eq!(issued["due_date"], "2026-03-04T00:00:00Z");
    assert!(issued["eligible_to_issue_at"].is_null());
    s.call(
        "PUT",
        &c,
        json!({"billing_address":{"city":"Second","country":"US"},"tax_ids":[]}),
        &[],
        200,
    );
    assert_eq!(s.get(&path(&first)), issued);
    let second = s.post("/invoices", body);
    assert_eq!(rows(&s.get("/invoices")).len(), 1);
    advance(&s, "2026-03-05T00:00:00Z");
    for root in ["/invoices", "/invoices/summary"] {
        let url = format!(
            "{root}?external_customer_id=a&is_recurring=false&status[]=issued&amount[gt]=8&limit=1"
        );
        let page = s.get(&url);
        assert_eq!(page["data"][0]["id"], second["id"]);
        let next = page["pagination_metadata"]["next_cursor"].as_str().unwrap();
        let page = s.get(&format!("{url}&cursor={next}"));
        assert_eq!(page["data"][0]["id"], first["id"]);
        assert_eq!(page["pagination_metadata"]["has_more"], false);
    }
    assert_eq!(
        rows(&s.get("/invoices?due_date=2026-03-04&amount=9")).len(),
        1
    );
    assert_eq!(s.get(&path(&first)), issued);
}

#[test]
fn recurring_draft_keeps_edits_zero_filter_bounds_and_identity() {
    let s = Server::open(None);
    s.customer("a");
    let mut b = plan(&s, json!([usage(&s)]), json!([]));
    b["auto_issuance"] = json!(false);
    let sub = s.post("/subscriptions", b);
    advance(&s, END);
    let inv = s.get("/invoices?status=draft")["data"][0].clone();
    let p = path(&inv);
    let line = &inv["line_items"][0];
    s.call(
        "DELETE",
        &format!("{p}/invoice_line_items/{}", id(line)),
        Value::Null,
        &[],
        400,
    );
    let zero = s.get(&format!("{p}?include_zero_quantity_line_items=false"));
    assert_eq!(zero["hidden_line_item_count"], 1);
    assert_eq!(zero["service_period_start"], START);
    assert_eq!(zero["service_period_end"], END);
    assert_eq!(zero["line_items"], json!([]));
    s.call("PUT", &p, json!({"invoice_date":"2026-05-01"}), &[], 400);
    s.call(
        "PUT",
        &p,
        json!({"metadata":{"a":"b"},"due_date":"2026-04-04"}),
        &[],
        200,
    );
    let manual = s.post(
        "/invoice_line_items",
        json!({"name":"Correction","quantity":1,"amount":"-1",
        "invoice_id":id(&inv),"start_date":"2026-03-01","end_date":"2026-03-31"}),
    );
    assert_eq!(manual["amount"], "-1.00");
    report(&s, "late", "2026-03-31T23:59:59Z", 8);
    let live = s.get(&p);
    assert_eq!(live["total"], "7.00");
    assert_eq!(live["line_items"][0]["id"], line["id"]);
    assert_eq!(live["line_items"][1], manual);
    advance(&s, READY);
    let bill = ok(&s, &format!("{p}/issue"), Value::Null);
    assert_eq!(bill["due_date"], "2026-04-04T00:00:00Z");
    assert_eq!(bill["metadata"]["a"], "b");
    let edit = format!("/subscriptions/{}", id(&sub));
    s.call("PUT", &edit, json!({"metadata":{"x":"y"}}), &[], 200);
    assert_eq!(s.get(&p), bill);
    assert_eq!(s.invoices().len(), 1);
}

#[test]
fn migration_orphaned_partial_checks_guard_and_offsets_once() {
    let s = Server::open(None);
    s.customer("a");
    let p = usage(&s);
    let mut body = plan(&s, json!([p]), json!([]));
    body["invoicing_threshold"] = json!("10");
    let sub = s.post("/subscriptions", body);
    advance(&s, "2026-03-03T00:00:00Z");
    report(&s, "ten", "2026-03-03T00:00:00Z", 10);
    let first = s.get("/invoices")["data"][0].clone();
    assert_eq!(first["total"], "10.00");
    let mut next = p["price"].clone();
    next["unit_config"]["unit_amount"] = json!("2");
    let plan = &sub["plan"];
    s.post(
        &format!("/plans/{}/versions", id(plan)),
        json!({"version":2,
        "replace_prices":[{"replaces_price_id":plan["prices"][0]["id"],"price":next}]}),
    );
    for allowed in [false, true] {
        let job=s.post("/migrations",json!({"plan_id":id(plan),"effective_time":"start_of_term",
            "target_plan_version_number":2,"skip_grace_period":true,"allow_invoice_credit_or_void":allowed}));
        s.control(json!({"op":"drain","limit":200}));
        let result = s.get(&format!("/migrations/{}", id(&job)));
        assert_eq!(
            result["status"],
            if allowed {
                "completed"
            } else {
                "action_needed"
            }
        );
        if !allowed {
            assert_eq!(s.get(&path(&first)), first);
            assert_eq!(s.invoices().len(), 1);
        }
    }
    let old = s.get(&path(&first));
    assert_eq!(old["credit_notes"][0]["total"], "10.00");
    assert_eq!(old["amount_due"], "0.00");
    assert_eq!(old["status"], "paid");
    assert!(s.invoices().iter().any(|d| d["total"] == "20.00"));
    assert_eq!(s.invoices().len(), 2);
}

#[test]
fn preview_closing_arrears_uses_projected_credit_and_commits_once() {
    let s = Server::open(None);
    let c = s.customer("a");
    s.entry(
        &c,
        json!({"entry_type":"increment","currency":"USD","amount":6}),
    );
    let mut p = fixed(&s);
    p["price"]["billed_in_advance"] = json!(false);
    p["price"]["unit_config"]["unit_amount"] = json!("31");
    let terms = sub(&s, json!([p]));
    advance(&s, "2026-03-11T00:00:00Z");
    let cancel = format!("/subscriptions/{}/cancel", id(&terms));
    let body = json!({"cancel_option":"immediate"});
    let dry = s
        .call(
            "POST",
            &cancel,
            body.clone(),
            &[ALL[0], ("Dry-Run", "true")],
            200,
        )
        .body;
    let predicted = &dry["changed_resources"]["created_invoices"][0];
    assert_eq!(predicted["subtotal"], "10.00");
    assert_eq!(predicted["total"], "4.00");
    assert_eq!(predicted["is_payable_now"], false);
    let balance = format!("{c}/credits/balance?currency=USD");
    assert_eq!(s.get(&balance)["balance"], 6);
    assert!(s.invoices().is_empty());
    let headers = [ALL[0], ("Idempotency-Key", "cancel-once")];
    let actual = s.call("POST", &cancel, body.clone(), &headers, 200).body;
    assert_eq!(s.call("POST", &cancel, body, &headers, 200).body, actual);
    assert_eq!(s.get(&balance)["balance"], 0);
    let bills = s.get("/invoices");
    assert_eq!(rows(&bills).len(), 1);
    let bill = &bills["data"][0];
    assert_eq!(bill["total"], predicted["total"]);
    assert_eq!(bill["line_items"][0]["credits_applied"], "6.00");
    assert_eq!(bill["status"], "issued");
    let history = s.get(&format!(
        "{c}/credits/ledger?currency=USD&entry_type=decrement"
    ));
    assert_eq!(rows(&history).len(), 1);
}

#[test]
fn zero_auto_issuance_and_manual_collection_with_tax_and_balance() {
    let s = Server::configured(
        None,
        json!({"providers":{"invoices":{"tax_fraction":"0.10"}}}),
    );
    let c = s.customer("a");
    let mut body = one(&s);
    body["will_auto_issue"] = json!(true);
    body["line_items"][0]["quantity"] = json!(0);
    let zero = s.post("/invoices", body.clone());
    assert_eq!(zero["status"], "paid");
    assert!(zero["payment_received_at"].is_null());
    assert_eq!(zero["payment_attempts"], json!([]));
    let tx = format!("{c}/balance_transactions");
    ok(&s, &tx, json!({"type":"increment","amount":"5"}));
    body["line_items"][0]["quantity"] = json!(2);
    body["will_auto_issue"] = json!(false);
    let inv = s.post("/invoices", body);
    let action = format!("{}/issue", path(&inv));
    let h = [("Idempotency-Key", "once")];
    let paid = s.call("POST", &action, Value::Null, &h, 200).body;
    assert_eq!(paid["total"], "13.20");
    assert_eq!(paid["amount_due"], "8.20");
    assert_eq!(s.call("POST", &action, Value::Null, &h, 200).body, paid);
    assert_eq!(s.get(&c)["balance"], "0.00");
    assert_eq!(rows(&s.get(&tx)).len(), 2);
}

#[test]
fn staged_checkout_includes_tax_retains_terms_and_only_consumes_one_number() {
    let s = Server::configured(
        None,
        json!({"providers":{"invoices":{"tax_fraction":"0.10"}}}),
    );
    let c = s.customer("a");
    let mut request = plan(&s, json!([fixed(&s)]), json!([]));
    request["net_terms"] = json!(10);
    let pending = s
        .call(
            "POST",
            "/subscriptions",
            request,
            &[("Create-Pending-Subscription-Change", "true")],
            201,
        )
        .body;
    let p = format!(
        "/subscription_changes/{}/apply",
        id(&pending["pending_subscription_change"])
    );
    ok(
        &s,
        &p,
        json!({"mark_as_paid":true,"previously_collected_amount":"45.00"}),
    );
    let bill = s.get("/invoices")["data"][0].clone();
    assert_eq!(bill["invoice_number"], "TEST-000001");
    assert_eq!(bill["due_date"], "2026-03-10T00:00:00Z");
    assert_eq!(bill["total"], "44.00");
    assert_eq!(bill["amount_due"], "0.00");
    assert_eq!(s.get(&c)["balance"], "1.00");
}

#[test]
fn paid_advance_switches_credit_unused_basis_then_consume_cash_once() {
    let s = Server::configured(None, json!({"clock":"2026-07-01T00:00:00Z"}));
    let owner = s.customer("a");
    let plans = [100, 500, 50].map(|fee| {
        let mut p = fixed(&s);
        p["price"]["unit_config"]["unit_amount"] = json!(fee.to_string());
        plan(&s, json!([p]), json!([]))
    });
    let terms = s.post("/subscriptions", plans[0].clone());
    let switch = format!("/subscriptions/{}/schedule_plan_change", id(&terms));
    for (i, date, credit, charge, due, balance) in [
        (
            1,
            "2026-07-04T00:00:00Z",
            "90.32",
            "451.61",
            "361.29",
            "0.00",
        ),
        (
            2,
            "2026-07-11T00:00:00Z",
            "338.71",
            "33.87",
            "0.00",
            "304.84",
        ),
    ] {
        let first = s.get("/invoices")["data"][0].clone();
        s.runtime()
            .transaction(|st| ledger::pay_invoice(st, id(&first)))
            .unwrap();
        advance(&s, date);
        let b = json!({"plan_id":plans[i]["plan_id"],"change_option":"immediate"});
        let h = [ALL[0], ("Idempotency-Key", date)];
        let r = s.call("POST", &switch, b.clone(), &h, 200).body;
        assert_eq!(s.call("POST", &switch, b, &h, 200).body, r);
        let notes = &r["changed_resources"]["created_credit_notes"];
        assert_eq!(notes[0]["total"], credit);
        assert_eq!(notes[0]["type"], "refund");
        let prior = s.get(&path(&first));
        assert_eq!(prior["status"], "paid");
        assert_eq!(prior["credit_notes"].as_array().unwrap().len(), 1);
        let next = s.get("/invoices")["data"][0].clone();
        assert_eq!(next["total"], charge);
        assert_eq!(next["amount_due"], due);
        assert_eq!(s.get(&owner)["balance"], balance);
    }
    assert_eq!(
        rows(&s.get(&format!("{owner}/balance_transactions"))).len(),
        4
    );
}

#[test]
fn automatic_failure_retains_draft_then_retries_on_repair() {
    let s = Server::open(None);
    s.customer("a");
    let mut b = one(&s);
    b["will_auto_issue"] = json!(true);
    b["invoice_date"] = json!("2026-03-02");
    let doc = s.post("/invoices", b);
    let p = path(&doc);
    let line = s.post(
        "/invoice_line_items",
        json!({"invoice_id":id(&doc),"name":"Correction","quantity":1,"amount":"-20",
        "start_date":"2026-03-01","end_date":"2026-03-02"}),
    );
    advance(&s, "2026-03-02T00:00:00Z");
    let failed = s.get(&p);
    assert_eq!(failed["status"], "draft");
    assert!(failed["issue_failed_at"].is_string());
    assert_eq!(failed["customer_balance_transactions"], json!([]));
    bad(&s, &format!("{p}/issue"), Value::Null);
    s.delete(&format!("{p}/invoice_line_items/{}", id(&line)));
    let fixed = s.get(&p);
    assert_eq!(fixed["issue_failed_at"], failed["issue_failed_at"]);
    assert_eq!(fixed["status"], "issued");
    assert_eq!(fixed["amount_due"], "12.00");
}
