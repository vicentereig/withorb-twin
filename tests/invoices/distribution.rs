//! Exact adjustment shares through issuance, including prior threshold bills.
use super::*;
use rust_decimal::Decimal;

fn money(v: &Value) -> Decimal {
    v.as_str().unwrap().parse().unwrap()
}

#[test]
fn filtered_amount_discount_is_capped_by_signed_spend_after_edits() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("signed.db");
    let s = Server::open(Some(&db));
    s.customer("a");
    let mut body = one(&s);
    let eligible = s.post("/items", json!({"name":"Eligible"}));
    let mut line = body["line_items"][0].clone();
    body["line_items"][0]["unit_config"]["unit_amount"] = json!("50");
    line["item_id"] = eligible["id"].clone();
    line["unit_config"]["unit_amount"] = json!("5");
    body["line_items"].as_array_mut().unwrap().push(line);
    body["discount"] = json!({"discount_type":"amount","amount_discount":"2",
        "filters":[{"field":"item_id","operator":"includes","values":[id(&eligible)]}]});
    let draft = s.post("/invoices", body);
    let p = path(&draft);
    assert_eq!(draft["total"], "108.00");
    for (amount, effect, expected) in [
        ("-5.00", "-2.00", "103.00"),
        ("-9.99", "-0.01", "100.00"),
        ("-10.00", "0.00", "100.00"),
        ("-10.01", "0.00", "99.99"),
        ("-15.00", "0.00", "95.00"),
    ] {
        let added = s.post(
            "/invoice_line_items",
            json!({"invoice_id":id(&draft),
            "item_id":id(&eligible),"amount":amount,"quantity":3,
            "start_date":"2026-03-01","end_date":"2026-04-01"}),
        );
        let current = s.get(&p);
        assert_eq!(current["total"], expected);
        assert_eq!(current["line_items"][0], draft["line_items"][0]);
        assert_eq!(current["line_items"][1]["adjustments"][0]["amount"], effect);
        assert_eq!(added["adjusted_subtotal"], amount);
        assert_eq!(added["adjustments"][0]["amount"], "0.00");
        if amount != "-15.00" {
            s.delete(&format!("{p}/invoice_line_items/{}", id(&added)));
            assert_eq!(s.get(&p), draft);
        }
    }
    drop(s);
    let s = Server::open(Some(&db));
    let issued = ok(&s, &format!("{p}/issue"), Value::Null);
    assert_eq!(issued["amount_due"], "95.00");
    assert_eq!(issued, s.get(&p));
}

#[test]
fn percentage_discount_cannot_reduce_a_net_credit() {
    let s = Server::open(None);
    s.customer("a");
    let mut body = one(&s);
    let item = s.post("/items", json!({"name":"Correction"}));
    body["discount"] = json!({"discount_type":"percentage","percentage_discount":0.5,
        "filters":[{"field":"item_id","operator":"includes","values":[id(&item)]}]});
    let draft = s.post("/invoices", body);
    let added = s.post(
        "/invoice_line_items",
        json!({"invoice_id":id(&draft),
        "item_id":id(&item),"quantity":1,"amount":"-3.00",
        "start_date":"2026-03-01","end_date":"2026-04-01"}),
    );
    assert_eq!(added["adjusted_subtotal"], "-3.00");
    let issued = ok(&s, &format!("{}/issue", path(&draft)), Value::Null);
    assert_eq!(issued["amount_due"], "9.00");
}

fn thirds(s: &Server, kind: &str, value: &str, partial: bool) -> Value {
    let calls = usage(s);
    let prices = ["A", "B", "C"].map(|name| {
        let mut price = calls.clone();
        price["price"]["name"] = json!(name);
        price
    });
    let mut adj = json!({"adjustment_type":kind,"currency":"USD","applies_to_all":true});
    if kind == "amount_discount" {
        adj[kind] = json!(value);
    } else {
        adj[format!("{kind}_amount")] = json!(value);
        if kind == "minimum" {
            adj["item_id"] = calls["price"]["item_id"].clone();
        }
    }
    let mut body = plan(s, json!(prices), json!([{"adjustment":adj}]));
    body["auto_issuance"] = json!(partial);
    if partial {
        body["invoicing_threshold"] = json!("6");
    }
    let sub = s.post("/subscriptions", body);
    report(s, "first", START, 2);
    sub
}

fn verify_shares(doc: &Value, expected: &str) {
    let lines = doc["line_items"].as_array().unwrap();
    assert_eq!(lines.len(), 3);
    let mut total = Decimal::ZERO;
    for line in lines {
        let share = money(&line["amount"]) + money(&line["partially_invoiced_amount"]);
        assert_eq!(
            share,
            money(&line["subtotal"]) + money(&line["adjustments"][0]["amount"])
        );
        assert_eq!(line["adjusted_subtotal"], lines[0]["adjusted_subtotal"]);
        assert!(line["adjusted_subtotal"].as_str().unwrap().len() > 20);
        total += share;
    }
    assert_eq!(total, expected.parse::<Decimal>().unwrap());
}

#[test]
fn direct_adjustments_conserve_both_directions_of_rounding() {
    for (kind, value, expected) in [
        ("minimum", "10", "10.00"),
        ("minimum", "11", "11.00"),
        ("maximum", "4", "4.00"),
        ("maximum", "5", "5.00"),
        ("amount_discount", "1", "5.00"),
        ("amount_discount", "2", "4.00"),
    ] {
        let s = Server::open(None);
        s.customer("a");
        let sub = thirds(&s, kind, value, false);
        let upcoming = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
        assert_eq!(upcoming["total"], expected);
        verify_shares(&upcoming, expected);
        advance(&s, "2026-04-01T11:59:59Z");
        let draft = &s.get("/invoices?status=draft")["data"][0];
        let issue = format!("/invoices/summary/{}/issue", id(draft));
        bad(&s, &issue, Value::Null);
        advance(&s, READY);
        let summary = ok(&s, &issue, Value::Null);
        assert_eq!(summary["total"], expected);
        assert!(summary.get("line_items").is_none());
        let issued = s.get(&path(draft));
        assert_eq!(issued["line_items"], draft["line_items"]);
        verify_shares(&issued, expected);
        bad(&s, &issue, Value::Null);
    }
}

#[test]
fn rounding_after_prepaid_draw_preserves_exact_cash_settlement() {
    let s = Server::open(None);
    let customer = s.customer("a");
    s.entry(
        &customer,
        json!({"entry_type":"increment","currency":"USD","amount":1}),
    );
    s.cash(&customer, "increment", "4.00");
    thirds(&s, "maximum", "5", false);
    advance(&s, READY);
    let draft = &s.get("/invoices?status=draft")["data"][0];
    assert_eq!(draft["total"], "4.00");
    let issued = ok(&s, &format!("{}/issue", path(draft)), Value::Null);
    let lines = issued["line_items"].as_array().unwrap();
    assert_eq!(
        lines
            .iter()
            .map(|l| money(&l["credits_applied"]))
            .sum::<Decimal>(),
        Decimal::ONE
    );
    assert_eq!(
        lines.iter().map(|l| money(&l["amount"])).sum::<Decimal>(),
        Decimal::from(4)
    );
    assert_eq!(issued["status"], "paid");
    assert_eq!(issued["amount_due"], "0.00");
    assert_eq!(s.get(&customer)["balance"], "0.00");
}

#[test]
fn allocated_offsets_and_notes_match_each_price_after_restart() {
    for (kind, value, expected, credit) in [
        ("maximum", "5", "5.00", "1.00"),
        ("amount_discount", "2", "4.00", "2.00"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("partial.db");
        let s = Server::open(Some(&db));
        s.customer("a");
        thirds(&s, kind, value, true);
        let original = &s.get("/invoices")["data"][0];
        assert_eq!(original["amount_due"], "6.00");
        advance(&s, "2026-04-01T11:59:59Z");
        assert_eq!(s.get(&path(original)), *original);
        drop(s);
        let s = Server::open(Some(&db));
        advance(&s, READY);
        let revised = s.get(&path(original));
        let close = &s.get("/invoices")["data"][0];
        assert_eq!(close["total"], "0.00");
        assert_eq!(close["status"], "paid");
        verify_shares(close, expected);
        assert_eq!(revised["line_items"], original["line_items"]);
        assert_eq!(revised["amount_due"], expected);
        assert_eq!(revised["credit_notes"].as_array().unwrap().len(), 1);
        let note = s.get(&format!(
            "/credit_notes/{}",
            id(&revised["credit_notes"][0])
        ));
        assert_eq!(note["total"], credit);
        for line in close["line_items"].as_array().unwrap() {
            let item = note["line_items"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["name"] == line["name"])
                .unwrap();
            assert_eq!(
                money(&line["partially_invoiced_amount"]) + money(&item["amount"]),
                Decimal::from(2)
            );
        }
        advance(&s, "2026-04-02T00:00:00Z");
        assert_eq!(s.get(&path(original)), revised);
    }
}

fn advance_fees(s: &Server, rate: &str, discount: Option<&str>, tiered: bool, auto: bool) -> Value {
    let mut seat = fixed(s);
    if tiered {
        seat["price"].as_object_mut().unwrap().remove("unit_config");
        seat["price"]["model_type"] = json!("tiered");
        seat["price"]["tiered_config"] = json!({"tiers":[
            {"first_unit":0,"last_unit":null,"unit_amount":rate}
        ]});
    } else {
        seat["price"]["unit_config"]["unit_amount"] = json!(rate);
    }
    let prices = ["A", "B", "C"].map(|name| {
        seat["price"]["name"] = json!(name);
        seat.clone()
    });
    let adjustments = match discount {
        Some(amount) => json!([{"adjustment":{
            "adjustment_type":"amount_discount","amount_discount":amount,
            "currency":"USD","applies_to_all":true}}]),
        None => json!([]),
    };
    let mut body = plan(s, json!(prices), adjustments);
    body["auto_issuance"] = json!(auto);
    s.post("/subscriptions", body)
}

#[test]
fn recurring_advance_discount_rounds_exact_group_at_half_cent() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("advance.db");
    let s = Server::open(Some(&db));
    s.customer("a");
    advance_fees(&s, "0.335", Some("0.02"), false, false);
    let draft = &s.get("/invoices?status=draft")["data"][0];
    assert_eq!(draft["total"], "0.99");
    let extra = s.post(
        "/invoice_line_items",
        json!({"invoice_id":id(draft),
        "name":"Extra","amount":"0.01","quantity":1,
        "start_date":"2026-03-01","end_date":"2026-04-01"}),
    );
    let p = path(draft);
    assert_eq!(s.get(&p)["total"], "1.00");
    drop(s);
    let s = Server::open(Some(&db));
    s.delete(&format!("{p}/invoice_line_items/{}", id(&extra)));
    assert_eq!(s.get(&p)["total"], "0.99");
    let issued = ok(&s, &format!("{p}/issue"), Value::Null);
    assert_eq!(issued["amount_due"], "0.99");
}

fn reverse_at_purchase(
    rate: &str,
    discount: Option<&str>,
    expected: &str,
    tiered: bool,
    paid: bool,
) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("reverse.db");
    let s = Server::open(Some(&db));
    let customer = s.customer("a");
    let sub = advance_fees(&s, rate, discount, tiered, true);
    let terms = format!("/subscriptions/{}", id(&sub));
    let cancel = format!("{terms}/cancel");
    let invoice = &s.get("/invoices")["data"][0];
    let p = path(invoice);
    assert_eq!(invoice["amount_due"], expected);
    let lines = invoice["line_items"].as_array().unwrap();
    assert_eq!(lines.len(), 3);
    let total = money(&invoice["total"]);
    assert_eq!(
        lines.iter().map(|l| money(&l["amount"])).sum::<Decimal>(),
        total
    );
    for line in lines {
        if tiered {
            assert_eq!(line["sub_line_items"][0]["amount"], line["subtotal"]);
        }
        if discount.is_some() {
            assert_eq!(
                money(&line["amount"]),
                money(&line["subtotal"]) + money(&line["adjustments"][0]["amount"])
            );
        }
        assert_eq!(line["adjusted_subtotal"], lines[0]["adjusted_subtotal"]);
    }
    if paid {
        ok(
            &s,
            &format!("{p}/mark_paid"),
            json!({"payment_received_date":"2026-03-01"}),
        );
    }
    drop(s);
    let s = Server::open(Some(&db));
    let original = s.get(&p);
    let before = s.get(&terms);
    let body = json!({"cancel_option":"immediate"});
    bad(
        &s,
        &cancel,
        json!({"cancel_option":"immediate","allow_invoice_credit_or_void":false}),
    );
    assert_eq!(s.get(&terms), before);
    assert_eq!(s.get(&p), original);
    let preview = s.call(
        "POST",
        &cancel,
        body.clone(),
        &[ALL[0], ("Dry-Run", "true")],
        200,
    );
    assert_eq!(preview.headers["orb-dry-run"], "true");
    assert_eq!(s.get(&terms), before);
    assert_eq!(s.get(&p), original);
    assert_eq!(s.get(&customer)["balance"], "0.00");
    assert!(rows(&s.get("/credit_notes")).is_empty());
    let headers = [ALL[0], ("Idempotency-Key", "cancel-at-purchase")];
    let actual = s.call("POST", &cancel, body.clone(), &headers, 200).body;
    assert_eq!(s.call("POST", &cancel, body, &headers, 200).body, actual);
    let after = s.get(&p);
    assert_eq!(after["line_items"], invoice["line_items"]);
    assert_eq!(after["status"], "paid");
    for notes in [
        &preview.body["changed_resources"]["created_credit_notes"],
        &actual["changed_resources"]["created_credit_notes"],
        &after["credit_notes"],
    ] {
        let notes = notes.as_array().unwrap();
        assert_eq!(
            notes.iter().map(|n| money(&n["total"])).sum::<Decimal>(),
            total
        );
        assert_eq!(
            notes.len(),
            lines
                .iter()
                .filter(|l| !money(&l["amount"]).is_zero())
                .count()
        );
    }
    for note in rows(&s.get("/credit_notes")) {
        let item = &note["line_items"][0];
        let line = lines.iter().find(|l| l["name"] == item["name"]).unwrap();
        assert_eq!(item["amount"], line["amount"]);
        assert_eq!(note["type"], if paid { "refund" } else { "adjustment" });
    }
    if !paid {
        assert_eq!(after["amount_due"], "0.00");
    }
    drop(s);
    let s = Server::open(Some(&db));
    advance(&s, "2026-03-02T00:00:00Z");
    assert_eq!(s.get(&p), after);
    assert_eq!(
        s.get(&customer)["balance"],
        if paid { expected } else { "0.00" }
    );
}

#[test]
fn cancellation_reverses_discounted_advances_in_both_rounding_directions() {
    for paid in [true, false] {
        reverse_at_purchase("2", Some("2"), "4.00", false, paid);
        reverse_at_purchase("2", Some("1"), "5.00", true, paid);
    }
}

#[test]
fn cancellation_guards_and_reverses_subcent_advances() {
    for paid in [true, false] {
        for tiered in [false, true] {
            reverse_at_purchase("0.004", None, "0.01", tiered, paid);
            reverse_at_purchase("0.334", None, "1.00", tiered, paid);
        }
    }
}

#[test]
fn advance_reversal_keeps_the_manual_charge_and_its_tax() {
    let s = Server::configured(
        None,
        json!({"providers":{"invoices":{"tax_fraction":"0.10"}}}),
    );
    s.customer("a");
    let sub = advance_fees(&s, "0.334", None, false, false);
    let draft = &s.get("/invoices?status=draft")["data"][0];
    let extra = s.post(
        "/invoice_line_items",
        json!({"invoice_id":id(draft),"name":"Setup","amount":"7.00","quantity":1,
        "start_date":"2026-03-01","end_date":"2026-04-01"}),
    );
    let p = path(draft);
    let issued = ok(&s, &format!("{p}/issue"), Value::Null);
    assert_eq!(issued["amount_due"], "8.79");
    assert_eq!(issued["subtotal"], "8.00");
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"immediate"}),
    );
    let revised = s.get(&p);
    assert_eq!(revised["line_items"], issued["line_items"]);
    assert_eq!(revised["amount_due"], "7.70");
    assert_eq!(revised["status"], "issued");
    let notes = s.get("/credit_notes");
    assert_eq!(rows(&notes).len(), 3);
    for note in rows(&notes) {
        let item = &note["line_items"][0];
        assert_ne!(item["name"], extra["name"]);
        assert_eq!(item["tax_amounts"][0]["amount"], "0.03");
    }
}
