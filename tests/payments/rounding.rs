//! Credit capacity comes from the original posted lines, including rounding cents.
use super::*;

fn one_off(s: &Server, unit: &str, count: usize) -> Value {
    let item = s.post("/items", json!({"name":"A"}));
    let line = json!({"name":"A","item_id":id(&item),"start_date":"2026-03-01",
        "end_date":"2026-04-01","quantity":1,"model_type":"unit","unit_config":{"unit_amount":unit}});
    json!({"external_customer_id":"a","currency":"USD","invoice_date":"2026-03-01",
        "will_auto_issue":true,"auto_collection":false,"line_items":vec![line;count],
        "discount":{"discount_type":"percentage","percentage_discount":0.1}})
}

fn full_credit(s: &Server, doc: &Value) -> Value {
    let lines = doc["line_items"].as_array().unwrap();
    let items = lines
        .iter()
        .map(|line| json!({"invoice_line_item_id":id(line),"amount":line["amount"]}))
        .collect::<Vec<_>>();
    let n = s.post(
        "/credit_notes",
        json!({"reason":"order_change","line_items":items}),
    );
    assert_eq!(s.get(&format!("/credit_notes/{}", id(&n))), n);
    assert_eq!(n["subtotal"], doc["subtotal"]);
    assert_eq!(n["total"], doc["total"]);
    for (index, line) in lines.iter().enumerate() {
        assert_eq!(n["line_items"][index]["subtotal"], line["subtotal"]);
        let over = json!({"reason":"order_change","line_items":[{"invoice_line_item_id":id(line),"amount":"0.01"}]});
        s.call("POST", "/credit_notes", over, &[], 400);
    }
    let after = s.get(&path(doc));
    assert_eq!(after["amount_due"], "0.00");
    assert_eq!(after["status"], "paid");
    assert_eq!(after["line_items"], doc["line_items"]);
    n
}

#[test]
fn full_credit_preserves_gross_and_net_in_both_rounding_directions() {
    for (unit, count, total, discount) in [
        ("10.05", 1, "9.05", "1.00"),
        ("10.06", 2, "18.11", "2.01"),
        ("10.05", 2, "18.09", "2.01"),
        ("10.10", 2, "18.18", "2.02"),
    ] {
        let s = Server::open(None);
        s.customer("a");
        let doc = s.post("/invoices", one_off(&s, unit, count));
        assert_eq!(doc["total"], total);
        for l in doc["line_items"].as_array().unwrap() {
            assert_eq!(l["subtotal"], unit);
        }
        let over = if unit == "10.10" { "9.10" } else { "9.06" };
        s.call("POST", "/credit_notes", note(&doc, over), &[], 400);
        let n = full_credit(&s, &doc);
        assert_eq!(n["discounts"][0]["amount_applied"], discount);
    }
}

#[test]
fn refunds_in_reverse_order_survive_restart_and_keyed_replay() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("refund.db");
    let s = Server::open(Some(&db));
    let customer = s.customer("a");
    let doc = s.post("/invoices", one_off(&s, "10.06", 2));
    let p = path(&doc);
    let paid = ok(
        &s,
        &format!("{p}/mark_paid"),
        json!({"payment_received_date":"2026-03-01"}),
    );
    let original = format!("invoice.original.{}", id(&doc));
    let frozen = private(&s, &original);
    assert_eq!(frozen["line_items"], doc["line_items"]);
    drop(s);
    for (index, net, balance) in [(1, "9.06", "9.06"), (0, "9.05", "18.11")] {
        let s = Server::open(Some(&db));
        let line = &doc["line_items"][index];
        assert_eq!(line["amount"], net);
        let body = json!({"reason":"order_change","line_items":[{"invoice_line_item_id":id(line),"amount":net}]});
        let headers = [("Idempotency-Key", id(line))];
        let n = s
            .call("POST", "/credit_notes", body.clone(), &headers, 201)
            .body;
        assert_eq!(s.call("POST", "/credit_notes", body, &headers, 201).body, n);
        assert_eq!(n["type"], "refund");
        assert_eq!(n["subtotal"], "10.06");
        assert_eq!(n["total"], net);
        assert_eq!(s.get(&customer)["balance"], balance);
        let after = s.get(&p);
        assert_eq!(after["paid_at"], paid["paid_at"]);
        assert_eq!(after["amount_due"], paid["amount_due"]);
        assert_eq!(private(&s, &original), frozen);
    }
}

#[test]
fn scheduled_issue_posts_edited_lines_before_tax_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("tax.db");
    let s = Server::configured(Some(&db), tax());
    let c = s.customer("a");
    put(
        &s,
        &c,
        json!({"shipping_address":{"country":"US","postal_code":"90001"}}),
    );
    let mut body = one_off(&s, "10.05", 1);
    body["invoice_date"] = json!("2026-03-02");
    let draft = s.post("/invoices", body);
    let added = s.post(
        "/invoice_line_items",
        json!({"invoice_id":id(&draft),"name":"Extra",
        "quantity":3,"amount":"10.05","start_date":"2026-03-01","end_date":"2026-04-01"}),
    );
    assert_eq!(added["amount"], "9.05");
    drop(s);
    let s = Server::configured(Some(&db), tax());
    advance(&s, "2026-03-02T00:00:00Z");
    let issued = s.get(&path(&draft));
    let line = &issued["line_items"][1];
    assert_eq!(line["id"], added["id"]);
    assert_eq!(line["adjusted_subtotal"], "9.045");
    assert_eq!(line["amount"], "9.04");
    assert_eq!(line["tax_amounts"][0]["amount"], "0.90");
    assert_eq!(issued["total"], "19.90");
    let n = full_credit(&s, &issued);
    assert_eq!(n["subtotal"], "20.10");
    assert_eq!(n["discounts"][0]["amount_applied"], "2.01");
}

#[test]
fn manual_issue_keeps_exact_repeating_shares_and_undiscounted_fractions() {
    for (unit, discount, gross, total) in [
        (
            "1.00",
            json!({"discount_type":"amount","amount_discount":"0.01"}),
            "3.00",
            "2.99",
        ),
        (
            "0.335",
            json!({"discount_type":"amount","amount_discount":"0.02"}),
            "1.01",
            "0.99",
        ),
        ("1.004", Value::Null, "3.01", "3.01"),
    ] {
        let s = Server::open(None);
        s.customer("a");
        let mut body = one_off(&s, unit, 3);
        body["will_auto_issue"] = json!(false);
        if discount.is_null() {
            body.as_object_mut().unwrap().remove("discount");
        } else {
            body["discount"] = discount;
        }
        let draft = s.post("/invoices", body);
        assert_eq!(draft["total"], total);
        let doc = ok(&s, &format!("{}/issue", path(&draft)), Value::Null);
        assert_eq!(doc["total"], total);
        assert_eq!(doc["subtotal"], gross);
        full_credit(&s, &doc);
    }
}

#[test]
fn tiny_discount_cannot_turn_into_a_surcharge_on_another_line() {
    let s = Server::open(None);
    s.customer("a");
    let mut body = one_off(&s, "1.005", 2);
    body["line_items"][1]["unit_config"]["unit_amount"] = json!("1.003");
    body["discount"]["percentage_discount"] = json!(0.001);
    let doc = s.post("/invoices", body);
    // Both totals round to 2.01. Independent running sums alone would
    // post a -0.01 discount followed by a +0.01 surcharge.
    assert_eq!(doc["subtotal"], "2.01");
    assert_eq!(doc["total"], "2.01");
    for line in doc["line_items"].as_array().unwrap() {
        assert_eq!(line["amount"], line["subtotal"]);
        assert_eq!(line["adjustments"][0]["amount"], "0.00");
    }
    full_credit(&s, &doc);
}

#[test]
fn filtered_discount_leaves_an_unrelated_charge_at_full_price() {
    let s = Server::open(None);
    s.customer("a");
    let mut body = one_off(&s, "10.06", 3);
    let eligible = body["line_items"][0]["item_id"].clone();
    body["discount"]["filters"] =
        json!([{"field":"item_id","operator":"includes","values":[eligible]}]);
    body["line_items"][1]["item_id"] = s.post("/items", json!({"name":"B"}))["id"].clone();
    let doc = s.post("/invoices", body);
    let lines = &doc["line_items"];
    assert_eq!(lines[0]["amount"], "9.05");
    assert_eq!(lines[1]["amount"], "10.06");
    assert!(lines[1]["adjustments"].as_array().unwrap().is_empty());
    assert_eq!(lines[2]["amount"], "9.06");
    assert_eq!(doc["total"], "28.17");
    let n = full_credit(&s, &doc);
    assert_eq!(n["discounts"][0]["amount_applied"], "2.01");
}

#[test]
fn full_price_credits_use_the_same_residual_cent_as_reporting() {
    for (a, b, first, second) in [
        ("1.004", "1.003", "1.01", "1.00"),
        ("1.006", "1.007", "1.00", "1.01"),
        ("1.004", "1.004", "1.01", "1.00"),
    ] {
        let s = Server::configured(
            None,
            json!({"providers":{"invoices":{"tax_fraction":"0.10"}}}),
        );
        s.customer("a");
        let mut body = one_off(&s, a, 2);
        body.as_object_mut().unwrap().remove("discount");
        body["line_items"][1]["unit_config"]["unit_amount"] = json!(b);
        let doc = s.post("/invoices", body);
        assert_eq!(doc["total"], "2.21");
        assert_eq!(doc["line_items"][0]["amount"], first);
        assert_eq!(doc["line_items"][1]["amount"], second);
        let n = full_credit(&s, &doc);
        assert_eq!(n["subtotal"], "2.01");
    }
}
