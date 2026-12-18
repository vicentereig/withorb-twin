//! Synthetic, offline HTTP through exactly the service's generated routes.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[allow(dead_code)]
#[path = "ledger/server.rs"]
mod server;
use orb_twin::{
    http, payments,
    providers::{Kind, Queue},
    runtime,
};
use serde_json::{Value, json};
use server::Server;
include!(concat!(env!("OUT_DIR"), "/routes.rs"));

fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap()
}
fn path(v: &Value) -> String {
    format!("/invoices/{}", id(v))
}
fn ok(s: &Server, p: &str, b: Value) -> Value {
    s.call("POST", p, b, &[], 200).body
}
fn advance(s: &Server, to: &str) {
    s.control(json!({"op":"advance","to":to}));
}
fn put(s: &Server, p: &str, b: Value) -> Value {
    s.call("PUT", p, b, &[], 200).body
}
fn private(s: &Server, p: &str) -> Value {
    s.runtime()
        .read(|st| Ok(st.resources.get(p).cloned().unwrap_or_default()))
        .unwrap()
}
fn dispatches(s: &Server, kind: Kind) -> usize {
    s.runtime()
        .read(Queue::load)
        .unwrap()
        .jobs
        .values()
        .filter(|job| job.kind == kind)
        .map(|job| job.attempts.len())
        .sum()
}
// Check the local constraint envelope separately from schema rejection. An
// invalid body could otherwise mask a broken domain guard with the same 400.
fn rejected(s: &Server, target: &str, body: Value, before: &Value) {
    let reply = s.call("POST", target, body, &[], 400);
    assert_eq!(
        reply.body,
        json!({"status":400,
        "type":"https://docs.withorb.com/reference/error-responses#400-constraint-violation",
        "title":"Invalid payment or credit operation","detail":"Invalid payment or credit operation"})
    );
    assert_eq!(s.get(&path(before)), *before);
}
fn invoice(s: &Server, amount: &str, auto: bool) -> Value {
    let it = s.post("/items", json!({"name":"Synthetic"}));
    s.post("/invoices",json!({"external_customer_id":"a","currency":"USD","invoice_date":"2026-03-01",
        "will_auto_issue":true,"net_terms":0,"auto_collection":auto,
        "line_items":[{"item_id":id(&it),"name":"Usage","start_date":"2026-03-01","end_date":"2026-04-01","quantity":1,"model_type":"unit","unit_config":{"unit_amount":amount}}]}))
}
fn note(inv: &Value, amount: &str) -> Value {
    json!({"reason":"order_change","line_items":[{"invoice_line_item_id":inv["line_items"][0]["id"],"amount":amount}]})
}
fn config(outcomes: Value) -> Value {
    json!({"providers":{"payments":{"outcomes":{"pm1":outcomes,"once":["succeeded"],"rejected":["declined"]}},
    "stripe":{"methods":{"legacy":{"cus":[{"external_payment_method_id":"pm1","payment_method_type":"card","default":true},
    {"external_payment_method_id":"pm2","payment_method_type":"us_bank_account"}]}}}}})
}
fn stripe(s: &Server) -> String {
    let c = s.customer("a");
    put(
        s,
        &c,
        json!({"payment_provider":"stripe_charge","payment_provider_id":"cus"}),
    );
    s.call(
        "POST",
        &format!("{c}/sync_payment_methods_from_gateway"),
        Value::Null,
        &[],
        204,
    );
    c
}
fn tax() -> Value {
    json!({"providers":{"tax":{"provider":"stripe","automatic":true,"connected":true,"fraction":"0.10"}}})
}
#[test]
fn tax_address_repair_original_context_and_residual_void() {
    let s = Server::configured(None, tax());
    let c = s.customer("a");
    let draft = invoice(&s, "500", false);
    assert_eq!(draft["status"], "draft");
    assert!(draft["issue_failed_at"].is_string());
    let p = path(&draft);
    let key = format!("payments.tax.{}", id(&draft));
    assert_eq!(s.get(&p), draft);
    assert_eq!(draft["payment_attempts"], json!([]));
    assert_eq!(dispatches(&s, Kind::TaxReport), 0);
    assert_eq!(dispatches(&s, Kind::Charge), 0);
    assert!(private(&s, &key).is_null());
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"},"shipping_address":{"country":"US","postal_code":"10001"}}),
    );
    let issued = s.get(&p);
    assert_eq!(issued["status"], "issued");
    assert_eq!(issued["line_items"][0]["tax_amounts"][0]["amount"], "50.00");
    assert_eq!(dispatches(&s, Kind::TaxReport), 1);
    assert_eq!(issued["amount_due"], "550.00");
    assert!(issued["payment_attempts"].as_array().unwrap().is_empty());
    let original = private(&s, &key);
    assert_eq!(original["address"]["postal_code"], "10001");
    put(
        &s,
        &c,
        json!({"shipping_address":{"country":"US","postal_code":"12345"}}),
    );
    assert_eq!(s.get(&p), issued);
    let n = s.post("/credit_notes", note(&issued, "200"));
    assert_eq!(n["type"], "adjustment");
    assert_eq!(n["line_items"][0]["tax_amounts"][0]["amount"], "20.00");
    assert_eq!(n["total"], "220.00");
    assert_eq!(s.get(&format!("/credit_notes/{}", id(&n))), n);
    assert_eq!(s.get("/credit_notes")["data"], json!([n]));
    let revised = s.get(&p);
    assert_eq!(revised["amount_due"], "330.00");
    assert_ne!(revised["invoice_pdf"], issued["invoice_pdf"]);
    assert_eq!(revised["credit_notes"].as_array().unwrap().len(), 1);
    for field in [
        "id",
        "type",
        "reason",
        "total",
        "memo",
        "credit_note_number",
        "voided_at",
    ] {
        assert_eq!(revised["credit_notes"][0][field], n[field], "{field}");
    }
    assert_eq!(
        s.get("/invoices/summary")["data"][0]["credit_notes"],
        revised["credit_notes"]
    );
    assert_eq!(
        private(&s, &format!("payments.reversal.{}", id(&n)))["context"],
        original
    );
    let mut mixed = note(&issued, "1");
    for field in ["start_date", "end_date"] {
        mixed[field] = json!("2026-03-01");
        mixed["line_items"][0][field] = mixed[field].clone();
    }
    let journal = private(&s, "providers.operations");
    for body in [note(&issued, "300.01"), mixed] {
        rejected(&s, "/credit_notes", body, &revised);
        assert_eq!(s.get("/credit_notes")["data"], json!([n]));
        assert_eq!(private(&s, "providers.operations"), journal);
    }
    let v = ok(&s, &format!("{p}/void"), Value::Null);
    assert_eq!(v["status"], "void");
    assert_eq!(s.get(&p), v);
    assert_eq!(
        private(&s, &format!("payments.reversal.{}", id(&v)))["amount"],
        "30.00"
    );
    assert_eq!(
        private(&s, &format!("payments.reversal.{}", id(&v)))["context"],
        original
    );
    rejected(&s, &format!("{p}/void"), Value::Null, &v);
    rejected(&s, "/credit_notes", note(&issued, "1"), &v);
    assert_eq!(dispatches(&s, Kind::TaxReport), 1);
    assert_eq!(dispatches(&s, Kind::TaxReversal), 2);
}
#[test]
fn manual_decline_and_automatic_retries_survive_restart_and_clock_jump() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("test.db");
    let settings = config(json!(["declined", "declined", "declined", "declined"]));
    let s = Server::configured(Some(&db), settings.clone());
    stripe(&s);
    let manual = invoice(&s, "10", false);
    let pay = format!("{}/pay", path(&manual));
    let headers = &[("Idempotency-Key", "once")];
    let declined = s.call("POST", &pay, Value::Null, headers, 200).body;
    assert_eq!(declined["status"], "issued");
    assert_eq!(declined["payment_attempts"][0]["succeeded"], false);
    assert!(declined["payment_attempts"][0]["receipt_pdf"].is_null());
    assert_eq!(declined["auto_collection"]["num_attempts"], 0);
    assert_eq!(s.get(&path(&manual)), declined);
    let replay = s.call("POST", &pay, Value::Null, headers, 200);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, declined);
    assert_eq!(s.get(&path(&manual)), declined);
    let conflict = s.call(
        "POST",
        &pay,
        json!({"shared_payment_token_id":"once"}),
        headers,
        409,
    );
    assert_eq!(conflict.headers["idempotency-key"], "once");
    assert_eq!(
        conflict.body,
        json!({"status":409,
        "type":"https://docs.withorb.com/reference/error-responses#409-resource-conflict",
        "title":"Request key already in use","detail":"Request key already in use"})
    );
    assert_eq!(s.get(&path(&manual)), declined);
    assert_eq!(dispatches(&s, Kind::Charge), 1);
    let p = path(&invoice(&s, "10", true));
    assert_eq!(
        s.get(&p)["auto_collection"]["next_attempt_at"],
        "2026-03-02T00:00:00Z"
    );
    s.control(json!({"op":"checkpoint","label":"decline"}));
    drop(s);
    let s = Server::configured(Some(&db), settings);
    advance(&s, "2026-03-11T00:00:00Z");
    let exhausted = s.get(&p);
    let ac = &exhausted["auto_collection"];
    assert_eq!(ac["num_attempts"], 4);
    assert_eq!(ac["next_attempt_at"], Value::Null);
    assert_eq!(exhausted["status"], "issued");
    let times = exhausted["payment_attempts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["created_at"].clone())
        .collect::<Vec<_>>();
    assert_eq!(
        times,
        json!([
            "2026-03-10T00:00:00Z",
            "2026-03-05T00:00:00Z",
            "2026-03-02T00:00:00Z",
            "2026-03-01T00:00:00Z"
        ])
        .as_array()
        .unwrap()
        .clone()
    );
    assert_eq!(s.get(&path(&manual)), declined);
    s.control(json!({"op":"restore","label":"decline"}));
    for day in [2, 5, 10, 11] {
        advance(&s, &format!("2026-03-{day:02}T00:00:00Z"));
    }
    assert_eq!(s.get(&p), exhausted);
}

#[test]
fn dispute_and_refund_do_not_return_provider_cash() {
    let s = Server::configured(None, config(json!(["declined", "succeeded"])));
    let c = stripe(&s);
    let p = path(&invoice(&s, "100", true));
    let declined = s.get(&p);
    rejected(
        &s,
        &format!("{p}/regenerate_receipt_pdf"),
        Value::Null,
        &declined,
    );
    let paid = ok(&s, &format!("{p}/pay"), Value::Null);
    assert_eq!(paid["status"], "paid");
    assert_eq!(s.get(&p), paid);
    assert_eq!(paid["payment_attempts"][1], declined["payment_attempts"][0]);
    let cash = format!("{c}/balance_transactions");
    let schedule = format!("payments.schedule.{}", id(&paid));
    let closed = private(&s, &schedule);
    assert_eq!(closed["dunning_schedule"]["status"], "paid");
    let notify = |kind: &str| {
        s.control(json!({"op":"payment","action":{"kind":"notification",
            "invoice":id(&paid),"category":kind,"event":kind,"amount":"20.00"}}));
        // A dropped notification would also leave the public balances unchanged.
        assert_eq!(
            private(&s, &format!("payments.notification.{kind}")),
            json!({"invoice_id":id(&paid),"kind":kind,"amount":"20.00","currency":"USD"})
        );
        assert_eq!(private(&s, &schedule), closed);
    };
    for _ in 0..2 {
        notify("dispute");
        assert_eq!(s.get(&cash)["data"], json!([]));
        assert_eq!(s.get(&c)["balance"], "0.00");
        assert_eq!(s.get(&p), paid);
    }
    advance(&s, "2026-03-02T00:00:00Z");
    let headers = &[("Idempotency-Key", "refund")];
    let refund = || s.call("POST", "/credit_notes", note(&paid, "20"), headers, 201);
    let n = refund().body;
    assert_eq!(n["type"], "refund");
    assert_eq!(n["total"], "20.00");
    let doc = s.get(&p);
    let history = s.get(&cash);
    assert_eq!(s.get(&format!("/credit_notes/{}", id(&n))), n);
    let replay = refund();
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, n);
    assert_eq!(s.get(&p), doc);
    assert_eq!(s.get("/credit_notes")["data"], json!([n]));
    assert_eq!(doc["credit_notes"][0]["id"], n["id"]);
    for f in [
        "status",
        "paid_at",
        "amount_due",
        "invoice_pdf",
        "payment_received_at",
        "payment_attempts",
        "customer_balance_transactions",
    ] {
        assert_eq!(doc[f], paid[f]);
    }
    assert_eq!(s.get(&c)["balance"], "20.00");
    assert_eq!(s.get(&cash), history);
    assert_eq!(history["data"].as_array().unwrap().len(), 1);
    let row = &history["data"][0];
    assert_eq!(row["credit_note"]["id"], n["id"]);
    assert_eq!(row["invoice"]["id"], paid["id"]);
    assert_eq!(row["type"], "increment");
    assert_eq!(row["amount"], "20.00");
    assert_eq!(row["ending_balance"], "20.00");
    assert!(private(&s, "payments.notification.cash_return").is_null());
    s.control(json!({"op":"checkpoint","label":"credit"}));
    assert_eq!(
        s.get(&path(&invoice(&s, "50", false)))["amount_due"],
        "30.00"
    );
    s.control(json!({"op":"restore","label":"credit"}));
    notify("cash_return");
    assert_eq!(s.get(&p), doc);
    assert_eq!(s.get(&cash), history);
    assert_eq!(s.get(&c)["balance"], "20.00");
    let debit = s.cash(&c, "decrement", "20");
    assert_eq!(s.get(&cash)["data"][0], debit);
    assert_eq!(s.get(&c)["balance"], "0.00");
    assert_eq!(s.get(&p), doc);
    assert_eq!(
        s.get(&path(&invoice(&s, "50", false)))["amount_due"],
        "50.00"
    );
    let regen = ok(&s, &format!("{p}/regenerate_receipt_pdf"), Value::Null);
    assert_ne!(
        regen["payment_attempts"][0]["receipt_pdf"],
        paid["payment_attempts"][0]["receipt_pdf"]
    );
    assert_eq!(s.get(&p), regen);
    rejected(&s, &format!("{p}/pay"), Value::Null, &regen);
    assert_eq!(dispatches(&s, Kind::Charge), 2);
}
#[path = "payments/boundaries.rs"]
mod boundaries;
#[path = "payments/integration.rs"]
mod integration;
#[allow(dead_code)]
#[path = "webhooks/receiver.rs"]
mod receiver;

#[path = "payments/review.rs"]
mod review;

#[path = "payments/rounding.rs"]
mod rounding;

#[path = "payments/parity_49.rs"]
mod parity_49;
#[path = "vcr/strict.rs"]
mod strict;
