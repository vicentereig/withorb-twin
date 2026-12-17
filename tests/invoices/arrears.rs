//! Synthetic recurring fees billed at close. March has 31 local days.
use super::*;

const CUT: &str = "2026-03-11T00:00:00Z";

fn price(s: &Server, model: &str, count: u32) -> Value {
    let item = s.post("/items", json!({"name":"Seats"}));
    let mut p = json!({"name":"Seats","item_id":id(&item),"cadence":"monthly",
        "model_type":model,"fixed_price_quantity":count,"billed_in_advance":false});
    p[format!("{model}_config")] = match model {
        "package" => json!({"package_size":10,"package_amount":"31"}),
        "package_with_allocation" => {
            json!({"package_size":"10","package_amount":"31","allocation":"2"})
        }
        "tiered_package" => json!({"package_size":"10","tiers":[
            {"tier_lower_bound":"0","per_unit":"31"},{"tier_lower_bound":"10","per_unit":"62"}]}),
        "bulk" => json!({"tiers":[{"maximum_units":10,"unit_amount":"310"},
            {"maximum_units":null,"unit_amount":"279"}]}),
        "tiered" => json!({"tiers":[{"first_unit":0,"last_unit":10,"unit_amount":"31"},
            {"first_unit":10,"last_unit":null,"unit_amount":"62"}]}),
        _ => unreachable!(),
    };
    json!({"price":p})
}

fn upcoming(s: &Server, sub: &Value) -> Value {
    s.get(&format!("/invoices/upcoming?subscription_id={}", id(sub)))
}

fn costs(s: &Server, sub: &Value, end: &str) -> Value {
    let costs = s.get(&format!(
        "/subscriptions/{}/costs?timeframe_start={START}&timeframe_end={end}",
        id(sub)
    ));
    rows(&costs).last().unwrap().clone()
}

fn change(s: &Server, sub: &Value, to: u32, scheduled: bool) {
    let url = format!("/subscriptions/{}/update_fixed_fee_quantity", id(sub));
    let mut body = json!({"price_id":sub["price_intervals"][0]["price"]["id"],
        "quantity":to,"allow_invoice_credit_or_void":false});
    if scheduled {
        body["effective_date"] = json!("2026-03-11");
    }
    ok(s, &url, body);
}

fn check(model: &str, from: u32, to: Option<u32>, daily: (u32, u32), tiers: &[&str]) {
    let expected = format!("{}.00", 10 * daily.0 + 21 * daily.1);
    for scheduled in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("bills.db");
        let s = Server::open(Some(&db));
        s.customer("a");
        let sub = sub(&s, json!([price(&s, model, from)]));
        assert_eq!(upcoming(&s, &sub)["total"], format!("{}.00", 31 * daily.0));
        if !scheduled {
            advance(&s, CUT);
        }
        if let Some(to) = to {
            change(&s, &sub, to, scheduled);
            assert!(s.invoices().is_empty());
            assert_eq!(upcoming(&s, &sub)["subtotal"], expected);
        } else {
            let body = if scheduled {
                json!({"cancel_option":"requested_date","cancellation_date":"2026-03-11"})
            } else {
                json!({"cancel_option":"immediate"})
            };
            ok(&s, &format!("/subscriptions/{}/cancel", id(&sub)), body);
        }
        drop(s);
        let s = Server::open(Some(&db));
        advance(&s, READY);
        let docs = s.get("/invoices");
        assert_eq!(rows(&docs).len(), 1);
        let bill = &rows(&docs)[0];
        let line = &bill["line_items"][0];
        assert_eq!(bill["amount_due"], expected);
        assert_eq!(line["subtotal"], expected);
        let parts = line["sub_line_items"].as_array().unwrap();
        assert_eq!(parts.len(), tiers.len());
        for (part, amount) in parts.iter().zip(tiers) {
            assert_eq!(part["amount"], *amount);
        }
        assert_eq!(
            costs(&s, &sub, if to.is_some() { END } else { CUT })["total"],
            expected
        );
        assert!(rows(&s.get("/invoices?status=draft")).is_empty());
    }
}

#[test]
fn cancel_package() {
    check("package", 10, None, (1, 0), &[]);
}
#[test]
fn cancel_bulk() {
    check("bulk", 11, None, (99, 0), &[]);
}
#[test]
fn cancel_tiered() {
    check("tiered", 11, None, (12, 0), &["100.00", "20.00"]);
}
#[test]
fn extra_package() {
    check("package", 10, Some(11), (1, 2), &[]);
}
#[test]
fn drop_package() {
    check("package", 11, Some(10), (2, 1), &[]);
}
#[test]
fn extra_seat_lowers_bulk_cost() {
    check("bulk", 10, Some(11), (100, 99), &[]);
}
#[test]
fn fewer_seats_raise_bulk_cost() {
    check("bulk", 11, Some(10), (99, 100), &[]);
}
#[test]
fn cross_tier_up() {
    check("tiered", 9, Some(11), (9, 12), &["300.00", "42.00"]);
}
#[test]
fn cross_tier_down() {
    check("tiered", 11, Some(9), (12, 9), &["289.00", "20.00"]);
}
#[test]
fn enter_second_package_tier() {
    check("tiered_package", 10, Some(11), (1, 3), &[]);
}
#[test]
fn drop_to_included_quantity() {
    check("package_with_allocation", 3, Some(2), (1, 0), &[]);
}

#[test]
fn cancellation_previews_and_spends_only_ten_prepaid_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bills.db");
    let s = Server::open(Some(&db));
    let customer = s.customer("a");
    let balance = format!("{customer}/credits/balance?currency=USD");
    s.entry(
        &customer,
        json!({"entry_type":"increment","currency":"USD","amount":20}),
    );
    let sub = sub(&s, json!([price(&s, "package", 10)]));
    advance(&s, CUT);
    let url = format!("/subscriptions/{}/cancel", id(&sub));
    let body = json!({"cancel_option":"immediate"});
    let dry = s
        .call(
            "POST",
            &url,
            body.clone(),
            &[ALL[0], ("Dry-Run", "true")],
            200,
        )
        .body;
    let predicted = &dry["changed_resources"]["created_invoices"][0];
    assert_eq!(predicted["subtotal"], "10.00");
    assert_eq!(predicted["total"], "0.00");
    assert_eq!(s.get(&balance)["balance"], 20);
    assert!(s.invoices().is_empty());
    let key = [("Idempotency-Key", "cancel-once")];
    let actual = s.call("POST", &url, body.clone(), &key, 200).body;
    assert_eq!(s.call("POST", &url, body, &key, 200).body, actual);
    drop(s);
    let s = Server::open(Some(&db));
    let docs = s.get("/invoices");
    assert_eq!(rows(&docs).len(), 1);
    let bill = &rows(&docs)[0];
    assert_eq!(bill["subtotal"], predicted["subtotal"]);
    assert_eq!(bill["status"], "paid");
    assert_eq!(bill["line_items"][0]["credits_applied"], "10.00");
    assert_eq!(bill["amount_due"], "0.00");
    assert_eq!(s.get(&balance)["balance"], 10);
    assert_eq!(costs(&s, &sub, CUT)["total"], "10.00");
}

#[test]
fn three_spans_include_a_tier_above_the_average_quantity() {
    let s = Server::open(None);
    s.customer("a");
    let sub = sub(&s, json!([price(&s, "tiered", 8)]));
    advance(&s, CUT);
    change(&s, &sub, 12, false);
    advance(&s, "2026-03-21T00:00:00Z");
    let body = json!({"price_id":sub["price_intervals"][0]["price"]["id"],"quantity":8});
    let staged = s
        .call(
            "POST",
            &format!("/subscriptions/{}/update_fixed_fee_quantity", id(&sub)),
            body,
            &[("Create-Pending-Subscription-Change", "true")],
            200,
        )
        .body;
    assert_eq!(upcoming(&s, &sub)["total"], "374.00");
    let apply = format!(
        "/subscription_changes/{}/apply",
        id(&staged["pending_subscription_change"])
    );
    ok(&s, &apply, json!({}));
    bad(&s, &apply, json!({}));
    // 21 days at eight seats and ten days at twelve.
    let pending = upcoming(&s, &sub);
    assert_eq!(pending["total"], "308.00");
    let tiers = &pending["line_items"][0]["sub_line_items"];
    assert_eq!(tiers[0]["amount"], "268.00");
    assert_eq!(tiers[1]["amount"], "40.00");
    advance(&s, READY);
    let doc = &s.get("/invoices")["data"][0];
    assert_eq!(doc["line_items"][0]["sub_line_items"], *tiers);
    assert_eq!(doc["amount_due"], "308.00");
    assert_eq!(costs(&s, &sub, END)["total"], "308.00");
}

#[test]
fn round_tier_cents_to_the_line_total() {
    let s = Server::open(None);
    s.customer("a");
    let mut p = price(&s, "tiered", 11);
    let tiers = &mut p["price"]["tiered_config"]["tiers"];
    tiers[0]["unit_amount"] = json!("0.01");
    tiers[1]["unit_amount"] = json!("0.10");
    let sub = sub(&s, json!([p]));
    advance(&s, "2026-03-02T00:00:00Z");
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"immediate"}),
    );
    let line = &s.get("/invoices")["data"][0]["line_items"][0];
    // Both tier shares are below half a cent. Together they round up.
    assert_eq!(line["subtotal"], "0.01");
    assert_eq!(line["sub_line_items"][0]["amount"], "0.00");
    assert_eq!(line["sub_line_items"][1]["amount"], "0.01");
}

#[test]
fn apply_discount_before_drawing_prepaid_on_package_change() {
    let s = Server::open(None);
    let customer = s.customer("a");
    s.entry(
        &customer,
        json!({"entry_type":"increment","currency":"USD","amount":30}),
    );
    let adj = json!([{"adjustment":{"adjustment_type":"percentage_discount",
        "percentage_discount":0.5,"applies_to_all":true}}]);
    let body = plan(&s, json!([price(&s, "package", 10)]), adj);
    let sub = s.post("/subscriptions", body);
    advance(&s, CUT);
    change(&s, &sub, 11, false);
    advance(&s, READY);
    let bill = &s.get("/invoices")["data"][0];
    let line = &bill["line_items"][0];
    assert_eq!(line["subtotal"], "52.00");
    assert_eq!(line["adjustments"][0]["amount"], "-26.00");
    assert_eq!(line["credits_applied"], "26.00");
    assert_eq!(bill["status"], "paid");
    assert_eq!(
        s.get(&format!("{customer}/credits/balance?currency=USD"))["balance"],
        4
    );
    assert_eq!(costs(&s, &sub, END)["total"], "26.00");
}

fn quarterly(s: &Server) {
    let mut p = price(s, "package", 10);
    p["price"]["cadence"] = json!("quarterly");
    p["price"]["package_config"]["package_amount"] = json!("92");
    p["price"]["invoicing_cycle_configuration"] = json!({"duration_unit":"month","duration":1});
    let sub = sub(s, json!([p]));
    advance(s, CUT);
    change(s, &sub, 11, false);
}

#[test]
fn monthly_cuts_bill_only_the_increment_on_a_quarterly_package() {
    let s = Server::open(None);
    s.customer("a");
    quarterly(&s);
    for (date, increment, prior) in [
        (READY, "52.00", "0.00"),
        ("2026-05-01T12:00:01Z", "60.00", "52.00"),
        ("2026-06-01T12:00:01Z", "62.00", "112.00"),
    ] {
        advance(&s, date);
        let doc = &s.get("/invoices")["data"][0];
        assert_eq!(doc["total"], increment);
        assert_eq!(doc["line_items"][0]["partially_invoiced_amount"], prior);
    }
}

// At the quarterly close prepaid funds can offset earlier monthly charges.
// The final bill must issue for zero and the notes must settle the excess.
fn quarterly_prepaid(funds: u32, left: u32, notes: &[&str], due: &[&str]) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bills.db");
    let s = Server::open(Some(&db));
    let c = s.customer("a");
    s.entry(
        &c,
        json!({"entry_type":"increment","currency":"USD","amount":funds}),
    );
    quarterly(&s);
    advance(&s, "2026-05-01T12:00:01Z");
    let earlier = s.get("/invoices");
    assert_eq!(rows(&earlier).len(), 2);
    drop(s);
    let s = Server::open(Some(&db));
    advance(&s, "2026-06-01T12:00:01Z");
    let docs = s.get("/invoices");
    assert_eq!(rows(&docs).len(), 3);
    let close = &rows(&docs)[0];
    assert_eq!(close["status"], "paid");
    assert_eq!(close["amount_due"], "0.00");
    assert_eq!(
        close["line_items"][0]["credits_applied"],
        format!("{}.00", funds - left)
    );
    for (i, bill) in rows(&docs)[1..].iter().enumerate() {
        assert_eq!(bill["line_items"], rows(&earlier)[i]["line_items"]);
        assert_eq!(bill["amount_due"], due[i]);
        let credit = bill["credit_notes"].as_array().unwrap();
        if let Some(total) = notes.get(i) {
            assert_eq!(credit.len(), 1);
            assert_eq!(credit[0]["total"], *total);
        } else {
            assert!(credit.is_empty());
        }
    }
    assert!(rows(&s.get("/invoices?status=draft")).is_empty());
    assert_eq!(
        s.get(&format!("{c}/credits/balance?currency=USD"))["balance"],
        left
    );
    advance(&s, "2026-06-02T00:00:00Z");
    assert_eq!(s.get("/invoices"), docs);
}

#[test]
fn quarterly_close_credits_both_earlier_package_bills() {
    quarterly_prepaid(200, 26, &["60.00", "52.00"], &["0.00", "0.00"]);
}

#[test]
fn quarterly_close_credits_only_the_excess_on_the_latest_bill() {
    quarterly_prepaid(80, 0, &["18.00"], &["42.00", "52.00"]);
}

fn paid_march(s: &Server) -> (String, Value, Value) {
    let customer = s.customer("a");
    s.entry(
        &customer,
        json!({"entry_type":"increment","currency":"USD","amount":60}),
    );
    let mut calls = usage(s);
    calls["price"]["cadence"] = json!("quarterly");
    calls["price"]["invoicing_cycle_configuration"] = json!({"duration_unit":"month","duration":1});
    let sub = sub(s, json!([calls]));
    report(s, "march", START, 10);
    advance(s, READY);
    let prior = s.get("/invoices");
    assert_eq!(prior["data"][0]["status"], "paid");
    assert_eq!(
        prior["data"][0]["line_items"][0]["credits_applied"],
        "10.00"
    );
    (customer, sub, prior)
}

#[test]
fn deferred_installment_rerates_even_without_new_reports() {
    let s = Server::open(None);
    let (customer, sub, prior) = paid_march(&s);
    let calls = &sub["price_intervals"][0];
    ok(
        &s,
        &format!("/subscriptions/{}/price_intervals", id(&sub)),
        json!({"edit":[{"price_interval_id":id(calls),
            "end_date":"2026-04-11","can_defer_billing":true}],
            "add_adjustments":[{"start_date":"2026-04-01","end_date":"2026-05-01",
                "adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.5,
                "applies_to_price_ids":[calls["price"]["id"]]}}]}),
    );
    advance(&s, "2026-05-01T12:00:01Z");
    let bills = s.get("/invoices");
    assert_eq!(bills["data"][1], prior["data"][0]);
    assert_eq!(bills["data"][0]["invoice_date"], "2026-05-01T00:00:00Z");
    assert_eq!(bills["data"][0]["line_items"][0]["credits_applied"], "5.00");
    assert_eq!(
        s.get(&format!("{customer}/credits/balance?currency=USD"))["balance"],
        55
    );
}

#[test]
fn earlier_prepaid_installment_survives_moving_the_quarterly_close() {
    let s = Server::open(None);
    let (customer, sub, prior) = paid_march(&s);
    ok(
        &s,
        &format!("/subscriptions/{}/price_intervals", id(&sub)),
        json!({"edit":[{"price_interval_id":sub["price_intervals"][0]["id"],
            "end_date":"2026-04-11","can_defer_billing":false}]}),
    );
    assert_eq!(s.get("/invoices"), prior);
    report(&s, "april", READY, 7);
    advance(&s, "2026-04-11T12:00:01Z");
    let bills = s.get("/invoices");
    assert_eq!(rows(&bills).len(), 2);
    assert_eq!(bills["data"][1], prior["data"][0]);
    let close = &bills["data"][0];
    assert_eq!(close["invoice_date"], "2026-04-11T00:00:00Z");
    assert_eq!(close["line_items"][0]["credits_applied"], "17.00");
    assert_eq!(close["amount_due"], "0.00");
    assert_eq!(
        s.get(&format!("{customer}/credits/balance?currency=USD"))["balance"],
        43
    );
}

// The May invoice closes April service, but its Calls price still rates
// from March. An April-only discount cannot change the paid March basis.
fn deferred_installment(end: &str, prepaid: bool, discount: bool) {
    const MAY: &str = "2026-05-01T00:00:00Z";
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("installments.db");
    let s = Server::open(Some(&db));
    let customer = s.customer("a");
    let mut seat = fixed(&s);
    seat["price"]["reference_id"] = json!("seat");
    seat["price"]["billed_in_advance"] = json!(false);
    seat["price"]["unit_config"]["unit_amount"] = json!("10");
    let mut terms = json!([]);
    if prepaid {
        s.entry(
            &customer,
            json!({"entry_type":"increment","currency":"USD","amount":200}),
        );
        terms = json!([{"adjustment":{"adjustment_type":"minimum","minimum_amount":"50",
            "currency":"USD","item_id":seat["price"]["item_id"],
            "is_invoice_level":false,"applies_to_price_ids":["seat"]}}]);
    }
    let mut calls = usage(&s);
    calls["price"]["cadence"] = json!("quarterly");
    calls["price"]["invoicing_cycle_configuration"] = json!({"duration_unit":"month","duration":1});
    let sub = s.post("/subscriptions", plan(&s, json!([seat, calls]), terms));
    let interval = sub["price_intervals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["price"]["name"] == "Calls")
        .unwrap();
    report(&s, "march", START, 10);
    advance(&s, READY);
    let first = s.get("/invoices")["data"][0].clone();
    let mut edit = json!({"edit":[{"price_interval_id":id(interval),
        "end_date":end,"can_defer_billing":true}]});
    if discount {
        edit["add_adjustments"] = json!([{"start_date":"2026-04-01","end_date":"2026-05-01",
            "adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.5,
            "applies_to_price_ids":[interval["price"]["id"]]}}]);
    }
    ok(
        &s,
        &format!("/subscriptions/{}/price_intervals", id(&sub)),
        edit,
    );
    report(&s, "april", READY, if discount { 24 } else { 7 });
    let preview = upcoming(&s, &sub);
    assert_eq!(preview["target_date"], MAY);
    assert_eq!(preview["line_items"].as_array().unwrap().len(), 2);
    drop(s);
    let s = Server::open(Some(&db));
    advance(&s, "2026-05-01T11:59:00Z");
    assert_eq!(rows(&s.get("/invoices")), std::slice::from_ref(&first));
    advance(&s, "2026-05-01T12:00:01Z");
    let bills = s.get("/invoices");
    assert_eq!(rows(&bills).len(), 2);
    assert_eq!(bills["data"][1], first);
    let may = &bills["data"][0];
    assert_eq!(may["invoice_date"], MAY);
    let calls = may["line_items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["name"] == "Calls")
        .unwrap();
    assert_eq!(calls["start_date"], START);
    assert_eq!(calls["end_date"], format!("{end}T00:00:00Z"));
    assert_eq!(calls["adjusted_subtotal"], "17.00");
    assert_eq!(
        costs(&s, &sub, MAY)["total"],
        if prepaid { "57.00" } else { "17.00" }
    );
    if prepaid {
        assert_eq!(first["status"], "paid");
        assert_eq!(calls["credits_applied"], "17.00");
        assert_eq!(may["amount_due"], "0.00");
        assert_eq!(
            s.get(&format!("{customer}/credits/balance?currency=USD"))["balance"],
            83
        );
    } else {
        assert_eq!(calls["partially_invoiced_amount"], "10.00");
        assert_eq!(may["total"], "17.00");
    }
    advance(&s, "2026-06-01T12:00:01Z");
    let june = s.get("/invoices");
    assert_eq!(&rows(&june)[1..], rows(&bills));
    assert_eq!(june["data"][0]["line_items"].as_array().unwrap().len(), 1);
    assert_eq!(
        june["data"][0]["line_items"][0]["adjusted_subtotal"],
        "10.00"
    );
}

#[test]
fn deferred_installment_uses_discount_through_invoice_date() {
    deferred_installment("2026-04-11", false, true);
}

#[test]
fn deferred_installment_exactly_on_cut_stays_on_that_bill() {
    deferred_installment("2026-05-01", false, false);
}

#[test]
fn deferred_installment_qualifies_prepaid_minimum_once() {
    deferred_installment("2026-04-11", true, false);
}

#[test]
fn deferred_installment_preserves_prepaid_history_across_discount_change() {
    deferred_installment("2026-04-11", true, true);
}
