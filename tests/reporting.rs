//! Offline reporting fixtures and local HTTP workflows over the shared SQLite runtime.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[allow(dead_code)]
#[path = "ledger/server.rs"]
mod server;
#[path = "vcr/strict.rs"]
mod strict;
use orb_twin::{http, rating, reporting, runtime};
use serde_json::{Value, json};
use server::Server;
include!(concat!(env!("OUT_DIR"), "/routes.rs"));

use chrono::NaiveDate as Date;
use reporting::{Axis, Receivable, Transition, aging, record, report};

fn day(s: &str) -> Date {
    s.parse().unwrap()
}
fn advance(s: &Server, to: &str) {
    s.control(json!({"op":"advance","to":to}));
}
fn ok(s: &Server, path: &str, body: Value) -> Value {
    s.call("POST", path, body, &[], 200).body
}
fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap()
}

fn post(s: &Server, key: &str, line: Value) -> anyhow::Result<bool> {
    s.runtime()
        .transaction(|state| record(state, key.to_owned(), serde_json::from_value(line)?))
}

fn line(name: &str, service: Value) -> Value {
    json!({"id":name,"currency":"USD","start":"2026-04-01","end":"2026-05-01",
        "dimensions":{"customer":"c","invoice":name,"item":"calls","plan":"basic","subscription_plan":"basic","price":name},
        "service":service})
}

fn run(s: &Server, start: &str, end: &str, monthly: bool, axes: &[Axis]) -> Value {
    s.runtime()
        .read(|state| report(state, "USD", day(start), day(end), monthly, axes))
        .unwrap()
}

fn fixed() -> Value {
    let mut v = line("fixed", json!({"kind":"fixed","amount":"300"}));
    v["bills"] = json!([{"net":"300","invoice_date":"2026-04-01"}]);
    v
}

#[test]
fn separate_obligations_drawdown_expiry_and_final_convergence() {
    let s = Server::open(None);
    advance(&s, "2026-05-05T00:00:00Z");
    post(&s, "fixed", fixed()).unwrap();
    let mut arrears = line(
        "arrears",
        json!({"kind":"usage","days":{"2026-04-04":"90"}}),
    );
    arrears["dimensions"]["metric"] = json!("events");
    post(&s, "draft", arrears.clone()).unwrap();
    let mut block = line(
        "purchase",
        json!({"kind":"prepaid","basis":"0.50","units":"100","draws":{"2026-04-10":"40"},"expiry":"2026-04-30"}),
    );
    block["dimensions"]["block"] = json!("b");
    block["bills"] =
        json!([{"net":"25","invoice_date":"2026-04-01"},{"net":"25","invoice_date":"2026-04-25"}]);
    post(&s, "fund", block.clone()).unwrap();
    block["service"]["draws"]["2026-04-11"] = json!("61");
    assert!(post(&s, "bad", block).is_err());
    let view = run(
        &s,
        "2026-04-01",
        "2026-04-11",
        true,
        &[
            Axis::Customer,
            Axis::Item,
            Axis::Invoice,
            Axis::Metric,
            Axis::Block,
        ],
    );
    assert_eq!(
        view["totals"],
        json!({"recognized":"210.00","deferred":"230.00","unbilled":"90.00","billed":"325.00"})
    );
    assert_eq!(view["rows"].as_array().unwrap().len(), 3);
    assert_eq!(
        run(&s, "2026-04-01", "2026-05-01", false, &[])["totals"]["deferred"],
        "30.00"
    );
    arrears["bills"] = json!([{"net":"90","invoice_date":"2026-05-01"}]);
    post(&s, "issue", arrears).unwrap();
    let end = run(&s, "2026-04-01", "2026-05-02", true, &[]);
    assert_eq!(
        end["totals"],
        json!({"recognized":"440.00","deferred":"0.00","unbilled":"0.00","billed":"440.00"})
    );
    assert_eq!(end["rows"][1]["recognized"], "30.00");
}

#[test]
fn locked_revision_is_signed_once_and_survives_restart_and_restore() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("journal.sqlite");
    let settings = json!({"timezone":"America/Los_Angeles","keys":[common::KEY,"twin-limited"],"permissions":{"twin-limited":{"resources":{"invoices":"write"}}}});
    let launch = || {
        let s = control::Client::launch(
            Some(&path),
            json!({"run":"locks","account":"synthetic","mode":"test"}),
        );
        s.ok(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
        s
    };
    let s = launch();
    let action =
        |s: &control::Client, action: Value| s.call(json!({"op":"reporting","action":action}));
    let post = |s: &control::Client, source: &str, line: Value| {
        action(s, json!({"kind":"record","source":source,"line":line}))
    };
    let run = |s: &control::Client, start: &str, end: &str, monthly: bool, axes: &[Axis]| {
        action(
            s,
            json!({"kind":"report","start":start,"end":end,"currency":"USD","monthly":monthly,"axes":axes}),
        )
    };
    let advance = |s: &control::Client, to: &str| s.ok(json!({"op":"advance","to":to}));
    let lock = |s: &control::Client, d: &str, t: Transition, key: &str| {
        action(s, json!({"kind":"lock","month":d,"status":t,"key":key}))
    };
    let april = "2026-04-01";
    let may = "2026-05-01";
    advance(&s, "2026-05-01T06:59:59Z");
    assert_eq!(post(&s, "orig", fixed())["recorded"], true);
    assert_eq!(
        lock(&s, april, Transition::Pending, common::KEY),
        json!({"error":"control_rejected"})
    );
    assert_eq!(action(&s, json!({"kind":"history"})), json!([]));
    advance(&s, "2026-05-01T07:00:00Z");
    assert_eq!(
        lock(&s, april, Transition::Pending, "twin-limited"),
        json!({"error":"control_rejected"})
    );
    assert_eq!(action(&s, json!({"kind":"history"})), json!([]));
    assert_eq!(
        lock(&s, april, Transition::Pending, common::KEY)[0]["status"],
        "pending"
    );
    assert_eq!(
        s.twin
            .call(
                "/customers",
                common::Options {
                    method: "POST",
                    body: Some(json!({"name":"Q","email":"q@example.invalid"})),
                    ..Default::default()
                }
            )
            .status,
        201
    );
    assert_eq!(
        lock(&s, april, Transition::Closed, common::KEY)["error"],
        "control_rejected"
    );
    s.ok(json!({"op":"drain","limit":1000}));
    assert_eq!(
        lock(&s, april, Transition::Closed, common::KEY)[1]["status"],
        "closed"
    );
    let axes = [
        Axis::Customer,
        Axis::Plan,
        Axis::SubscriptionPlan,
        Axis::Price,
        Axis::CreditNote,
    ];
    let closed = run(&s, april, may, false, &axes);
    s.ok(json!({"op":"checkpoint","label":"closed"}));
    let mut adjusted = fixed();
    adjusted["notes"] = json!([{"id":"cn","date":"2026-04-19","net":"30"}]);
    assert_eq!(post(&s, "note", adjusted.clone())["recorded"], true);
    assert_eq!(post(&s, "note", adjusted.clone())["recorded"], false);
    assert_eq!(post(&s, "note", fixed())["error"], "control_rejected");
    drop(s);
    let s = launch();
    assert_eq!(closed, run(&s, april, may, false, &axes));
    let catchup = run(&s, may, "2026-05-02", false, &axes);
    assert_eq!(catchup["events"].as_array().unwrap().len(), 1);
    let event = &catchup["events"][0];
    assert_eq!(event["date"], may);
    assert_eq!(event["recognized"], "-30.00");
    assert_eq!(event["billed"], "-30.00");
    assert_eq!(event["catch_up"], true);
    assert_eq!(event["original_dates"].as_array().unwrap().len(), 30);
    assert_eq!(catchup["rows"][0]["dimensions"]["credit_note"], "cn");
    s.ok(json!({"op":"restore","label":"closed"}));
    assert_eq!(post(&s, "note", adjusted)["recorded"], true);
    assert_eq!(catchup, run(&s, may, "2026-05-02", false, &axes));
    advance(&s, "2026-07-01T12:00:00Z");
    lock(&s, "2026-06-01", Transition::Pending, common::KEY);
    lock(&s, "2026-06-01", Transition::Closed, common::KEY);
    lock(&s, april, Transition::Open, common::KEY);
    let log = action(&s, json!({"kind":"history"}));
    assert_eq!(log[4]["sequence_number"], 5);
    assert_eq!(log[4]["first_open"], april);
    s.ok(json!({"op":"revoke","key":common::KEY}));
    assert_eq!(
        lock(&s, april, Transition::Pending, common::KEY)["error"],
        "control_rejected"
    );
    assert_eq!(action(&s, json!({"kind":"history"})), log);
    assert_eq!(
        post(
            &s,
            "reopened",
            line("extra", json!({"kind":"implementation","amount":"8"}))
        )["recorded"],
        true
    );
    assert_eq!(
        run(&s, april, may, true, &[])["totals"]["recognized"],
        "308.00"
    );
}

#[allow(dead_code)]
#[path = "webhooks/receiver.rs"]
mod receiver;
#[path = "reporting/self_service.rs"]
mod self_service;

#[test]
fn adjustments_earned_on_their_own_dates_and_separate_currencies() {
    let s = Server::open(None);
    advance(&s, "2026-05-01T00:00:00Z");
    let mut cancelled = fixed();
    cancelled["notes"] =
        json!([{"id":"cn","date":"2026-04-16","net":"150","cancellation":"2026-04-16"}]);
    post(&s, "cancel", cancelled).unwrap();
    let mut ignored = fixed();
    ignored["id"] = json!("foreign");
    ignored["currency"] = json!("EUR");
    post(&s, "eur", ignored).unwrap();
    for monthly in [false, true] {
        let eur = report_action(
            &s,
            json!({"kind":"report","currency":"EUR","start":"2026-04-01",
            "end":"2026-05-01","monthly":monthly,"axes":["invoice"]}),
        );
        assert_eq!(eur["currency"], "EUR");
        assert_eq!(
            eur["totals"],
            json!({"recognized":"300.00","billed":"300.00","deferred":"0.00","unbilled":"0.00"})
        );
        assert_eq!(
            eur["rows"].as_array().unwrap().len(),
            if monthly { 1 } else { 30 }
        );
    }
    let mut free = line(
        "trial",
        json!({"kind":"prepaid","basis":"0","units":"10","draws":{"2026-04-03":"9"},"expiry":null}),
    );
    free["dimensions"]["block"] = json!("free");
    free["dimensions"]
        .as_object_mut()
        .unwrap()
        .remove("invoice");
    post(&s, "free", free).unwrap();
    let mut discount = line(
        "discount",
        json!({"kind":"discounted","days":{"2026-04-01":"4","2026-04-02":"16"},"percent":"25","discount":"5"}),
    );
    let price = json!({"id":"cash","currency":"USD","price_type":"usage_price"});
    let gross = rating::decimal(&json!("20")).unwrap();
    let rated = rating::adjust(
        vec![rating::Line::new(&price, gross.clone(), gross)],
        &[
            json!({"adjustment_type":"percentage_discount","percentage_discount":0.25}),
            json!({"adjustment_type":"amount_discount","currency":"USD","amount_discount":"5"}),
        ],
    )
    .unwrap();
    let net = rating::display(&rated[0].adjusted_subtotal);
    assert_eq!(net, "11.25");
    discount["bills"] = json!([{"invoice_date":"2026-04-30","net":net}]);
    post(&s, "discount", discount).unwrap();
    for key in ["a", "b"] {
        post(
            &s,
            key,
            line(key, json!({"kind":"minimum","shortfall":"10","lines":2})),
        )
        .unwrap();
    }
    let before = run(&s, "2026-04-01", "2026-04-02", false, &[]);
    assert_eq!(
        before["totals"]["recognized"],
        "10.3333333333333333333333333333"
    );
    let after = run(&s, "2026-04-01", "2026-05-01", true, &[]);
    assert_eq!(
        after["totals"],
        json!({"recognized":"171.25","billed":"161.25","deferred":"0.00","unbilled":"10.00"})
    );
}

#[test]
fn customer_local_aging_boundaries_partial_credits_and_retroactive_receipts() {
    let mut docs = vec![];
    for (days, bucket) in [
        (0, "current"),
        (1, "1-30"),
        (30, "1-30"),
        (31, "31-60"),
        (60, "31-60"),
        (61, "61-90"),
        (90, "61-90"),
        (91, "91+"),
    ] {
        let due = day("2026-03-08") - chrono::Days::new(days);
        let doc = json!({"timezone":"America/Los_Angeles","plan":"p",
          "invoice":{"id":days.to_string(),"status":"synced","currency":"USD","customer":{"id":"a"},
          "invoice_date":"2025-11-01","issued_at":"2025-11-01","due_date":due,"amount_due":"110","subscription":{"id":"s"},
          "payment_failed_at":"2026-01-02T00:00:00Z"},
          "credits":[{"id":"n","created_at":"2026-03-09T06:59:59Z","total":"10"}]});
        let one: Receivable = serde_json::from_value(doc.clone()).unwrap();
        assert_eq!(
            aging(&[one], "USD", day("2026-03-08")).unwrap()["rows"][0]["bucket"],
            bucket
        );
        docs.push(doc);
    }
    docs[0]["payment_received_at"] = json!("2026-03-09T06:59:59Z");
    docs[0]["paid_at"] = json!("2026-03-21T00:00:00Z");
    docs[1]["voided_at"] = json!("2026-03-09T07:00:00Z");
    docs[2]["credits"][0]["total"] = json!("110");
    docs[3]["invoice"]["currency"] = json!("EUR");
    docs[4]["invoice"]["status"] = json!("draft");
    docs[5]["credits"][0]["voided_at"] = json!("2026-03-09T06:59:59Z");
    let docs: Vec<Receivable> = serde_json::from_value(json!(docs)).unwrap();
    assert_eq!(
        aging(&docs, "USD", day("2026-03-07")).unwrap()["rows"]
            .as_array()
            .unwrap()
            .len(),
        6
    );
    let at = aging(&docs, "USD", day("2026-03-08")).unwrap();
    assert_eq!(
        at["totals"],
        json!({"1-30":"100.00","61-90":"210.00","91+":"100.00"})
    );
    assert_eq!(
        aging(&docs, "USD", day("2026-03-09")).unwrap()["rows"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
}

#[test]
fn issued_one_off_excludes_tax_from_revenue_but_includes_it_in_collectible() {
    let s = Server::configured(
        None,
        json!({"providers":{"invoices":{"tax_fraction":"0.10"}}}),
    );
    s.customer("a");
    let item = s.post("/items", json!({"name":"Setup"}));
    let inv=s.post("/invoices",json!({"currency":"USD","external_customer_id":"a","invoice_date":"2026-03-01","net_terms":30,
        "line_items":[{"item_id":id(&item),"name":"Setup","quantity":2,"start_date":"2026-03-01","end_date":"2026-04-01",
        "model_type":"unit","unit_config":{"unit_amount":"6"}}]}));
    let inv = ok(&s, &format!("/invoices/{}/issue", id(&inv)), Value::Null);
    assert_eq!(inv["amount_due"], "13.20");
    let path = format!("/invoices/{}", id(&inv));
    assert_eq!(s.get(&path)["amount_due"], "13.20");
    let ar = |date: &str| report_action(&s, json!({"kind":"aging","currency":"USD","as_of":date}));
    let view = ar("2026-03-31");
    assert_eq!(view["rows"][0]["plan"], Value::Null);
    assert_eq!(view["totals"], json!({"1-30":"13.20"}));
    let import = |source: &str| {
        report_action(
            &s,
            json!({"kind":"invoice_line","source":source,"invoice":id(&inv),"line":id(&inv["line_items"][0]),"implementation":true}),
        )
    };
    assert_eq!(import("issue")["recorded"], true);
    assert_eq!(import("issue")["recorded"], false);
    assert_eq!(
        run(&s, "2026-03-01", "2026-03-02", false, &[])["totals"]["recognized"],
        "12.00"
    );
    advance(&s, "2026-03-15T00:00:00Z");
    let note=s.post("/credit_notes",json!({"reason":"order_change","line_items":[{"invoice_line_item_id":inv["line_items"][0]["id"],"amount":"2"}]}));
    assert_eq!(note["total"], "2.20");
    assert_eq!(s.get(&path)["amount_due"], "11.00");
    assert_eq!(s.get("/credit_notes")["data"][0]["id"], note["id"]);
    assert_eq!(import("credit")["recorded"], true);
    let net = run(&s, "2026-03-01", "2026-04-01", true, &[Axis::CreditNote]);
    assert_eq!(
        net["totals"],
        json!({"billed":"10.00","recognized":"10.00","deferred":"0.00","unbilled":"0.00"})
    );
    assert_eq!(net["rows"][1]["dimensions"]["credit_note"], id(&note));
    advance(&s, "2026-03-25T00:00:00Z");
    ok(
        &s,
        &format!("/invoices/{}/mark_paid", id(&inv)),
        json!({"payment_received_date":"2026-03-20"}),
    );
    assert_eq!(ar("2026-03-14")["totals"], json!({"current":"13.20"}));
    assert_eq!(ar("2026-03-19")["totals"], json!({"current":"11.00"}));
    assert_eq!(ar("2026-03-20")["rows"], json!([]));
    let paid = s.get(&path);
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["payment_received_at"], "2026-03-20T00:00:00Z");
    assert_eq!(paid["paid_at"], "2026-03-25T00:00:00Z");
    let duplicate = s.call(
        "POST",
        &format!("{path}/mark_paid"),
        json!({"payment_received_date":"2026-03-19"}),
        &[],
        400,
    );
    assert_eq!(
        duplicate.body,
        json!({"status":400,"title":"Invalid payment or credit operation",
        "detail":"Invalid payment or credit operation","type":"https://docs.withorb.com/reference/error-responses#400-constraint-violation"})
    );
    assert_eq!(s.get(&path), paid);
    assert_eq!(ar("2026-03-19")["totals"], json!({"current":"11.00"}));
    assert_eq!(import("settled")["recorded"], true);
    assert_eq!(
        run(&s, "2026-03-01", "2026-04-01", true, &[Axis::CreditNote]),
        net
    );
}

fn report_action(s: &Server, action: Value) -> Value {
    s.control(json!({"op":"reporting","action":action}))
}

#[test]
fn historical_simulation_and_fixture_pricing_are_private_and_read_only() {
    let s = Server::open(None);
    let item = s.post("/items", json!({"name":"Calls"}));
    let metric=s.post("/metrics",json!({"name":"Calls","item_id":id(&item),"description":null,"sql":"SELECT SUM(units) FROM events WHERE event_name='call'"}));
    let plan=s.post("/plans",json!({"name":"Current","currency":"USD","prices":[{"price":{"name":"Calls","item_id":id(&item),
        "billable_metric_id":id(&metric),"model_type":"unit","unit_config":{"unit_amount":"2"},"cadence":"monthly"}}]}));
    let price = id(&plan["prices"][0]);
    let mut cohort = vec![];
    let mut paths = vec![];
    for (alias, n) in [("a", 4), ("b", 6)] {
        let path = s.customer(alias);
        s.entry(
            &path,
            json!({"entry_type":"increment","amount":7,"per_unit_cost_basis":"0.25",
           "invoice_settings":{"auto_collection":false,"net_terms":30}}),
        );
        let sub = s.post(
            "/subscriptions",
            json!({"external_customer_id":alias,"plan_id":id(&plan)}),
        );
        cohort.push(sub["id"].clone());
        paths.push(path);
        assert_eq!(
            ok(
                &s,
                "/ingest",
                json!({"events":[{"event_name":"call","idempotency_key":alias,
            "external_customer_id":alias,"timestamp":"2026-03-01T00:00:00Z","properties":{"units":n}}]})
            )["validation_failed"],
            json!([])
        );
    }
    advance(&s, "2026-03-02T00:00:00Z");
    let simulation = json!({"kind":"simulate","name":"Rate comparison","start":"2026-03-01T00:00:00Z","end":"2026-03-02T00:00:00Z",
        "subscriptions":cohort,"scenarios":[{"name":"new","prices":{(price):{"model_type":"unit","unit_config":{"unit_amount":"3"}}}}]});
    let live = || {
        (
            s.get("/invoices"),
            paths.iter().map(|p| s.balance(p)).collect::<Vec<_>>(),
        )
    };
    let before = live();
    assert_eq!(before.0["data"].as_array().unwrap().len(), 2);
    assert!(before.1.iter().all(|v| v["balance"] == 7));
    let bytes = || s.runtime().read(|st| Ok(serde_json::to_vec(st)?)).unwrap();
    let frozen = bytes();
    let compared = report_action(&s, simulation.clone());
    assert_eq!(
        compared["results"][0]["totals"],
        json!([{"currency":"USD","baseline":"20.00","scenario":"30.00","delta":"10.00"}])
    );
    let mut deltas: Vec<_> = compared["results"][0]["customers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["delta"].as_str().unwrap())
        .collect();
    deltas.sort();
    assert_eq!(deltas, ["4.00", "6.00"]);
    assert_eq!(compared, report_action(&s, simulation));
    for (q, n) in [
        ("0", "0.00"),
        ("0.9999", "0.00"),
        ("1", "2.00"),
        ("1.0001", "2.0002"),
        ("4", "8.00"),
        ("9", "8.00"),
        ("9.9999", "8.00"),
        ("10", "10.00"),
        ("10.0001", "10.0001"),
        ("11", "11.00"),
        ("16", "15.00"),
    ] {
        let value = report_action(
            &s,
            json!({"kind":"capped_tiers","quantity":q,"tiers":[
          {"min":"10","unit_price":"1","max_total":"15"},{"min":"1","unit_price":"2","max_total":"8"}]}),
        );
        assert_eq!(value["amount"], n);
    }
    assert_eq!(frozen, bytes());
    assert_eq!(live(), before);
    for path in ["/simulations", "/reports", "/custom_pricing/deploy"] {
        s.call("POST", path, json!({}), &[], 404);
        assert_eq!(live(), before);
    }
}

#[path = "reporting/billing.rs"]
mod billing;

#[test]
fn rounding_reconciles_to_posted_cents_and_invalid_revisions_roll_back() {
    let s = Server::open(None);
    advance(&s, "2026-05-01T00:00:00Z");
    let mut fee = line("short", json!({"kind":"fixed","amount":"10"}));
    fee["end"] = json!("2026-04-04");
    fee["bills"] = json!([{"net":"10","invoice_date":"2026-04-01"}]);
    fee["notes"] =
        json!([{"id":"cancel","date":"2026-04-02","net":"6.67","cancellation":"2026-04-02"}]);
    post(&s, "base", fee.clone()).unwrap();
    let expected = run(&s, "2026-04-01", "2026-04-04", false, &[]);
    assert_eq!(expected["rows"][0]["recognized"], "3.33");
    assert_eq!(expected["rows"][1]["recognized"], "0.00");
    assert_eq!(
        expected["totals"],
        json!({"billed":"3.33","recognized":"3.33","deferred":"0.00","unbilled":"0.00"})
    );
    let before = s.runtime().read(|st| Ok(serde_json::to_vec(st)?)).unwrap();
    for net in ["-1", "6.66", "10.01"] {
        fee["notes"][0]["net"] = json!(net);
        assert!(post(&s, "invalid", fee.clone()).is_err());
    }
    fee["notes"] = json!([]);
    fee["dimensions"]["customer"] = json!("other");
    assert!(post(&s, "invalid", fee).is_err());
    assert!(
        s.runtime()
            .read(|st| report(
                st,
                "USD",
                day("2026-04-01"),
                day("2026-04-04"),
                true,
                &[Axis::Item, Axis::Item]
            ))
            .is_err()
    );
    assert_eq!(
        s.runtime().read(|st| Ok(serde_json::to_vec(st)?)).unwrap(),
        before
    );
}

#[path = "reporting/parity_53.rs"]
mod parity_53;
