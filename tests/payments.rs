//! Synthetic, offline HTTP through exactly the service's generated routes.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[allow(dead_code)]
#[path = "ledger/server.rs"]
mod server;
use orb_twin::{http, payments, runtime};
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
    assert!(private(&s, &key).is_null());
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"},"shipping_address":{"country":"US","postal_code":"10001"}}),
    );
    let issued = s.get(&p);
    assert_eq!(issued["amount_due"], "550.00");
    assert!(issued["payment_attempts"].as_array().unwrap().is_empty());
    let original = private(&s, &key);
    assert_eq!(original["address"]["postal_code"], "10001");
    put(
        &s,
        &c,
        json!({"shipping_address":{"country":"US","postal_code":"12345"}}),
    );
    let n = s.post("/credit_notes", note(&issued, "200"));
    assert_eq!(n["type"], "adjustment");
    assert_eq!(n["line_items"][0]["tax_amounts"][0]["amount"], "20.00");
    assert_eq!(n["total"], "220.00");
    assert_eq!(s.get(&format!("/credit_notes/{}", id(&n))), n);
    assert_eq!(s.get(&p)["amount_due"], "330.00");
    assert_ne!(s.get(&p)["invoice_pdf"], issued["invoice_pdf"]);
    assert_eq!(
        private(&s, &format!("payments.reversal.{}", id(&n)))["context"],
        original
    );
    s.call("POST", "/credit_notes", note(&issued, "300.01"), &[], 400);
    let v = ok(&s, &format!("{p}/void"), Value::Null);
    assert_eq!(v["status"], "void");
    assert_eq!(
        private(&s, &format!("payments.reversal.{}", id(&v)))["amount"],
        "30.00"
    );
    s.call("POST", &format!("{p}/void"), Value::Null, &[], 400);
    s.call("POST", "/credit_notes", note(&issued, "1"), &[], 400);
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
    assert_eq!(declined["auto_collection"]["num_attempts"], 0);
    assert_eq!(
        s.call("POST", &pay, Value::Null, headers, 200).headers["idempotent-replayed"],
        "true"
    );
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
    let s = Server::configured(None, config(json!(["succeeded"])));
    let c = stripe(&s);
    let p = path(&invoice(&s, "100", false));
    s.call(
        "POST",
        &format!("{p}/regenerate_receipt_pdf"),
        Value::Null,
        &[],
        400,
    );
    let paid = ok(&s, &format!("{p}/pay"), Value::Null);
    assert_eq!(paid["status"], "paid");
    let cash = format!("{c}/balance_transactions");
    let notify = |kind: &str| {
        s.runtime()
            .transaction(|st| payments::notify(st, id(&paid), kind, kind, 20.into()))
            .unwrap()
    };
    notify("dispute");
    notify("dispute");
    assert_eq!(s.get(&cash)["data"], json!([]));
    assert_eq!(s.get(&p), paid);
    advance(&s, "2026-03-02T00:00:00Z");
    let headers = &[("Idempotency-Key", "refund")];
    let refund = || {
        s.call("POST", "/credit_notes", note(&paid, "20"), headers, 201)
            .body
    };
    let n = refund();
    assert_eq!(n["type"], "refund");
    assert_eq!(refund(), n);
    let doc = s.get(&p);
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
    assert_eq!(s.get(&cash)["data"][0]["credit_note"]["id"], n["id"]);
    assert!(private(&s, "payments.notification.cash_return").is_null());
    s.control(json!({"op":"checkpoint","label":"credit"}));
    assert_eq!(invoice(&s, "50", false)["amount_due"], "30.00");
    s.control(json!({"op":"restore","label":"credit"}));
    notify("cash_return");
    assert_eq!(s.get(&c)["balance"], "20.00");
    s.cash(&c, "decrement", "20");
    assert_eq!(invoice(&s, "50", false)["amount_due"], "50.00");
    let regen = ok(&s, &format!("{p}/regenerate_receipt_pdf"), Value::Null);
    assert_ne!(
        regen["payment_attempts"][0]["receipt_pdf"],
        paid["payment_attempts"][0]["receipt_pdf"]
    );
    s.call("POST", &format!("{p}/pay"), Value::Null, &[], 400);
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
