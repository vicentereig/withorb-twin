//! Synthetic USD. A line minimum targets seats, even when the metered
//! line that makes the invoice eligible has no reports.
use super::*;
use rust_decimal::Decimal;

fn subscribe(s: &Server, cadence: Option<&str>, invoice_level: bool) -> Value {
    seats(s, cadence, invoice_level, "10", "50")
}

fn seats(s: &Server, cadence: Option<&str>, invoice_level: bool, rate: &str, floor: &str) -> Value {
    let mut seat = fixed(s);
    seat["price"]["reference_id"] = json!("seat");
    seat["price"]["billed_in_advance"] = json!(false);
    seat["price"]["unit_config"]["unit_amount"] = json!(rate);
    let minimum = json!({"adjustment_type":"minimum","minimum_amount":floor,
        "currency":"USD","item_id":seat["price"]["item_id"],
        "applies_to_price_ids":["seat"],"is_invoice_level":invoice_level});
    let mut prices = vec![seat];
    if let Some(cadence) = cadence {
        let mut calls = usage(s);
        calls["price"]["cadence"] = json!(cadence);
        prices.push(calls);
    }
    let body = plan(s, json!(prices), json!([{"adjustment":minimum}]));
    s.post("/subscriptions", body)
}

// March 11 closes ten days of service. A deferred line still joins the
// April 1 invoice, but retains the ten-day proration and service date.
fn split_close(ending: &str, defer: bool, calls: u64, prepaid: u64) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("split.db");
    let s = Server::open(Some(&db));
    let customer = s.customer("a");
    s.entry(
        &customer,
        json!({"entry_type":"increment","currency":"USD","amount":prepaid}),
    );
    let (rate, floor, mixed_fee) = match ending {
        "Fixed" => ("31", "62", 20),
        "Calls" => ("10", "50", 50),
        _ => unreachable!(),
    };
    let sub = seats(&s, Some("monthly"), false, rate, floor);
    if calls > 0 {
        report(&s, "one", START, calls);
    }
    let closing = sub["price_intervals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["price"]["name"] == ending)
        .unwrap();
    ok(
        &s,
        &format!("/subscriptions/{}/price_intervals", id(&sub)),
        json!({"edit":[{"price_interval_id":id(closing),"end_date":"2026-03-11","can_defer_billing":defer}]}),
    );
    advance(&s, "2026-03-12T00:00:00Z");
    let early = s.get("/invoices");
    assert_eq!(rows(&early).len(), usize::from(!defer));
    if !defer {
        assert_eq!(early["data"][0]["invoice_date"], "2026-03-11T00:00:00Z");
        assert_eq!(early["data"][0]["line_items"][0]["name"], ending);
    }
    snapshot(&s, "checkpoint");
    drop(s);
    let s = Server::open(Some(&db));
    advance(&s, READY);
    let bills = s.get("/invoices");
    assert_eq!(rows(&bills).len(), if defer { 1 } else { 2 });
    assert_eq!(bills["data"][0]["invoice_date"], END);
    if !defer {
        assert_eq!(bills["data"][1], early["data"][0]);
    }
    let fee = if defer { mixed_fee } else { 10 };
    let total = fee + calls;
    let lines = rows(&bills)
        .iter()
        .flat_map(|bill| bill["line_items"].as_array().unwrap());
    let seat = lines.clone().find(|line| line["name"] == "Fixed").unwrap();
    assert_eq!(seat["adjusted_subtotal"], format!("{fee}.00"));
    let applied: Decimal = lines
        .map(|line| {
            line["credits_applied"]
                .as_str()
                .unwrap()
                .parse::<Decimal>()
                .unwrap()
        })
        .sum();
    let ledger = format!("{customer}/credits/ledger?currency=USD");
    let entries = s.get(&ledger);
    let draws = rows(&entries)
        .iter()
        .filter(|e| e["entry_type"] == "decrement");
    let projections = draws
        .clone()
        .map(|e| e["invoice_id"].as_str().unwrap())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(projections.len(), if defer || calls == 0 { 1 } else { 2 });
    let drawn: Decimal = draws
        .map(|e| e["amount"].to_string().parse::<Decimal>().unwrap())
        .sum();
    assert_eq!(drawn, applied);
    assert_eq!(applied, Decimal::from(prepaid.min(total)));
    let balance = format!("{customer}/credits/balance?currency=USD");
    let costs = s.get(&format!(
        "/subscriptions/{}/costs?timeframe_start={START}&timeframe_end={END}",
        id(&sub)
    ));
    assert_eq!(rows(&costs).last().unwrap()["total"], format!("{total}.00"));
    assert_eq!(s.get(&balance)["balance"], prepaid.saturating_sub(total));
    snapshot(&s, "restore");
    advance(&s, "2026-04-02T00:00:00Z");
    assert_eq!(s.get("/invoices"), bills);
    assert_eq!(s.get(&ledger), entries);
    assert_eq!(s.get(&balance)["balance"], prepaid.saturating_sub(total));
}

#[test]
fn usage_billed_early_does_not_raise_later_seat_debit() {
    for prepaid in [60, 20, 11] {
        split_close("Calls", false, 1, prepaid);
    }
    split_close("Calls", false, 0, 60);
}

#[test]
fn seats_billed_early_exclude_later_usage_even_without_reports() {
    for calls in [0, 1] {
        split_close("Fixed", false, calls, 60);
    }
}

#[test]
fn deferred_usage_still_qualifies_seats() {
    for calls in [0, 1] {
        split_close("Calls", true, calls, 60);
    }
}

#[test]
fn deferred_seat_minimum_is_prorated() {
    for calls in [0, 1] {
        split_close("Fixed", true, calls, 60);
    }
}

#[test]
fn zero_usage_minimum_ends_on_immediate_invoice_date() {
    for (defer, expected) in [(false, 20), (true, 0)] {
        let s = Server::open(None);
        let customer = s.customer("a");
        s.entry(
            &customer,
            json!({"entry_type":"increment","currency":"USD","amount":60}),
        );
        let calls = usage(&s);
        let sub = sub(&s, json!([calls]));
        ok(
            &s,
            &format!("/subscriptions/{}/price_intervals", id(&sub)),
            json!({
                "edit":[{"price_interval_id":sub["price_intervals"][0]["id"],
                    "end_date":"2026-03-11","can_defer_billing":defer}],
                "add_adjustments":[{"start_date":"start_of_term","end_date":"2026-03-11",
                    "adjustment":{"adjustment_type":"minimum","minimum_amount":"62",
                    "item_id":calls["price"]["item_id"],"currency":"USD","applies_to_all":true}}]
            }),
        );
        advance(&s, READY);
        let bills = s.get("/invoices");
        assert_eq!(rows(&bills).len(), 1);
        let line = &bills["data"][0]["line_items"][0];
        assert_eq!(line["adjusted_subtotal"], format!("{expected}.00"));
        assert_eq!(line["credits_applied"], format!("{expected}.00"));
        assert_eq!(
            s.get(&format!("{customer}/credits/balance?currency=USD"))["balance"],
            60 - expected
        );
    }
}

fn check(cadence: Option<&str>, calls: u64, prepaid: u64, invoice_level: bool) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("minimum.db");
    let s = Server::open(Some(&db));
    let customer = s.customer("a");
    if prepaid > 0 {
        s.entry(
            &customer,
            json!({"entry_type":"increment","currency":"USD","amount":prepaid}),
        );
    }
    let sub = subscribe(&s, cadence, invoice_level);
    if calls > 0 {
        report(&s, "one", START, calls);
    }
    let mixed = cadence == Some("monthly");
    let expected = if mixed { 50 + calls } else { 10 };
    let upcoming = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
    drop(s);
    let s = Server::open(Some(&db));
    advance(&s, READY);
    let bills = s.get("/invoices");
    assert_eq!(rows(&bills).len(), 1);
    let doc = &rows(&bills)[0];
    let lines = doc["line_items"].as_array().unwrap();
    assert_eq!(lines.len(), if mixed { 2 } else { 1 });
    for bill in [&upcoming, doc] {
        let seat = bill["line_items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["name"] == "Fixed")
            .unwrap();
        assert_eq!(seat["subtotal"], "10.00");
        assert_eq!(
            seat["adjusted_subtotal"],
            if mixed { "50.00" } else { "10.00" }
        );
        assert_eq!(bill["minimum"].is_object(), mixed && invoice_level);
        if mixed {
            assert_eq!(seat["adjustments"][0]["amount"], "40.00");
            assert_eq!(seat["adjustments"][0]["is_invoice_level"], invoice_level);
        } else {
            assert_eq!(seat["adjustments"], json!([]));
        }
    }
    let ledger = format!("{customer}/credits/ledger?currency=USD");
    let debits = s.get(&ledger);
    let drawn: Decimal = rows(&debits)
        .iter()
        .filter(|e| e["entry_type"] == "decrement")
        .map(|e| e["amount"].to_string().parse::<Decimal>().unwrap())
        .sum();
    let applied: Decimal = lines
        .iter()
        .map(|l| {
            l["credits_applied"]
                .as_str()
                .unwrap()
                .parse::<Decimal>()
                .unwrap()
        })
        .sum();
    assert_eq!(drawn, Decimal::from(prepaid.min(expected)));
    assert_eq!(applied, drawn);
    assert_eq!(
        doc["amount_due"],
        format!("{}.00", expected.saturating_sub(prepaid))
    );
    if prepaid > 0 {
        assert_eq!(
            s.get(&format!("{customer}/credits/balance?currency=USD"))["balance"],
            prepaid.saturating_sub(expected)
        );
    }
    let costs = s.get(&format!(
        "/subscriptions/{}/costs?timeframe_start={START}&timeframe_end={END}",
        id(&sub)
    ));
    assert_eq!(
        rows(&costs).last().unwrap()["total"],
        format!("{expected}.00")
    );
    advance(&s, "2026-04-02T00:00:00Z");
    assert_eq!(s.get("/invoices"), bills);
    assert_eq!(s.get(&ledger), debits);
}

#[test]
fn scoped_minimum_without_funds() {
    check(Some("monthly"), 1, 0, false);
}
#[test]
fn partial_prepaid_leaves_thirty_one_due() {
    check(Some("monthly"), 1, 20, false);
}
#[test]
fn exact_prepaid() {
    check(Some("monthly"), 1, 51, false);
}
#[test]
fn excess_prepaid() {
    check(Some("monthly"), 1, 60, false);
}
#[test]
fn zero_calls_still_form_mixed_invoice() {
    check(Some("monthly"), 0, 60, false);
}
#[test]
fn scoped_invoice_minimum() {
    check(Some("monthly"), 1, 60, true);
}
#[test]
fn scoped_invoice_minimum_without_reports() {
    check(Some("monthly"), 0, 60, true);
}
#[test]
fn fixed_only_arrears() {
    check(None, 0, 60, false);
}
#[test]
fn usage_billed_later_does_not_qualify_fixed_only_month() {
    check(Some("quarterly"), 0, 60, false);
}

#[test]
fn renewal_distinguishes_advance_only_target_from_shared_minimum() {
    for (scoped, expected_seat, expected_total) in
        [(true, "50.00", "51.00"), (false, "40.00", "90.00")]
    {
        let s = Server::open(None);
        s.customer("a");
        let mut seat = fixed(&s);
        seat["price"]["reference_id"] = json!("seat");
        let mut minimum = json!({"adjustment_type":"minimum","minimum_amount":"50",
            "currency":"USD","item_id":seat["price"]["item_id"]});
        if scoped {
            minimum["applies_to_price_ids"] = json!(["seat"]);
        } else {
            minimum["applies_to_all"] = json!(true);
        }
        let body = plan(
            &s,
            json!([seat, usage(&s)]),
            json!([{"adjustment":minimum}]),
        );
        let sub = s.post("/subscriptions", body);
        report(&s, "one", START, 1);
        advance(&s, READY);
        let bills = s.get("/invoices");
        assert_eq!(rows(&bills).len(), 2);
        assert_eq!(rows(&bills)[1]["total"], "40.00");
        let renewal = &rows(&bills)[0];
        assert_eq!(renewal["total"], expected_total);
        let fee = renewal["line_items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["name"] == "Fixed")
            .unwrap();
        assert_eq!(fee["adjusted_subtotal"], expected_seat);
        let costs = s.get(&format!(
            "/subscriptions/{}/costs?timeframe_start={END}&timeframe_end=2026-04-02T00:00:00Z",
            id(&sub)
        ));
        let seat = rows(&costs)[0]["per_price_costs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["price"]["name"] == "Fixed")
            .unwrap();
        assert_eq!(seat["total"], expected_seat);
    }
}
