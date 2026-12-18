//! HTTP regressions from the independent payment review.
use super::*;

#[test]
fn review21_rejected_token_during_dunning() {
    let mut settings = config(json!(["declined", "declined", "succeeded"]));
    settings["providers"]["payments"]["outcomes"]["rejected"] = json!(["declined", "declined"]);
    let s = Server::configured(None, settings);
    stripe(&s);
    let p = path(&invoice(&s, "25", true));
    assert_eq!(s.get(&p)["auto_collection"]["num_attempts"], 1);
    let failed = ok(
        &s,
        &format!("{p}/pay"),
        json!({"shared_payment_token_id":"rejected"}),
    );
    assert_eq!(failed["status"], "issued");
    assert_eq!(failed["payment_attempts"][0]["succeeded"], false);
    advance(&s, "2026-03-11T00:00:00Z");
    let later = s.get(&p);
    assert!(failed["auto_collection"]["next_attempt_at"].is_null());
    assert!(private(&s, &format!("payments.application.{}", id(&later))).is_null());
    assert_eq!(
        private(&s, &format!("payments.schedule.{}", id(&later)))["dunning_schedule"]["status"],
        "exhausted"
    );
    assert_eq!(later["payment_attempts"], failed["payment_attempts"]);
    assert_eq!(later["status"], "issued");
}

#[test]
fn review21_discounted_full_credit() {
    let s = Server::open(None);
    s.customer("a");
    let it = s.post("/items", json!({"name":"A"}));
    let doc=s.post("/invoices",json!({"external_customer_id":"a","currency":"USD","invoice_date":"2026-03-01",
        "will_auto_issue":true,"discount":{"discount_type":"percentage","percentage_discount":0.2},
        "line_items":[{"item_id":id(&it),"name":"Usage","start_date":"2026-03-01","end_date":"2026-04-01","quantity":1,"model_type":"unit","unit_config":{"unit_amount":"100"}}]}));
    assert_eq!(doc["amount_due"], "80.00");
    s.call("POST", "/credit_notes", note(&doc, "80.01"), &[], 400);
    assert_eq!(s.get(&path(&doc)), doc);
    let n = s.post("/credit_notes", note(&doc, "80"));
    assert_eq!(s.get(&path(&doc))["status"], "paid");
    assert_eq!(s.get(&format!("/credit_notes/{}", id(&n))), n);
    assert_eq!(n["total"], "80.00");
    assert_eq!(n["subtotal"], doc["subtotal"]);
    assert_eq!(n["discounts"][0]["discount_type"], "percentage");
    assert_eq!(n["discounts"][0]["percentage_discount"], json!(0.2));
    assert_eq!(n["discounts"][0]["amount_applied"], "20.00");
    assert_eq!(n["line_items"][0]["subtotal"], "100.00");
}

#[test]
fn review21_no_new_charge_after_manual_refund() {
    let s = Server::open(None);
    let c = s.customer("a");
    let item = s.post("/items", json!({"name":"Seat"}));
    let plan=s.post("/plans",json!({"name":"Plan","currency":"USD","prices":[{"price":{"name":"Seat","item_id":id(&item),"cadence":"monthly","model_type":"unit","unit_config":{"unit_amount":"31"},"fixed_price_quantity":1,"billed_in_advance":true}}]}));
    let sub = s.post(
        "/subscriptions",
        json!({"external_customer_id":"a","plan_id":id(&plan),"auto_issuance":true}),
    );
    let p = path(&s.get("/invoices")["data"][0]);
    let paid = ok(
        &s,
        &format!("{p}/mark_paid"),
        json!({"payment_received_date":"2026-03-01"}),
    );
    let n = s.post("/credit_notes", note(&paid, "31"));
    assert_eq!(n["type"], "refund");
    assert_eq!(s.get(&c)["balance"], "31.00");
    advance(&s, "2026-03-11T00:00:00Z");
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"immediate"}),
    );
    let bills = s.get("/invoices");
    assert_eq!(
        bills["data"][0]["credit_notes"].as_array().unwrap().len(),
        1
    );
    assert_eq!(s.get(&c)["balance"], "31.00");
    assert_eq!(bills["data"].as_array().unwrap().len(), 1);
}

#[test]
fn review21_reduced_retry_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("test.db");
    let mut cfg = config(json!(["declined", "succeeded"]));
    cfg["providers"]["tax"] = tax()["providers"]["tax"].clone();
    let s = Server::configured(Some(&db), cfg.clone());
    let c = stripe(&s);
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"}}),
    );
    let inv = invoice(&s, "10", true);
    let p = path(&inv);
    assert_eq!(s.get(&p)["payment_attempts"][0]["amount"], "11.00");
    s.post("/credit_notes", note(&inv, "6"));
    drop(s);
    let s = Server::configured(Some(&db), cfg);
    advance(&s, "2026-03-11T00:00:00Z");
    let paid = s.get(&p);
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["payment_attempts"].as_array().unwrap().len(), 2);
    assert_eq!(paid["payment_attempts"][0]["amount"], "4.40");
    assert_eq!(paid["payment_attempts"][1]["amount"], "11.00");
    s.call("POST", "/credit_notes", note(&paid, "4.01"), &[], 400);
    assert_eq!(s.get(&p), paid);
    assert_eq!(s.post("/credit_notes", note(&paid, "4"))["total"], "4.40");
    assert_eq!(s.get(&c)["balance"], "4.40");
}

#[test]
fn review21_taxed_topup() {
    let mut cfg = config(json!(["succeeded"]));
    cfg["providers"]["tax"] = tax()["providers"]["tax"].clone();
    let s = Server::configured(None, cfg);
    let c = stripe(&s);
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"}}),
    );
    assert_eq!(invoice(&s, "2", false)["total"], "2.20");
    s.entry(&c, json!({"entry_type":"increment","amount":6}));
    s.post(
        &format!("{c}/credits/top_ups"),
        json!({"currency":"credits","amount":"10","threshold":"5","per_unit_cost_basis":"0.20",
    "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":true}}),
    );
    s.entry(&c, json!({"entry_type":"decrement","amount":1}));
    let paid = &s.get("/invoices?status=paid")["data"][0];
    let report = private(&s, &format!("payments.tax.{}", id(paid)));
    assert_eq!(report["lines"][0]["id"], paid["line_items"][0]["id"]);
    assert_eq!(report["lines"][0]["quantity"], 10);
    assert_eq!(report["lines"][0]["amount"], "2.00");
    assert_eq!(paid["total"], "2.20");
    assert_eq!(paid["payment_attempts"][0]["amount"], "2.20");
    assert_eq!(paid["line_items"][0]["tax_amounts"][0]["amount"], "0.20");
    assert_eq!(s.balance(&c)["balance"], 15);
}

#[test]
fn review21_void_during_dunning() {
    let s = Server::configured(None, config(json!(["declined", "succeeded"])));
    let c = stripe(&s);
    s.cash(&c, "decrement", "4");
    let inv = invoice(&s, "12", true);
    let p = path(&inv);
    assert_eq!(s.get(&p)["payment_attempts"][0]["amount"], "16.00");
    s.post("/credit_notes", note(&inv, "6"));
    assert_eq!(s.get(&p)["amount_due"], "10.00");
    ok(&s, &format!("{p}/void"), Value::Null);
    advance(&s, "2026-03-11T00:00:00Z");
    let v = s.get(&p);
    assert_eq!(v["status"], "void");
    assert_eq!(v["payment_attempts"].as_array().unwrap().len(), 1);
    assert_eq!(s.get(&c)["balance"], "-4.00");
}

#[test]
fn review21_void_adjustment_after_released_cash_is_spent() {
    let s = Server::open(None);
    let c = s.customer("a");
    s.cash(&c, "increment", "5");
    let inv = invoice(&s, "10", false);
    assert_eq!(inv["amount_due"], "5.00");
    let n = s.post("/credit_notes", note(&inv, "7"));
    assert_eq!(s.get(&path(&inv))["amount_due"], "0.00");
    assert_eq!(s.get(&c)["balance"], "2.00");
    let second = invoice(&s, "2", false);
    assert_eq!(second["amount_due"], "0.00");
    assert_eq!(s.get(&c)["balance"], "0.00");
    s.control(json!({"op":"payment","action":{"kind":"void_adjustment","note":id(&n)}}));
    let reopened = s.get(&path(&inv));
    assert_eq!(
        reopened["customer_balance_transactions"][4]["amount"],
        "3.00"
    );
    assert_eq!(s.get(&path(&second)), second);
    assert_eq!(s.get(&c)["balance"], "0.00");
    assert_eq!(reopened["amount_due"], "7.00");
}

#[test]
fn review21_tax_missing_address_does_not_fund() {
    let mut cfg = config(json!(["succeeded"]));
    cfg["providers"]["tax"] = tax()["providers"]["tax"].clone();
    let s = Server::configured(None, cfg);
    let c = stripe(&s);
    s.entry(&c, json!({"entry_type":"increment","amount":6}));
    s.post(
        &format!("{c}/credits/top_ups"),
        json!({"currency":"credits","amount":"10","threshold":"5","per_unit_cost_basis":"0.20",
    "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":true}}),
    );
    s.entry(&c, json!({"entry_type":"decrement","amount":1}));
    let paid = s.get("/invoices?status=paid");
    let draft = &s.get("/invoices?status=draft")["data"][0];
    assert!(draft["issue_failed_at"].is_string());
    assert_eq!(draft["payment_attempts"], json!([]));
    assert!(private(&s, &format!("payments.tax.{}", id(draft))).is_null());
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
    assert_eq!(paid["data"], json!([]));
    assert_eq!(s.balance(&c)["balance"], 5);
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"}}),
    );
    assert_eq!(
        s.get("/invoices?status=paid")["data"][0]["payment_attempts"][0]["amount"],
        "2.20"
    );
    assert_eq!(s.get(&path(draft))["status"], "paid");
    assert_eq!(s.invoices().len(), 1);
    assert_eq!(s.balance(&c)["balance"], 15);
}

#[test]
fn rejected_token_before_first_due_date_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("token.sqlite");
    let cfg = config(json!(["declined", "succeeded"]));
    let s = Server::configured(Some(&db), cfg.clone());
    let c = stripe(&s);
    let purchase = s.entry(&c,json!({"entry_type":"increment","amount":10,"per_unit_cost_basis":"0.20",
        "invoice_settings":{"require_successful_payment":true,"net_terms":3,"auto_collection":true}}));
    let p = path(&purchase["created_invoices"][0]);
    let issued = s.get(&p);
    assert_eq!(issued["due_date"], "2026-03-03T00:00:00Z");
    assert_eq!(
        issued["auto_collection"]["next_attempt_at"],
        issued["due_date"]
    );
    assert_eq!(issued["payment_attempts"], json!([]));
    s.control(json!({"op":"checkpoint","label":"before_token"}));
    let failed = ok(
        &s,
        &format!("{p}/pay"),
        json!({"shared_payment_token_id":"rejected"}),
    );
    assert!(failed["auto_collection"]["next_attempt_at"].is_null());
    assert_eq!(s.get(&p), failed);
    drop(s);
    let s = Server::configured(Some(&db), cfg);
    advance(&s, "2026-03-15T00:00:00Z");
    assert_eq!(s.get(&p), failed);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
    assert_eq!(dispatches(&s, Kind::Charge), 1);

    // Control branch with the same synced card, without the token failure.
    s.control(json!({"op":"restore","label":"before_token"}));
    advance(&s, "2026-03-02T23:59:59Z");
    assert_eq!(s.get(&p), issued);
    assert_eq!(dispatches(&s, Kind::Charge), 0);
    advance(&s, "2026-03-03T00:00:00Z");
    let declined = s.get(&p);
    assert_eq!(
        declined["payment_attempts"][0]["created_at"],
        issued["due_date"]
    );
    assert_eq!(
        declined["auto_collection"]["next_attempt_at"],
        "2026-03-04T00:00:00Z"
    );
    advance(&s, "2026-03-04T00:00:00Z");
    assert_eq!(s.get(&p)["status"], "paid");
    assert_eq!(s.balance(&c)["balance"], 10);
    assert_eq!(dispatches(&s, Kind::Charge), 2);
}

#[test]
fn scheduled_purchase_repair_partial_refund_and_deletion_use_original_tax() {
    let s = Server::configured(None, tax());
    let c = s.customer("a");
    s.cash(&c, "increment", "1");
    let purchase = s.entry(&c,json!({"entry_type":"increment","amount":10,"per_unit_cost_basis":"0.20",
        "invoice_settings":{"invoice_date":"2026-03-02","require_successful_payment":true,"net_terms":0,"auto_collection":false}}));
    let p = path(&purchase["created_invoices"][0]);
    advance(&s, "2026-03-03T00:00:00Z");
    assert!(s.get(&p)["issue_failed_at"].is_string());
    assert_eq!(s.get(&c)["balance"], "1.00");
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
    put(
        &s,
        &c,
        json!({"shipping_address":{"country":"US","postal_code":"90001"}}),
    );
    let issued = s.get(&p);
    assert_eq!(issued["amount_due"], "1.20");
    assert_eq!(issued["shipping_address"]["postal_code"], "90001");
    assert_eq!(
        issued["line_items"][0]["id"],
        purchase["created_invoices"][0]["line_items"][0]["id"]
    );
    let original = private(&s, &format!("payments.tax.{}", id(&issued)));
    assert_eq!(original["address"]["postal_code"], "90001");
    ok(
        &s,
        &format!("{p}/mark_paid"),
        json!({"payment_received_date":"2026-03-03"}),
    );
    assert_eq!(s.balance(&c)["balance"], 10);
    put(
        &s,
        &c,
        json!({"shipping_address":{"country":"US","postal_code":"10001"}}),
    );
    let first = s.post("/credit_notes", note(&issued, "0.55"));
    assert_eq!(first["total"], "0.61");
    s.delete(&format!("/credit_blocks/{}", id(&purchase["credit_block"])));
    let last = &s.get(&p)["credit_notes"][1];
    let last = s.get(&format!("/credit_notes/{}", id(last)));
    assert_eq!(last["subtotal"], "1.45");
    assert_eq!(last["total"], "1.59");
    for (n, tax) in [(&first, "0.06"), (&last, "0.14")] {
        assert_eq!(n["line_items"][0]["tax_amounts"][0]["amount"], tax);
        let reversal = private(&s, &format!("payments.reversal.{}", id(n)));
        assert_eq!(reversal["amount"], tax);
        assert_eq!(reversal["context"], original);
    }
    assert_eq!(s.get(&c)["balance"], "2.20");
    assert_eq!(s.balance(&c)["balance"], 0);
    s.call("POST", "/credit_notes", note(&issued, "0.01"), &[], 400);
}

#[test]
fn deactivating_failed_top_up_cancels_the_draft_before_repair() {
    let mut cfg = config(json!(["succeeded"]));
    cfg["providers"]["tax"] = tax()["providers"]["tax"].clone();
    let s = Server::configured(None, cfg);
    let c = stripe(&s);
    let p = format!("{c}/credits/top_ups");
    let rule = s.post(&p,json!({"currency":"credits","amount":"10","threshold":"5","per_unit_cost_basis":"0.20",
        "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":true}}));
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
    s.delete(&format!("{p}/{}", id(&rule)));
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"}}),
    );
    advance(&s, "2026-03-12T00:00:00Z");
    assert!(s.invoices().is_empty());
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    assert_eq!(s.balance(&c)["balance"], 0);
}

#[test]
fn partial_percentage_reversals_share_discount_and_tax_cents() {
    let s = Server::configured(None, tax());
    let c = s.customer("a");
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"}}),
    );
    let item = s.post("/items", json!({"name":"A"}));
    let line = json!({"item_id":id(&item),"name":"Usage","start_date":"2026-03-01","end_date":"2026-04-01","quantity":1,"model_type":"unit","unit_config":{"unit_amount":"1"}});
    let doc = s.post(
        "/invoices",
        json!({"external_customer_id":"a","currency":"USD","invoice_date":"2026-03-01",
        "will_auto_issue":true,"discount":{"discount_type":"percentage","percentage_discount":0.2},
        "line_items":[line,line]}),
    );
    let first = s.post("/credit_notes", note(&doc, "0.42"));
    assert_eq!(first["subtotal"], "0.53");
    assert_eq!(first["discounts"][0]["amount_applied"], "0.11");
    assert_eq!(first["total"], "0.46");
    let last = s.post(
        "/credit_notes",
        json!({"reason":"order_change","line_items":[
            {"invoice_line_item_id":doc["line_items"][0]["id"],"amount":"0.38"},
            {"invoice_line_item_id":doc["line_items"][1]["id"],"amount":"0.80"}
        ]}),
    );
    assert_eq!(last["subtotal"], "1.47");
    assert_eq!(last["discounts"].as_array().unwrap().len(), 1);
    assert_eq!(last["discounts"][0]["amount_applied"], "0.29");
    assert_eq!(last["total"], "1.30");
    assert_eq!(s.get(&path(&doc))["status"], "paid");
}

#[test]
fn taxed_funding_void_restores_only_post_tax_cash_and_removes_pending_grant() {
    let mut cfg = tax();
    cfg["providers"]["tax"]["items_by_name"]["Cloud credits"] =
        json!({"fraction":"0.25","code":"credit"});
    let s = Server::configured(None, cfg);
    let c = s.customer("a");
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"}}),
    );
    let item = s.post("/items", json!({"name":"Cloud credits"}));
    s.cash(&c, "increment", "1");
    let purchase = s.entry(&c,json!({"entry_type":"increment","amount":10,"per_unit_cost_basis":"0.20",
        "invoice_settings":{"item_id":id(&item),"require_successful_payment":true,"net_terms":0,"auto_collection":false}}));
    let issued = &purchase["created_invoices"][0];
    assert_eq!(issued["amount_due"], "1.50");
    let original = private(&s, &format!("payments.tax.{}", id(issued)));
    assert_eq!(original["lines"][0]["item"], item["id"]);
    assert_eq!(original["lines"][0]["code"], "credit");
    put(&s, &c, json!({"billing_address":null}));
    let adjustment = s.post("/credit_notes", note(issued, "0.80"));
    assert_eq!(adjustment["total"], "1.00");
    assert_eq!(s.get(&path(issued))["amount_due"], "0.50");
    let endpoint = format!("{}/void", path(issued));
    ok(&s, &endpoint, Value::Null);
    s.call("POST", &endpoint, Value::Null, &[], 400);
    let reversal = private(&s, &format!("payments.reversal.{}", id(issued)));
    assert_eq!(reversal["amount"], "0.30");
    assert_eq!(reversal["context"], original);
    assert_eq!(s.get(&c)["balance"], "1.00");
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    assert_eq!(s.balance(&c)["balance"], 0);
}

fn assert_no_collection(s: &Server, doc: &Value) {
    assert!(doc["paid_at"].is_string());
    assert!(doc["payment_received_at"].is_null());
    assert!(doc["auto_collection"]["next_attempt_at"].is_null());
    assert_eq!(doc["payment_attempts"], json!([]));
    for evidence in ["receipt", "application"] {
        assert!(private(s, &format!("payments.{evidence}.{}", id(doc))).is_null());
    }
}

#[test]
fn second_review_gate_closed_by_cash_and_adjustment() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("funding.db");
    let s = Server::open(Some(&db));
    let c = s.customer("a");
    s.cash(&c, "increment", "1.50");
    let purchase=s.entry(&c,json!({"entry_type":"increment","amount":10,"per_unit_cost_basis":"0.20",
        "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":false}}));
    let p = path(&purchase["created_invoices"][0]);
    let issued = s.get(&p);
    assert_eq!(issued["amount_due"], "0.50");
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
    let adjustment = s.post("/credit_notes", note(&issued, "0.50"));
    assert_eq!(adjustment["type"], "adjustment");
    drop(s);
    let s = Server::open(Some(&db));
    advance(&s, "2026-03-03T00:00:00Z");
    let paid = s.get(&p);
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["amount_due"], "0.00");
    assert_no_collection(&s, &paid);
    assert_eq!(s.get(&c)["balance"], "0.00");
    s.call(
        "POST",
        &format!("{p}/mark_paid"),
        json!({"payment_received_date":"2026-03-03"}),
        &[],
        400,
    );
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    assert_eq!(s.balance(&c)["balance"], 10);
}

fn second_review_minimum_ledger(basis: &str, expected: &str, below: bool) {
    let mut cfg = config(json!(["succeeded"]));
    cfg["providers"]["payments"]["minimums"] = json!({"USD":"0.50"});
    let s = Server::configured(None, cfg);
    let c = stripe(&s);
    let purchase=s.entry(&c,json!({"entry_type":"increment","amount":10,"per_unit_cost_basis":basis,
        "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":true}}));
    let p = path(&purchase["created_invoices"][0]);
    let paid = s.get(&p);
    assert_eq!(paid["total"], expected);
    assert_eq!(paid["status"], "paid");
    assert_eq!(s.balance(&c)["balance"], 10);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    if below {
        assert_no_collection(&s, &paid);
        assert_eq!(
            paid["customer_balance_transactions"][0]["action"],
            "small_invoice_carryover"
        );
        assert_eq!(s.get(&c)["balance"], "-0.30");
        assert_eq!(invoice(&s, "1", false)["amount_due"], "1.30");
    } else {
        assert_eq!(paid["payment_attempts"].as_array().unwrap().len(), 1);
        assert_eq!(paid["payment_attempts"][0]["amount"], expected);
        assert_eq!(s.get(&c)["balance"], "0.00");
    }
}
#[test]
fn second_review_below_minimum_purchase() {
    second_review_minimum_ledger("0.03", "0.30", true);
}
#[test]
fn second_review_at_minimum_purchase() {
    second_review_minimum_ledger("0.05", "0.50", false);
}

fn minimum_bill(s: &Server) -> Value {
    usage_bill(s, false)
}

fn usage_bill(s: &Server, discounted: bool) -> Value {
    adjusted_usage(s, |it| {
        let adj = json!({"adjustment_type":"minimum","minimum_amount":"50","currency":"USD","item_id":id(it),"applies_to_all":true,"is_invoice_level":true});
        let mut adjustments = vec![];
        if discounted {
            adjustments.push(
                json!({"adjustment":{"adjustment_type":"percentage_discount",
            "percentage_discount":0.1,"applies_to_all":true,"is_invoice_level":true}}),
            );
        }
        adjustments.push(json!({"adjustment":adj}));
        adjustments
    })
}

fn adjusted_usage(s: &Server, terms: impl FnOnce(&Value) -> Vec<Value>) -> Value {
    let it = s.post("/items", json!({"name":"Calls"}));
    let m=s.post("/metrics",json!({"name":"Calls","description":null,"item_id":id(&it),"sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}));
    let price = json!({"name":"Usage","reference_id":"calls","item_id":id(&it),"billable_metric_id":id(&m),"cadence":"monthly","model_type":"unit","unit_config":{"unit_amount":"1"}});
    let adjustments = terms(&it);
    let plan = s.post("/plans", json!({"name":"Plan","currency":"USD","prices":[{"price":price}],"adjustments":adjustments}));
    s.post("/subscriptions",json!({"external_customer_id":"a","plan_id":id(&plan),"auto_issuance":true,"auto_collection":false}));
    ok(
        s,
        "/ingest",
        json!({"events":[{"event_name":"calls","timestamp":"2026-03-01T00:00:00Z","external_customer_id":"a","idempotency_key":"one","properties":{"units":20}}]}),
    );
    advance(s, "2026-04-02T00:00:00Z");
    s.get("/invoices")["data"][0].clone()
}

#[test]
fn second_review_invoice_minimum_full_credit() {
    let s = Server::open(None);
    s.customer("a");
    let doc = &minimum_bill(&s);
    assert_eq!(doc["subtotal"], "20.00");
    assert_eq!(doc["total"], "50.00");
    assert_eq!(
        doc["line_items"][0]["adjustments"][0]["is_invoice_level"],
        true
    );
    s.call("POST", "/credit_notes", note(doc, "50.01"), &[], 400);
    let n = s.post("/credit_notes", note(doc, "50"));
    assert_eq!(s.get(&format!("/credit_notes/{}", id(&n))), n);
    assert_eq!(n["line_items"][0]["subtotal"], "20.00");
    assert_eq!(n["line_items"][0]["amount"], "50.00");
    assert_eq!(n["total"], "50.00");
    assert_eq!(n["subtotal"], "20.00");
    assert_eq!(n["minimum_amount_refunded"], "30.00");
}

#[test]
fn second_review_paid_topup_does_not_block_replenishment() {
    let s = Server::open(None);
    let c = s.customer("a");
    s.cash(&c, "increment", "1.50");
    s.entry(&c, json!({"entry_type":"increment","amount":6}));
    s.post(&format!("{c}/credits/top_ups"),json!({"currency":"credits","amount":"10","threshold":"5","per_unit_cost_basis":"0.20",
        "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":false}}));
    s.entry(&c, json!({"entry_type":"decrement","amount":1}));
    let doc = &s.get("/invoices")["data"][0];
    assert_eq!(doc["amount_due"], "0.50");
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
    let h = &[("Idempotency-Key", "finish")];
    let cn = s
        .call("POST", "/credit_notes", note(doc, "0.50"), h, 201)
        .body;
    assert_eq!(cn["type"], "adjustment");
    assert_eq!(
        s.call("POST", "/credit_notes", note(doc, "0.50"), h, 201)
            .body,
        cn
    );
    assert_no_collection(&s, &s.get(&path(doc)));
    assert_eq!(s.get(&path(doc))["status"], "paid");
    assert_eq!(s.get(&path(doc))["amount_due"], "0.00");
    advance(&s, "2026-03-04T00:00:00Z");
    let after = s.balance(&c);
    s.entry(&c, json!({"entry_type":"decrement","amount":1}));
    let later = s.balance(&c);
    assert_eq!(after["pending_payment_balance"], 0);
    assert_eq!(after["balance"], 15);
    assert_eq!(later["balance"], 14);
    s.entry(&c, json!({"entry_type":"decrement","amount":9}));
    assert_eq!(s.invoices().len(), 2);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
}

#[test]
fn second_review_async_token_decline_stops_existing_retries() {
    let mut cfg = config(json!(["declined", "declined", "succeeded"]));
    cfg["providers"]["payments"]["outcomes"]["one_off"] = json!(["declined", "processing"]);
    let s = Server::configured(None, cfg);
    stripe(&s);
    let p = path(&invoice(&s, "25", true));
    let pending = ok(
        &s,
        &format!("{p}/pay"),
        json!({"shared_payment_token_id":"one_off"}),
    );
    let t = &pending["payment_attempts"][0]["payment_provider_id"];
    advance(&s, "2026-03-03T00:00:00Z");
    let action = json!({"op":"payment","action":{"kind":"settlement","transaction":t,"success":false,"received":"2026-03-03T00:00:00Z"}});
    assert_eq!(s.control(action.clone())["applied"], true);
    assert_eq!(s.control(action)["applied"], false);
    advance(&s, "2026-03-11T00:00:00Z");
    let doc = s.get(&p);
    assert_eq!(doc["status"], "issued");
    assert_eq!(doc["payment_attempts"], pending["payment_attempts"]);
    assert!(doc["auto_collection"]["next_attempt_at"].is_null());
}

#[test]
fn minimum_partial_void_restart_and_tax_exhaust_the_original_cents() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("minimum.db");
    let s = Server::configured(Some(&db), tax());
    let c = s.customer("a");
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"}}),
    );
    let doc = minimum_bill(&s);
    assert_eq!(doc["total"], "55.00");
    let first = s.post("/credit_notes", note(&doc, "10.01"));
    assert_eq!(first["subtotal"], "4.00");
    assert_eq!(first["minimum_amount_refunded"], "6.01");
    assert_eq!(first["total"], "11.01");
    let second = s.post("/credit_notes", note(&doc, "13.37"));
    assert_eq!(second["subtotal"], "5.35");
    assert_eq!(second["minimum_amount_refunded"], "8.02");
    assert_eq!(second["total"], "14.71");
    s.control(json!({"op":"payment","action":{"kind":"void_adjustment","note":id(&first)}}));
    drop(s);
    let s = Server::configured(Some(&db), tax());
    assert_eq!(s.get(&path(&doc))["amount_due"], "40.29");
    s.call("POST", "/credit_notes", note(&doc, "36.64"), &[], 400);
    let last = s.post("/credit_notes", note(&doc, "36.63"));
    assert_eq!(last["subtotal"], "14.65");
    assert_eq!(last["minimum_amount_refunded"], "21.98");
    assert_eq!(last["total"], "40.29");
    assert_eq!(s.get(&path(&doc))["status"], "paid");
    s.call("POST", "/credit_notes", note(&doc, "0.01"), &[], 400);
    assert_eq!(s.get(&c)["balance"], "0.00");
}

#[test]
fn scheduled_purchase_rolls_only_the_repaired_post_tax_remainder_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("rollover.db");
    let mut cfg = config(json!(["succeeded"]));
    cfg["providers"]["payments"]["minimums"] = json!({"USD":"0.50"});
    cfg["providers"]["tax"] = tax()["providers"]["tax"].clone();
    let s = Server::configured(Some(&db), cfg.clone());
    let c = stripe(&s);
    s.cash(&c, "increment", "0.06");
    let purchase = s.entry(&c,json!({"entry_type":"increment","amount":10,"per_unit_cost_basis":"0.05",
        "invoice_settings":{"invoice_date":"2026-03-02","require_successful_payment":true,"net_terms":3,"auto_collection":false}}));
    let p = path(&purchase["created_invoices"][0]);
    advance(&s, "2026-03-02T12:00:00Z");
    assert!(s.get(&p)["issue_failed_at"].is_string());
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
    assert_eq!(s.get(&c)["balance"], "0.06");
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"}}),
    );
    let paid = s.get(&p);
    assert_eq!(paid["status"], "paid");
    assert_no_collection(&s, &paid);
    assert_eq!(paid["total"], "0.55");
    let rows = paid["customer_balance_transactions"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["amount"], "0.06");
    assert_eq!(rows[1]["amount"], "0.49");
    assert_eq!(rows[1]["action"], "small_invoice_carryover");
    drop(s);
    let s = Server::configured(Some(&db), cfg);
    advance(&s, "2026-03-12T00:00:00Z");
    assert_eq!(s.get(&p), paid);
    assert_eq!(s.balance(&c)["balance"], 10);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    assert_eq!(s.get(&c)["balance"], "-0.49");
    assert_eq!(invoice(&s, "1", false)["amount_due"], "1.59");
    assert_eq!(s.get(&c)["balance"], "0.00");
}

#[test]
fn partial_adjustment_keeps_purchase_pending_until_the_last_cent() {
    let mut cfg = config(json!(["declined", "succeeded"]));
    cfg["providers"]["payments"]["minimums"] = json!({"USD":"0.50"});
    let s = Server::configured(None, cfg);
    let c = stripe(&s);
    let purchase = s.entry(&c, json!({
        "entry_type":"increment","amount":10,"per_unit_cost_basis":"0.20",
        "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":true}
    }));
    let p = path(&purchase["created_invoices"][0]);
    let issued = s.get(&p);
    assert_eq!(issued["payment_attempts"][0]["succeeded"], false);
    s.post("/credit_notes", note(&issued, "1.99"));
    let partial = s.get(&p);
    assert_eq!(partial["amount_due"], "0.01");
    assert_eq!(partial["status"], "issued");
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
    assert_eq!(s.balance(&c)["balance"], 0);
    s.call(
        "POST",
        "/credit_notes",
        note(&issued, "0.01"),
        &[("Dry-Run", "true")],
        201,
    );
    assert_eq!(s.get(&p), partial);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
    s.post("/credit_notes", note(&issued, "0.01"));
    advance(&s, "2026-03-11T00:00:00Z");
    let paid = s.get(&p);
    assert_eq!(paid["status"], "paid");
    assert!(paid["payment_received_at"].is_null());
    assert!(paid["auto_collection"]["next_attempt_at"].is_null());
    assert_eq!(paid["payment_attempts"], issued["payment_attempts"]);
    assert_eq!(s.get(&c)["balance"], "0.00");
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    assert_eq!(s.balance(&c)["balance"], 10);
}

fn rollover_config() -> Value {
    let mut settings = config(json!(["succeeded"]));
    settings["providers"]["payments"]["minimums"] = json!({"USD":"0.50"});
    settings
}

fn gated_purchase(basis: &str) -> Value {
    json!({"entry_type":"increment","amount":10,"per_unit_cost_basis":basis,
        "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":false}})
}

#[test]
fn rollover_precedes_issue_snapshot_both_callbacks_and_replayed_response() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("roll.db");
    let s = Server::configured(Some(&db), rollover_config());
    let c = stripe(&s);
    s.post(
        "/webhook_endpoints",
        json!({"url":"https://synthetic.example.invalid/issued",
        "enabled_event_types":["invoice.issued"]}),
    );
    let buy = |s: &Server| {
        s.call(
            "POST",
            &format!("{c}/credits/ledger_entry"),
            gated_purchase("0.03"),
            &[("Idempotency-Key", "buy-small")],
            201,
        )
        .body
    };
    let entry = buy(&s);
    let doc = &entry["created_invoices"][0];
    assert_eq!(doc["status"], "paid");
    assert_eq!(
        doc["customer_balance_transactions"][0]["action"],
        "small_invoice_carryover"
    );
    assert_no_collection(&s, doc);
    drop(s);
    let s = Server::configured(Some(&db), rollover_config());
    assert_eq!(buy(&s), entry);
    let get = s.get(&path(doc));
    let original = private(&s, &format!("invoice.original.{}", id(doc)));
    let out = s
        .runtime()
        .read(|st| Ok(json!(st)["outbox"].clone()))
        .unwrap();
    let events: Vec<_> = out
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["payload"]["type"] == "invoice.issued")
        .collect();
    assert_eq!(events.len(), 1);
    let compare = |v: &Value| {
        for field in [
            "id",
            "status",
            "paid_at",
            "payment_received_at",
            "amount_due",
            "customer_balance_transactions",
            "payment_attempts",
        ] {
            assert_eq!(v[field], doc[field], "{field}");
        }
    };
    compare(&get);
    compare(&original);
    for style in ["expanded", "standard"] {
        let hook: Value =
            serde_json::from_str(events[0]["payload"][style].as_str().unwrap()).unwrap();
        assert_eq!(hook["properties"]["automatically_marked_as_paid"], true);
        compare(&hook["invoice"]);
    }
    assert_eq!(s.get(&c)["balance"], "-0.30");
    assert_eq!(s.balance(&c)["balance"], 10);
}

#[test]
fn same_instant_funding_collects_carryover_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("double.db");
    let s = Server::configured(Some(&db), rollover_config());
    let c = stripe(&s);
    let mut buy = gated_purchase("0.03");
    buy["invoice_settings"]["invoice_date"] = json!("2026-03-02");
    buy["invoice_settings"]["auto_collection"] = json!(true);
    let mut paths = vec![];
    for _ in 0..2 {
        let doc = &s.entry(&c, buy.clone())["created_invoices"][0];
        assert_eq!(doc["status"], "draft");
        paths.push(path(doc));
    }
    advance(&s, "2026-03-02T00:01:00Z");
    drop(s);
    let s = Server::configured(Some(&db), rollover_config());
    advance(&s, "2026-03-12T00:00:00Z");
    let first = s.get(&paths[0]);
    assert_no_collection(&s, &first);
    assert_eq!(
        first["customer_balance_transactions"][0]["ending_balance"],
        "-0.30"
    );
    let second = s.get(&paths[1]);
    assert_eq!(second["status"], "paid");
    assert_eq!(
        second["customer_balance_transactions"][0]["starting_balance"],
        "-0.30"
    );
    assert_eq!(second["payment_attempts"].as_array().unwrap().len(), 1);
    assert_eq!(second["payment_attempts"][0]["amount"], "0.60");
    assert_eq!(second["payment_attempts"][0]["succeeded"], true);
    assert_eq!(s.get(&c)["balance"], "0.00");
    assert_eq!(s.balance(&c)["balance"], 20);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
}

#[test]
fn disabled_rollover_keeps_small_purchase_pending() {
    let mut settings = rollover_config();
    settings["providers"]["payments"]["enabled"] = json!(false);
    let s = Server::configured(None, settings);
    let c = stripe(&s);
    let mut buy = gated_purchase("0.03");
    buy["invoice_settings"]["auto_collection"] = json!(true);
    let doc = &s.entry(&c, buy)["created_invoices"][0];
    assert_eq!(doc["status"], "issued");
    advance(&s, "2026-03-12T00:00:00Z");
    let get = s.get(&path(doc));
    assert_eq!(get["payment_attempts"], json!([]));
    assert_eq!(get["customer_balance_transactions"], json!([]));
    assert_eq!(s.get(&c)["balance"], "0.00");
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
}

#[test]
fn void_returns_intact_topup_to_pending_then_repayment_releases_it_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("renew.db");
    let s = Server::open(Some(&db));
    let c = s.customer("a");
    s.cash(&c, "increment", "1.50");
    s.entry(&c, json!({"entry_type":"increment","amount":6}));
    s.post(&format!("{c}/credits/top_ups"),json!({"currency":"credits","amount":"10","threshold":"5","per_unit_cost_basis":"0.20",
        "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":false}}));
    s.entry(&c, json!({"entry_type":"decrement","amount":1}));
    let doc = &s.get("/invoices")["data"][0];
    let cn = s.post("/credit_notes", note(doc, "0.50"));
    assert_eq!(s.balance(&c)["balance"], 15);
    s.control(json!({"op":"payment","action":{"kind":"void_adjustment","note":id(&cn)}}));
    drop(s);
    let s = Server::open(Some(&db));
    let reopened = s.get(&path(doc));
    assert_eq!(reopened["status"], "issued");
    assert_eq!(reopened["amount_due"], "0.50");
    assert!(reopened["paid_at"].is_null());
    assert_eq!(s.balance(&c)["balance"], 5);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
    s.entry(&c, json!({"entry_type":"decrement","amount":1}));
    assert_eq!(s.invoices().len(), 1);
    let pay = || {
        s.call(
            "POST",
            &format!("{}/mark_paid", path(doc)),
            json!({"payment_received_date":"2026-03-01"}),
            &[("Idempotency-Key", "repay")],
            200,
        )
        .body
    };
    let paid = pay();
    assert_eq!(paid["status"], "paid");
    assert_eq!(pay(), paid);
    assert_eq!(s.balance(&c)["balance"], 14);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    assert_eq!(s.invoices().len(), 1);
    s.entry(&c, json!({"entry_type":"decrement","amount":9}));
    assert_eq!(s.invoices().len(), 2);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 10);
}

#[test]
fn void_cannot_reopen_spent_or_transferred_funding() {
    for transfer in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("gate.db");
        let s = Server::open(Some(&db));
        let c = s.customer("a");
        s.cash(&c, "increment", "1.50");
        let purchase = s.entry(&c, gated_purchase("0.20"));
        let doc = &purchase["created_invoices"][0];
        let cn = s.post("/credit_notes", note(doc, "0.50"));
        let operation = if transfer {
            json!({"entry_type":"expiration_change","amount":1,"block_id":id(&purchase["credit_block"]),
                "target_expiry_date":"2026-03-10"})
        } else {
            json!({"entry_type":"decrement","amount":1})
        };
        s.entry(&c, operation);
        let before = s.runtime().read(|st| Ok(json!(st))).unwrap();
        let rejection = s
            .runtime()
            .transaction(|st| {
                let err = payments::void_adjustment(st, id(&cn)).unwrap_err();
                assert_eq!(json!(st), before);
                Err::<(), _>(err)
            })
            .unwrap_err();
        assert!(rejection.to_string().contains("used or transferred"));
        drop(s);
        let s = Server::open(Some(&db));
        assert_eq!(s.get(&path(doc))["status"], "paid");
        assert_eq!(s.get(&format!("/credit_notes/{}", id(&cn))), cn);
        assert_eq!(s.balance(&c)["balance"], if transfer { 10 } else { 9 });
        assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
        assert_eq!(s.get(&c)["balance"], "0.00");
    }
}

#[test]
fn mixed_discount_and_minimum_keep_separate_residuals_after_void_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("mixed.db");
    let s = Server::open(Some(&db));
    s.customer("a");
    let doc = usage_bill(&s, true);
    assert_eq!(doc["subtotal"], "20.00");
    assert_eq!(doc["total"], "50.00");
    let full = s.post("/credit_notes", note(&doc, "50"));
    assert_eq!(full["subtotal"], "20.00");
    assert_eq!(full["line_items"][0]["subtotal"], "20.00");
    assert_eq!(full["discounts"][0]["amount_applied"], "2.00");
    assert_eq!(full["minimum_amount_refunded"], "32.00");
    assert_eq!(full["total"], "50.00");
    drop(s);
    let s = Server::open(Some(&db));
    assert_eq!(s.get(&format!("/credit_notes/{}", id(&full))), full);
    s.control(json!({"op":"payment","action":{"kind":"void_adjustment","note":id(&full)}}));
    let a = s.post("/credit_notes", note(&doc, "10.01"));
    let b = s.post("/credit_notes", note(&doc, "13.37"));
    assert_eq!(b["subtotal"], "5.34");
    assert_eq!(b["minimum_amount_refunded"], "8.56");
    assert_eq!(b["discounts"][0]["amount_applied"], "0.53");
    s.control(json!({"op":"payment","action":{"kind":"void_adjustment","note":id(&a)}}));
    drop(s);
    let s = Server::open(Some(&db));
    s.call("POST", "/credit_notes", note(&doc, "36.64"), &[], 400);
    let last = s.post("/credit_notes", note(&doc, "36.63"));
    assert_eq!(last["subtotal"], "14.66");
    assert_eq!(last["minimum_amount_refunded"], "23.44");
    assert_eq!(last["discounts"][0]["amount_applied"], "1.47");
    assert_eq!(s.get(&path(&doc))["status"], "paid");
}

#[test]
fn same_instant_credit_void_restores_original_tax_once_even_after_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("tax.db");
    let settings = json!({"providers":{"tax":{"provider":"avalara","connected":true,
        "automatic":true,"ship_from":{"country":"US","postal_code":"90001"},"fraction":"0.10"}}});
    let s = Server::configured(Some(&db), settings.clone());
    let c = s.customer("a");
    put(
        &s,
        &c,
        json!({"shipping_address":{"country":"US","postal_code":"10001"}}),
    );
    let doc = invoice(&s, "500", false);
    let original = private(&s, &format!("payments.tax.{}", id(&doc)));
    put(
        &s,
        &c,
        json!({"shipping_address":{"country":"US","postal_code":"10002"}}),
    );
    let cn = s.post("/credit_notes", note(&doc, "200"));
    assert_eq!(s.get(&path(&doc))["amount_due"], "330.00");
    let before = s.runtime().read(|st| Ok(json!(st))).unwrap();
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch("CREATE TRIGGER stop_commit BEFORE UPDATE ON twin_v1 BEGIN SELECT RAISE(ABORT,'synthetic failure'); END;").unwrap();
    let err = s
        .runtime()
        .transaction(|st| payments::void_adjustment(st, id(&cn)))
        .unwrap_err();
    assert!(format!("{err:#}").contains("synthetic failure"));
    sql.execute_batch("DROP TRIGGER stop_commit").unwrap();
    assert_eq!(s.runtime().read(|st| Ok(json!(st))).unwrap(), before);
    s.control(json!({"op":"payment","action":{"kind":"void_adjustment","note":id(&cn)}}));
    let journal = private(&s, "providers.operations");
    assert_eq!(journal["records"].as_object().unwrap().len(), 4);
    let reversal = private(&s, &format!("payments.reversal.{}", id(&cn)));
    assert_eq!(reversal["voided_at"], cn["created_at"]);
    assert_eq!(reversal["context"], original);
    drop(s);
    let s = Server::configured(Some(&db), settings);
    assert_eq!(s.get(&path(&doc))["amount_due"], "550.00");
    assert!(
        s.runtime()
            .transaction(|st| payments::void_adjustment(st, id(&cn)))
            .is_err()
    );
    s.control(json!({"op":"drain","limit":1000}));
    assert_eq!(private(&s, "providers.operations"), journal);
    let endpoint = format!("{}/void", path(&doc));
    let void = || {
        s.call(
            "POST",
            &endpoint,
            Value::Null,
            &[("Idempotency-Key", "void")],
            200,
        )
        .body
    };
    assert_eq!(void()["status"], "void");
    assert_eq!(void()["status"], "void");
    let after = private(&s, "providers.operations");
    let records = after["records"].as_object().unwrap();
    assert_eq!(records.len(), 5);
    let find = |kind: &str| {
        records
            .values()
            .find(|r| r["request"]["reversal"]["kind"] == kind)
            .unwrap()
    };
    let credit = find("credit");
    let restore = find("void_credit");
    assert_eq!(restore["request"]["id"], cn["id"]);
    assert_eq!(restore["request"]["voids"], credit["id"]);
    assert_eq!(
        restore["request"]["revision"],
        credit["request"]["revision"]
    );
    for (record, amount) in [
        (credit, "20.00"),
        (restore, "-20.00"),
        (find("void"), "50.00"),
    ] {
        assert_eq!(record["request"]["reversal"]["context"], original);
        assert_eq!(record["request"]["reversal"]["amount"], amount);
    }
    assert_eq!(original["lines"][0]["tax"], "50.00");
}

#[test]
fn marked_purchase_receipt_archives_once_without_repaying_or_releasing_twice() {
    for scheduled in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("receipts.db");
        let s = Server::open(Some(&db));
        let c = s.customer("a");
        let mut buy = gated_purchase("0.20");
        buy["invoice_settings"]["mark_as_paid"] = json!(true);
        if scheduled {
            buy["invoice_settings"]["invoice_date"] = json!("2026-03-02");
        }
        let entry = s.entry(&c, buy);
        let doc = &entry["created_invoices"][0];
        let key = format!("payments.receipt.{}", id(doc));
        if scheduled {
            assert!(private(&s, &key).is_null());
            advance(&s, "2026-03-02T00:01:00Z");
        }
        let paid = s.get(&path(doc));
        let handle = private(&s, &key);
        assert!(handle.is_string());
        assert_eq!(paid["status"], "paid");
        assert!(paid["payment_received_at"].is_string());
        assert_eq!(paid["payment_attempts"], json!([]));
        assert_eq!(s.balance(&c)["balance"], 10);
        let journal = private(&s, "providers.operations");
        drop(s);
        let s = Server::open(Some(&db));
        assert_eq!(private(&s, &key), handle);
        let p = format!("{}/regenerate_receipt_pdf", path(doc));
        let regenerate = || {
            s.call(
                "POST",
                &p,
                Value::Null,
                &[("Idempotency-Key", "receipt")],
                200,
            )
            .body
        };
        let result = regenerate();
        let new = private(&s, &key);
        assert!(new.is_string());
        assert_ne!(new, handle);
        assert_eq!(regenerate(), result);
        assert_eq!(private(&s, &key), new);
        assert_eq!(
            s.runtime()
                .read(|st| Ok(st
                    .resources
                    .iter()
                    .filter(|(k, v)| k.starts_with("payments.archive.") && **v == handle)
                    .count()))
                .unwrap(),
            1
        );
        assert_eq!(s.get(&path(doc)), paid);
        assert_eq!(s.balance(&c)["balance"], 10);
        assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
        assert_eq!(private(&s, "providers.operations"), journal);
    }
}

fn line_percentage() -> Value {
    json!({"adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.1,
        "applies_to_price_ids":["calls"],"is_invoice_level":false}})
}

#[test]
fn line_discount_is_restored_on_full_credit_and_get() {
    let s = Server::open(None);
    s.customer("a");
    let doc = adjusted_usage(&s, |_| vec![line_percentage()]);
    let line = &doc["line_items"][0];
    assert_eq!(line["amount"], "18.00");
    s.call("POST", "/credit_notes", note(&doc, "18.01"), &[], 400);
    let n = s.post("/credit_notes", note(&doc, "18"));
    assert_eq!(s.get(&format!("/credit_notes/{}", id(&n))), n);
    assert_eq!(n["subtotal"], "18.00");
    assert_eq!(n["total"], "18.00");
    assert_eq!(n["discounts"], json!([]));
    let credit = &n["line_items"][0];
    assert_eq!(credit["amount"], "18.00");
    assert_eq!(credit["subtotal"], "20.00");
    assert_eq!(
        credit["discounts"],
        json!([{"id":line["adjustments"][0]["id"],
        "discount_type":"percentage","percentage_discount":0.1,"amount_discount":null,
        "amount_applied":"2.00","reason":null,"applies_to_price_ids":[line["price"]["id"]]}])
    );
}

#[test]
fn mixed_line_and_invoice_discounts_conserve_cents_across_void_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("discounts.db");
    let s = Server::open(Some(&db));
    s.customer("a");
    let doc = adjusted_usage(&s, |_| {
        vec![
            line_percentage(),
            json!({"adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.1,
        "applies_to_all":true,"is_invoice_level":true}}),
        ]
    });
    assert_eq!(doc["total"], "16.20");
    let a = s.post("/credit_notes", note(&doc, "2.07"));
    let b = s.post("/credit_notes", note(&doc, "4.12"));
    s.control(json!({"op":"payment","action":{"kind":"void_adjustment","note":id(&a)}}));
    drop(s);
    let s = Server::open(Some(&db));
    s.call("POST", "/credit_notes", note(&doc, "12.09"), &[], 400);
    let last = s.post("/credit_notes", note(&doc, "12.08"));
    for (n, base, line, discount, invoice) in [
        (&b, "4.58", "5.09", "0.51", "0.46"),
        (&last, "13.42", "14.91", "1.49", "1.34"),
    ] {
        assert_eq!(n["subtotal"], base);
        assert_eq!(n["discounts"][0]["amount_applied"], invoice);
        assert_eq!(n["line_items"][0]["subtotal"], line);
        assert_eq!(
            n["line_items"][0]["discounts"][0]["amount_applied"],
            discount
        );
    }
    s.call("POST", "/credit_notes", note(&doc, "0.01"), &[], 400);
    assert_eq!(s.get(&path(&doc))["amount_due"], "0.00");
}

#[test]
fn fixed_line_discount_credits_the_posted_amount_in_two_shares() {
    let s = Server::open(None);
    s.customer("a");
    let doc = adjusted_usage(&s, |_| {
        vec![json!({"adjustment":{"adjustment_type":"amount_discount",
            "amount_discount":"3.01","currency":"USD","applies_to_price_ids":["calls"],
            "is_invoice_level":false}})]
    });
    let original = &doc["line_items"][0]["adjustments"][0];
    assert_eq!(doc["total"], "16.99");
    for (net, gross, share) in [("8.50", "10.01", "1.51"), ("8.49", "9.99", "1.50")] {
        let n = s.post("/credit_notes", note(&doc, net));
        let line = &n["line_items"][0];
        let discount = &line["discounts"][0];
        assert_eq!(n["subtotal"], net);
        assert_eq!(n["discounts"], json!([]));
        assert_eq!(line["subtotal"], gross);
        assert_eq!(discount["discount_type"], "amount");
        assert_eq!(discount["percentage_discount"], 0);
        assert_eq!(discount["amount_discount"], original["amount_discount"]);
        assert_eq!(discount["amount_applied"], share);
    }
}

fn line_minimum(item: &Value) -> Value {
    json!({"adjustment":{"adjustment_type":"minimum","minimum_amount":"50","currency":"USD",
        "item_id":id(item),"applies_to_price_ids":["calls"],"is_invoice_level":false}})
}

fn invoice_maximum() -> Value {
    json!({"adjustment":{"adjustment_type":"maximum","maximum_amount":"15","currency":"USD",
        "applies_to_all":true,"is_invoice_level":true}})
}

#[test]
fn line_minimum_is_excluded_only_from_the_line_subtotal() {
    let s = Server::open(None);
    s.customer("a");
    let doc = adjusted_usage(&s, |item| vec![line_minimum(item)]);
    assert_eq!(doc["line_items"][0]["adjustments"][0]["amount"], "30.00");
    s.call("POST", "/credit_notes", note(&doc, "50.01"), &[], 400);
    let n = s.post("/credit_notes", note(&doc, "50"));
    assert_eq!(s.get(&format!("/credit_notes/{}", id(&n))), n);
    assert_eq!(n["line_items"][0]["subtotal"], "20.00");
    assert_eq!(n["line_items"][0]["amount"], "50.00");
    assert_eq!(n["line_items"][0]["discounts"], json!([]));
    assert_eq!(n["subtotal"], "50.00");
    assert_eq!(n["total"], "50.00");
    assert!(n["minimum_amount_refunded"].is_null());
    assert_eq!(s.get(&path(&doc))["amount_due"], "0.00");
}

#[test]
fn invoice_maximum_credit_reports_the_reduction_and_original_target() {
    let s = Server::open(None);
    s.customer("a");
    let doc = adjusted_usage(&s, |_| vec![invoice_maximum()]);
    let line = &doc["line_items"][0];
    assert_eq!(line["adjustments"][0]["amount"], "-5.00");
    s.call("POST", "/credit_notes", note(&doc, "15.01"), &[], 400);
    let n = s.post("/credit_notes", note(&doc, "15"));
    assert_eq!(s.get(&format!("/credit_notes/{}", id(&n))), n);
    assert_eq!(n["line_items"][0]["subtotal"], "20.00");
    assert_eq!(n["subtotal"], "20.00");
    assert_eq!(n["total"], "15.00");
    assert_eq!(n["discounts"], json!([]));
    assert_eq!(
        n["maximum_amount_adjustment"],
        json!({"discount_type":"percentage",
        "percentage_discount":0,"amount_applied":"5.00","reason":null,
        "applies_to_prices":[{"id":line["price"]["id"],"name":line["price"]["name"]}]})
    );
    s.call("POST", "/credit_notes", note(&doc, "0.01"), &[], 400);
}

#[test]
fn partial_credits_preserve_offsetting_minimum_discount_and_cap_after_void() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("offsets.db");
    let s = Server::open(Some(&db));
    s.customer("a");
    let doc = adjusted_usage(&s, |it| {
        vec![line_percentage(), line_minimum(it), invoice_maximum()]
    });
    assert_eq!(doc["total"], "15.00");
    let voided = s.post("/credit_notes", note(&doc, "3.17"));
    let first = s.post("/credit_notes", note(&doc, "5.00"));
    s.control(json!({"op":"payment","action":{"kind":"void_adjustment","note":id(&voided)}}));
    drop(s);
    let s = Server::open(Some(&db));
    s.call("POST", "/credit_notes", note(&doc, "10.01"), &[], 400);
    let last = s.post("/credit_notes", note(&doc, "10.00"));
    for (n, subtotal, gross, discount, cap) in [
        (&first, "16.67", "6.67", "0.67", "11.67"),
        (&last, "33.33", "13.33", "1.33", "23.33"),
    ] {
        assert_eq!(n["subtotal"], subtotal);
        assert_eq!(n["line_items"][0]["subtotal"], gross);
        assert_eq!(
            n["line_items"][0]["discounts"][0]["amount_applied"],
            discount
        );
        assert_eq!(n["maximum_amount_adjustment"]["amount_applied"], cap);
        assert!(n["minimum_amount_refunded"].is_null());
    }
    assert_eq!(s.get(&path(&doc))["amount_due"], "0.00");
}

#[test]
fn paid_cancellation_and_manual_credit_share_posted_discount_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("automatic.db");
    let s = Server::open(Some(&db));
    let c = s.customer("a");
    let it = s.post("/items", json!({"name":"Seat"}));
    let seat = json!({"name":"Seat","item_id":id(&it),"reference_id":"calls","cadence":"monthly",
        "model_type":"unit","unit_config":{"unit_amount":"31"},"fixed_price_quantity":1,"billed_in_advance":true});
    let plan = s.post(
        "/plans",
        json!({"name":"Plan","currency":"USD","prices":[{"price":seat}],
        "adjustments":[line_percentage()]}),
    );
    let sub = s.post(
        "/subscriptions",
        json!({"external_customer_id":"a","plan_id":id(&plan),
        "auto_issuance":true,"auto_collection":false}),
    );
    let doc = &s.get("/invoices")["data"][0];
    assert_eq!(doc["total"], "27.90");
    let paid = ok(
        &s,
        &format!("{}/mark_paid", path(doc)),
        json!({"payment_received_date":"2026-03-01"}),
    );
    advance(&s, "2026-03-11T00:00:00Z");
    let cancel = format!("/subscriptions/{}/cancel", id(&sub));
    let body = json!({"cancel_option":"immediate"});
    let all = ("Include-Changed-Resources", "true");
    let dry = s
        .call(
            "POST",
            &cancel,
            body.clone(),
            &[all, ("Dry-Run", "true")],
            200,
        )
        .body;
    let preview = &dry["changed_resources"]["created_credit_notes"][0];
    assert_eq!(s.get("/credit_notes")["data"], json!([]));
    assert_eq!(s.get(&c)["balance"], "0.00");
    assert!(
        s.runtime()
            .read(|st| Ok(st
                .resources
                .keys()
                .all(|k| !k.starts_with("payments.effects."))))
            .unwrap()
    );
    let headers = [all, ("Idempotency-Key", "cancel")];
    let actual = s.call("POST", &cancel, body.clone(), &headers, 200).body;
    assert_eq!(s.call("POST", &cancel, body, &headers, 200).body, actual);
    let n = &actual["changed_resources"]["created_credit_notes"][0];
    for refund in [preview, n] {
        assert_eq!(refund["type"], "refund");
        assert_eq!(refund["subtotal"], "18.90");
        assert_eq!(refund["total"], "18.90");
        let line = &refund["line_items"][0];
        assert_eq!(line["subtotal"], "21.00");
        assert_eq!(line["start_time_inclusive"], "2026-03-11T00:00:00Z");
        assert_eq!(line["discounts"][0]["percentage_discount"], json!(0.1));
        assert_eq!(line["discounts"][0]["amount_applied"], "2.10");
    }
    drop(s);
    let s = Server::open(Some(&db));
    assert_eq!(s.get(&format!("/credit_notes/{}", id(n))), *n);
    let journal = private(&s, &format!("payments.effects.{}", id(&n["line_items"][0])));
    assert_eq!(journal[id(&doc["line_items"][0]["adjustments"][0])], "2.10");
    s.call("POST", "/credit_notes", note(doc, "9.01"), &[], 400);
    let last = s.post("/credit_notes", note(doc, "9"));
    assert_eq!(last["line_items"][0]["subtotal"], "10.00");
    assert_eq!(
        last["line_items"][0]["discounts"][0]["amount_applied"],
        "1.00"
    );
    assert_eq!(s.get(&c)["balance"], "27.90");
    assert_eq!(s.get(&path(doc))["paid_at"], paid["paid_at"]);
    s.call("POST", "/credit_notes", note(doc, "0.01"), &[], 400);
}

#[test]
fn shared_maximum_sums_posted_line_shares_before_tax() {
    let s = Server::configured(None, tax());
    let c = s.customer("a");
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"}}),
    );
    let it = s.post("/items", json!({"name":"Seats"}));
    let prices = ["First", "Second"].map(|name| {
        json!({"price":{"name":name,"item_id":id(&it),
        "cadence":"monthly","model_type":"unit","unit_config":{"unit_amount":"10"},
        "fixed_price_quantity":1,"billed_in_advance":true}})
    });
    let plan = s.post(
        "/plans",
        json!({"name":"Plan","currency":"USD","prices":prices,
        "adjustments":[invoice_maximum()]}),
    );
    s.post(
        "/subscriptions",
        json!({"external_customer_id":"a","plan_id":id(&plan),
        "auto_issuance":true,"auto_collection":false}),
    );
    let doc = &s.get("/invoices")["data"][0];
    assert_eq!(doc["total"], "16.50");
    let items = doc["line_items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|line| {
            assert_eq!(line["amount"], "7.50");
            json!({"invoice_line_item_id":id(line),"amount":"7.50"})
        })
        .collect::<Vec<_>>();
    let n = s.post(
        "/credit_notes",
        json!({"reason":"order_change","line_items":items}),
    );
    assert_eq!(n["subtotal"], "20.00");
    assert_eq!(n["maximum_amount_adjustment"]["amount_applied"], "5.00");
    assert_eq!(n["total"], "16.50");
    for line in n["line_items"].as_array().unwrap() {
        assert_eq!(line["subtotal"], "10.00");
        assert_eq!(line["tax_amounts"][0]["amount"], "0.75");
    }
    assert_eq!(s.get(&path(doc))["amount_due"], "0.00");
}

#[test]
fn line_usage_and_tiered_discounts_keep_the_original_monetary_effect() {
    for (adjustment, net, amount) in [
        (
            json!({"adjustment_type":"usage_discount","currency":"USD","usage_discount":2}),
            "18.00",
            "2.00",
        ),
        (
            json!({"adjustment_type":"tiered_percentage_discount","tiers":[
            {"lower_bound":0,"upper_bound":5,"percentage":0.2},
            {"lower_bound":5,"upper_bound":null,"percentage":0.5}]}),
            "11.50",
            "8.50",
        ),
    ] {
        let s = Server::open(None);
        s.customer("a");
        let doc = adjusted_usage(&s, |_| {
            let mut effect = adjustment;
            effect["is_invoice_level"] = json!(false);
            effect["applies_to_price_ids"] = json!(["calls"]);
            vec![json!({"adjustment":effect})]
        });
        assert_eq!(doc["total"], net);
        let n = s.post("/credit_notes", note(&doc, net));
        let line = &n["line_items"][0];
        assert_eq!(line["subtotal"], "20.00");
        assert_eq!(line["amount"], net);
        assert_eq!(line["discounts"][0]["amount_applied"], amount);
        assert_eq!(line["discounts"][0]["discount_type"], "amount");
        assert!(line["discounts"][0]["amount_discount"].is_null());
        assert_eq!(s.get(&format!("/credit_notes/{}", id(&n))), n);
    }
}
