//! Reconcile the synthetic journal against the public cost, ledger and invoice paths.
use super::*;

fn calls(s: &Server, name: &str) -> Value {
    let item = s.post("/items", json!({"name":name}));
    let metric = s.post(
        "/metrics",
        json!({"name":name,"item_id":id(&item),"description":null,
        "sql":format!("SELECT SUM(units) FROM events WHERE event_name='{name}'")}),
    );
    json!({"item_id":id(&item),"name":name,"model_type":"unit","unit_config":{"unit_amount":"1"},
        "cadence":"monthly","billable_metric_id":id(&metric)})
}

fn start(s: &Server) -> (String, Value, Value, Value) {
    let c = s.customer("payer");
    advance(s, "2026-04-01T00:00:00Z");
    let prepaid = calls(s, "prepaid");
    let cash = calls(s, "cash");
    let plan=s.post("/plans",json!({"name":"Mixed","currency":"USD","prices":[{"price":prepaid},{"price":cash},
        {"price":{"item_id":cash["item_id"],"name":"Platform","model_type":"unit","unit_config":{"unit_amount":"300"},
        "fixed_price_quantity":1,"cadence":"monthly","billed_in_advance":true}}]}));
    let sub = s.post(
        "/subscriptions",
        json!({"external_customer_id":"payer","plan_id":id(&plan),"auto_issuance":true}),
    );
    let bill = s.get("/invoices")["data"][0].clone();
    assert_eq!(bill["total"], "300.00");
    assert_eq!(bill["status"], "issued");
    let recorded = report_action(
        s,
        json!({"kind":"invoice_line","source":"issued","invoice":id(&bill),"line":id(&bill["line_items"][0])}),
    );
    assert_eq!(recorded["recorded"], true);
    (c, sub, bill, prepaid)
}

#[test]
fn scoped_draw_and_ineligible_arrears_match_day_ten_journal() {
    let s = Server::open(None);
    let (c, sub, _, prepaid) = start(&s);
    let purchase = s.entry(
        &c,
        json!({"entry_type":"increment","currency":"USD","amount":100,"per_unit_cost_basis":"0.50",
        "invoice_settings":{"auto_collection":false,"net_terms":30},"expiry_date":"2026-04-30",
        "filters":[{"field":"item_id","operator":"includes","values":[prepaid["item_id"]]}]}),
    );
    let invoice = &purchase["created_invoices"][0];
    assert_eq!(invoice["total"], "50.00");
    let at = "2026-04-04T00:00:00Z";
    advance(&s, at);
    // Retry both events with their original keys before the grace window ends.
    for (name, n) in [("prepaid", 40), ("cash", 90)].repeat(2) {
        assert_eq!(
            ok(
                &s,
                "/ingest",
                json!({"events":[{"event_name":name,"external_customer_id":"payer","timestamp":at,
            "idempotency_key":name,"properties":{"units":n}}]})
            )["validation_failed"],
            json!([])
        );
    }
    advance(&s, "2026-04-11T00:00:00Z");
    assert_eq!(
        s.get(&format!("{c}/credits/balance?currency=USD"))["balance"],
        60
    );
    let ledger = s.get(&format!("{c}/credits/ledger?currency=USD"));
    assert_eq!(ledger["data"].as_array().unwrap().len(), 2);
    let debit = &ledger["data"][0];
    assert_eq!(debit["entry_type"], "decrement");
    assert_eq!(debit["entry_status"], "committed");
    assert_eq!(debit["amount"], 40);
    assert_eq!(debit["credit_block"]["id"], purchase["credit_block"]["id"]);
    let costs=s.get(&format!("/subscriptions/{}/costs?timeframe_start={at}&timeframe_end=2026-04-05T00:00:00Z&view_mode=periodic",id(&sub)));
    let prices = costs["data"][0]["per_price_costs"].as_array().unwrap();
    let charge = prices
        .iter()
        .find(|p| p["price"]["name"] == "cash")
        .unwrap();
    assert_eq!(charge["total"], "90.00");
    assert_eq!(
        prices
            .iter()
            .find(|p| p["price_id"] == debit["price_id"])
            .unwrap()["quantity"],
        40
    );
    let customer = &sub["customer"]["id"];
    let credit = json!({"id":id(&purchase),"start":"2026-04-01","end":"2026-05-01","currency":"USD",
        "dimensions":{"customer":customer,"block":id(&debit["credit_block"]),"invoice":id(invoice),"price":debit["price_id"]},
        "service":{"kind":"prepaid","basis":debit["credit_block"]["per_unit_cost_basis"],"units":purchase["amount"].to_string(),
           "draws":{"2026-04-04":debit["amount"].to_string()},"expiry":"2026-04-30"},
        "bills":[{"net":invoice["total"],"invoice_date":"2026-04-01"}]});
    let mut arrears = json!({"id":"cash","start":"2026-04-01","end":"2026-05-01","currency":"USD",
        "dimensions":{"customer":customer,"price":charge["price_id"],"metric":id(&charge["price"]["billable_metric"])},
        "service":{"kind":"usage","days":{"2026-04-04":charge["total"]}}});
    for (source, line) in [(id(debit), credit), ("costs", arrears.clone())] {
        assert_eq!(
            report_action(&s, json!({"kind":"record","source":source,"line":line}))["recorded"],
            true
        );
    }
    let report = report_action(
        &s,
        json!({"kind":"report","currency":"USD","axes":["customer"],"monthly":true,
        "start":"2026-04-01","end":"2026-04-11"}),
    );
    assert_eq!(
        report["totals"],
        json!({"recognized":"210.00","deferred":"230.00","unbilled":"90.00","billed":"350.00"})
    );
    assert_eq!(report["rows"].as_array().unwrap().len(), 1);
    let ar = report_action(
        &s,
        json!({"kind":"aging","currency":"USD","as_of":"2026-04-10"}),
    );
    assert_eq!(ar["rows"].as_array().unwrap().len(), 2);
    assert!(
        ar["rows"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["plan"] == sub["plan"]["id"] && r["amount"] == "300.00")
    );
    advance(&s, "2026-04-30T00:00:00Z");
    assert_eq!(
        s.get(&format!("{c}/credits/balance?currency=USD"))["balance"],
        0
    );
    // The close checklist and recognition guide disagree. Track both days.
    let daily = run(&s, "2026-04-01", "2026-05-01", false, &[]);
    let rows = daily["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 30);
    assert_eq!(rows[3]["date"], "2026-04-04");
    assert_eq!(rows[3]["recognized"], "120.00");
    assert_eq!(rows[29]["date"], "2026-04-30");
    assert_eq!(rows[29]["recognized"], "10.00");
    assert_eq!(
        daily["totals"],
        json!({"billed":"350.00","recognized":"410.00","deferred":"30.00","unbilled":"90.00"})
    );
    advance(&s, "2026-05-02T00:00:00Z");
    let bills = s.get("/invoices");
    let (renewal, cash) = bills["data"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|bill| {
            bill["line_items"]
                .as_array()?
                .iter()
                .find(|line| line["price"]["id"] == charge["price_id"])
                .map(|line| (bill, line))
        })
        .unwrap();
    assert_eq!(renewal["status"], "issued");
    assert_eq!(cash["amount"], "90.00");
    arrears["dimensions"]["invoice"] = renewal["id"].clone();
    let issued: runtime::Instant = renewal["invoice_date"].as_str().unwrap().parse().unwrap();
    arrears["bills"] = json!([{"net":cash["amount"],"invoice_date":issued.date_naive()}]);
    let issue = || {
        report_action(
            &s,
            json!({"kind":"record","source":"issued-arrears","line":arrears}),
        )
    };
    assert_eq!(issue(), json!({"recorded":true}));
    assert_eq!(issue(), json!({"recorded":false}));
    let axes = [Axis::Invoice, Axis::Metric, Axis::Block];
    let daily = run(&s, "2026-04-01", "2026-05-02", false, &axes);
    let monthly = run(&s, "2026-04-01", "2026-05-02", true, &axes);
    assert_eq!(daily["totals"], monthly["totals"]);
    assert_eq!(
        monthly["totals"],
        json!({"billed":"440.00","recognized":"440.00","deferred":"0.00","unbilled":"0.00"})
    );
    for report in [daily, monthly] {
        let accrual = report["events"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["source"] == "costs")
            .unwrap();
        assert_eq!(accrual["dimensions"]["invoice"], renewal["id"]);
        assert_eq!(accrual["date"], "2026-04-04");
        let rows = report["rows"].as_array().unwrap();
        let expiry = rows
            .iter()
            .find(|r| {
                r["date"] == "2026-05-01" && r["dimensions"]["block"] == debit["credit_block"]["id"]
            })
            .unwrap();
        assert_eq!(expiry["recognized"], "30.00");
        assert_eq!(expiry["deferred_change"], "-30.00");
        let usage = rows
            .iter()
            .filter(|r| r["dimensions"]["invoice"] == renewal["id"])
            .collect::<Vec<_>>();
        assert_eq!(usage.len(), 2);
        assert_eq!(usage[0]["recognized"], "90.00");
        assert_eq!(usage[1]["billed"], "90.00");
        assert_eq!(usage[1]["unbilled_change"], "-90.00");
    }
}

#[test]
fn paid_cancellation_reverses_only_unserved_days() {
    let s = Server::open(None);
    let (_, sub, bill, _) = start(&s);
    ok(
        &s,
        &format!("/invoices/{}/mark_paid", id(&bill)),
        json!({"payment_received_date":"2026-04-01"}),
    );
    advance(&s, "2026-04-20T00:00:00Z");
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"requested_date",
        "cancellation_date":"2026-04-16","allow_invoice_credit_or_void":true}),
    );
    assert_eq!(s.get("/credit_notes")["data"][0]["total"], "150.00");
    assert_eq!(
        report_action(
            &s,
            json!({"kind":"invoice_line","source":"cancel","invoice":id(&bill),"line":id(&bill["line_items"][0])})
        )["recorded"],
        true
    );
    assert_eq!(
        run(&s, "2026-04-01", "2026-04-16", false, &[])["totals"]["recognized"],
        "150.00"
    );
    assert_eq!(
        run(&s, "2026-04-16", "2026-05-01", false, &[])["totals"],
        json!({"recognized":"0.00","billed":"-150.00","deferred":"0.00","unbilled":"0.00"})
    );
}

#[test]
fn invoice_date_precedes_issue_and_void_reverses_remaining_net_only() {
    let s = Server::open(None);
    s.customer("payer");
    advance(&s, "2026-04-02T00:00:00Z");
    let item = s.post("/items", json!({"name":"Setup"}));
    let draft=s.post("/invoices",json!({"currency":"USD","external_customer_id":"payer","invoice_date":"2026-03-31","net_terms":10,
        "line_items":[{"item_id":id(&item),"name":"Setup","quantity":1,"start_date":"2026-03-01","end_date":"2026-04-01",
        "model_type":"unit","unit_config":{"unit_amount":"31"}}]}));
    let path = format!("/invoices/{}", id(&draft));
    let inv = ok(&s, &format!("{path}/issue"), Value::Null);
    let line = id(&inv["line_items"][0]);
    let import = |source: &str| {
        report_action(
            &s,
            json!({"kind":"invoice_line","source":source,"invoice":id(&inv),"line":line}),
        )
    };
    import("issued");
    let age =
        |as_of: &str| report_action(&s, json!({"kind":"aging","currency":"USD","as_of":as_of}));
    assert_eq!(age("2026-03-31")["rows"], json!([]));
    let closed = run(&s, "2026-03-01", "2026-04-01", true, &[]);
    assert_eq!(closed["totals"]["billed"], "31.00");
    for status in ["pending", "closed"] {
        s.control(json!({"op":"drain","limit":200}));
        report_action(
            &s,
            json!({"kind":"lock","month":"2026-03-01","status":status,"key":common::KEY}),
        );
    }
    advance(&s, "2026-04-04T00:00:00Z");
    s.post(
        "/credit_notes",
        json!({"reason":"order_change","line_items":[{"invoice_line_item_id":line,"amount":"4"}]}),
    );
    import("credit");
    let corrected = run(&s, "2026-04-01", "2026-04-05", false, &[]);
    assert_eq!(corrected["rows"][0]["date"], "2026-04-01");
    assert_eq!(corrected["rows"][0]["recognized"], "-4.00");
    assert_eq!(corrected["rows"][1]["billed"], "-4.00");
    advance(&s, "2026-04-06T00:00:00Z");
    ok(&s, &format!("{path}/void"), Value::Null);
    import("void");
    assert_eq!(run(&s, "2026-03-01", "2026-04-01", true, &[]), closed);
    assert_eq!(
        run(&s, "2026-04-06", "2026-04-07", false, &[])["totals"]["billed"],
        "-27.00"
    );
    assert_eq!(
        run(&s, "2026-03-01", "2026-04-07", false, &[])["totals"],
        json!({"billed":"0.00","recognized":"0.00","deferred":"0.00","unbilled":"0.00"})
    );
    assert_eq!(age("2026-04-03")["totals"], json!({"current":"31.00"}));
    assert_eq!(age("2026-04-05")["totals"], json!({"current":"27.00"}));
    assert_eq!(age("2026-04-06")["rows"], json!([]));
}

fn import(s: &Server, inv: &Value, line: &Value, source: &str) -> bool {
    report_action(
        s,
        json!({"kind":"invoice_line","source":source,"invoice":id(inv),"line":id(line)}),
    )["recorded"]
        .as_bool()
        .unwrap()
}

fn march_fees(s: &Server, zone: &str, amounts: &[&str]) -> (Value, Value) {
    march_seats(s, zone, amounts, 1)
}

fn march_seats(s: &Server, zone: &str, amounts: &[&str], seats: u32) -> (Value, Value) {
    s.post("/customers",json!({"external_customer_id":"payer","name":"Payer","email":"a@example.invalid","timezone":zone,"currency":"USD"}));
    let fees: Vec<Value> = amounts.iter().enumerate().map(|(i,amount)| {
        let name=format!("Fee{i}");
        let item=s.post("/items",json!({"name":name}));
        json!({"price":{"name":name,"item_id":id(&item),"model_type":"unit","unit_config":{"unit_amount":amount},"fixed_price_quantity":seats,"cadence":"monthly","billed_in_advance":true}})
    }).collect();
    let plan = s.post(
        "/plans",
        json!({"name":"Actual","currency":"USD","prices":fees}),
    );
    let sub = s.post(
        "/subscriptions",
        json!({"external_customer_id":"payer","plan_id":id(&plan),"auto_issuance":true}),
    );
    let inv = s.get("/invoices")["data"][0].clone();
    assert_eq!(inv["status"], "issued");
    for line in inv["line_items"].as_array().unwrap() {
        assert!(import(s, &inv, line, id(line)));
    }
    (sub, inv)
}

fn reduce_seats(s: &Server, rate: &str, credit: &str) -> (Value, Value) {
    let (sub, inv) = march_seats(s, "UTC", &[rate], 2);
    ok(
        s,
        &format!("/invoices/{}/mark_paid", id(&inv)),
        json!({"payment_received_date":"2026-03-01"}),
    );
    advance(s, "2026-03-11T00:00:00Z");
    ok(
        s,
        &format!("/subscriptions/{}/update_fixed_fee_quantity", id(&sub)),
        json!({"price_id":sub["price_intervals"][0]["price"]["id"],"quantity":1}),
    );
    let note = &s.get("/credit_notes")["data"][0];
    assert_eq!(note["total"], credit);
    assert_eq!(
        note["line_items"][0]["start_time_inclusive"],
        "2026-03-11T00:00:00Z"
    );
    (sub, inv)
}

#[test]
fn seat_reduction_preserves_served_days_across_reimport_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("seats.sqlite");
    let s = Server::open(Some(&db));
    let (_, inv) = reduce_seats(&s, "31", "21.00");
    let line = &inv["line_items"][0];
    let served = run(&s, "2026-03-01", "2026-03-11", false, &[]);
    assert_eq!(
        served["totals"],
        json!({"billed":"62.00","recognized":"20.00","deferred":"42.00","unbilled":"0.00"})
    );
    assert!(import(&s, &inv, line, "reduced"));
    drop(s);
    let s = Server::open(Some(&db));
    assert!(!import(&s, &inv, line, "reduced"));
    assert!(import(&s, &inv, line, "unchanged"));
    assert_eq!(run(&s, "2026-03-01", "2026-03-11", false, &[]), served);
    let remaining = run(&s, "2026-03-11", "2026-04-01", false, &[]);
    let rows = remaining["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 21);
    assert!(rows.iter().all(|r| r["recognized"] == "1.00"));
    assert_eq!(rows[0]["billed"], "-21.00");
    assert_eq!(remaining["totals"]["deferred"], "0.00");
    assert_eq!(
        run(&s, "2026-03-01", "2026-04-01", true, &[])["totals"]["recognized"],
        "41.00"
    );
}

#[test]
fn seat_cancellation_reverses_only_remaining_service_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("ended.sqlite");
    let s = Server::open(Some(&db));
    let (sub, inv) = reduce_seats(&s, "31", "21.00");
    let line = &inv["line_items"][0];
    assert!(import(&s, &inv, line, "reduced"));
    drop(s);
    let s = Server::open(Some(&db));
    advance(&s, "2026-03-21T00:00:00Z");
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"immediate"}),
    );
    let notes = &s.get("/credit_notes")["data"];
    assert_eq!(notes[0]["total"], "11.00");
    assert_eq!(
        s.get("/customers/external_customer_id/payer")["balance"],
        "32.00"
    );
    assert!(import(&s, &inv, line, "ended"));
    assert!(!import(&s, &inv, line, "ended"));
    let march = run(&s, "2026-03-01", "2026-04-01", false, &[Axis::CreditNote]);
    assert_eq!(
        march["totals"],
        json!({"recognized":"30.00","billed":"30.00","unbilled":"0.00","deferred":"0.00"})
    );
    for (from, to, earned) in [
        ("2026-03-01", "2026-03-11", "20.00"),
        ("2026-03-11", "2026-03-21", "10.00"),
        ("2026-03-21", "2026-04-01", "0.00"),
    ] {
        assert_eq!(run(&s, from, to, true, &[])["totals"]["recognized"], earned);
    }
    let changes: Vec<_> = march["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["source"] == "ended")
        .collect();
    assert_eq!(changes.len(), 11);
    assert!(
        changes
            .iter()
            .all(|e| e["credit_note"] == notes[0]["id"] && e["recognized"] == "-1.00")
    );
}

#[test]
fn seat_cancellation_reconciles_posted_cents_on_both_sides_of_the_reduction() {
    for (date, rate, reduction, credit, total) in [
        ("2026-03-07", "10", "6.77", "9.36", "3.87"),
        ("2026-03-11", "10", "6.77", "6.78", "6.45"),
        // A later cancellation credits 11/31 of one USD 3 seat. Rounding
        // the daily remainder of the prior USD 2.03 credit would give 1.07.
        ("2026-03-21", "3", "2.03", "1.06", "2.91"),
    ] {
        let s = Server::open(None);
        let (sub, inv) = reduce_seats(&s, rate, reduction);
        advance(&s, "2026-03-22T00:00:00Z");
        ok(
            &s,
            &format!("/subscriptions/{}/cancel", id(&sub)),
            json!({"cancel_option":"requested_date","cancellation_date":date}),
        );
        let notes = &s.get("/credit_notes")["data"];
        assert_eq!(notes[0]["total"], credit);
        assert!(import(&s, &inv, &inv["line_items"][0], "ended"));
        let march = run(&s, "2026-03-01", "2026-04-01", true, &[]);
        assert_eq!(
            march["totals"],
            json!({"recognized":total,"billed":total,"deferred":"0.00","unbilled":"0.00"})
        );
        let after = run(&s, date, "2026-04-01", false, &[]);
        assert!(
            after["rows"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["recognized"] == "0.00")
        );
    }
}

#[test]
fn seat_manual_credit_with_the_same_dates_still_spreads_over_the_whole_line() {
    let s = Server::open(None);
    let (_, inv) = march_seats(&s, "UTC", &["31"], 2);
    let line = &inv["line_items"][0];
    advance(&s, "2026-03-11T00:00:00Z");
    let note = s.post(
        "/credit_notes",
        json!({
            "reason":"order_change","start_date":"2026-03-11","end_date":"2026-03-31",
            "line_items":[{"invoice_line_item_id":id(line),"amount":"21"}]
        }),
    );
    assert_eq!(note["line_items"][0]["quantity"], 0);
    assert_eq!(
        note["line_items"][0]["start_time_inclusive"],
        "2026-03-11T00:00:00Z"
    );
    assert!(import(&s, &inv, line, "manual"));
    let served = run(&s, "2026-03-01", "2026-03-11", true, &[]);
    assert_eq!(
        served["totals"]["recognized"],
        "13.2258064516129032258064516129"
    );
}

#[test]
fn seat_reduction_import_after_close_catches_up_only_the_credited_days() {
    let s = Server::open(None);
    let (_, inv) = reduce_seats(&s, "31", "21.00");
    let line = &inv["line_items"][0];
    advance(&s, "2026-04-02T00:00:00Z");
    let march = run(&s, "2026-03-01", "2026-04-01", false, &[Axis::CreditNote]);
    for status in ["pending", "closed"] {
        s.control(json!({"op":"drain","limit":200}));
        report_action(
            &s,
            json!({"kind":"lock","month":"2026-03-01","status":status,"key":common::KEY}),
        );
    }
    assert!(import(&s, &inv, line, "late"));
    assert!(!import(&s, &inv, line, "late"));
    assert_eq!(
        run(&s, "2026-03-01", "2026-04-01", false, &[Axis::CreditNote]),
        march
    );
    let april = run(&s, "2026-04-01", "2026-04-02", false, &[Axis::CreditNote]);
    assert_eq!(april["events"].as_array().unwrap().len(), 1);
    let event = &april["events"][0];
    assert_eq!(event["catch_up"], true);
    assert_eq!(event["date"], "2026-04-01");
    assert_eq!(event["original_dates"][0], "2026-03-11");
    assert_eq!(event["original_dates"].as_array().unwrap().len(), 21);
    assert_eq!(event["recognized"], "-21.00");
    assert_eq!(event["billed"], "-21.00");
}

#[test]
fn advance_fees_converge_to_invoice_total_in_both_rounding_directions() {
    for rate in ["1.006", "1.004"] {
        let s = Server::open(None);
        let (_, inv) = march_fees(&s, "UTC", &[rate, rate]);
        assert_eq!(inv["total"], "2.01");
        advance(&s, "2026-04-01T00:00:00Z");
        let r = run(&s, "2026-03-01", "2026-04-01", true, &[Axis::Invoice]);
        assert_eq!(r["rows"][0]["dimensions"]["invoice"], id(&inv));
        assert_eq!(
            r["totals"],
            json!({"recognized":"2.01","billed":"2.01","deferred":"0.00","unbilled":"0.00"})
        );
    }
}

fn cancel_march_fee(zone: &str) {
    let s = Server::open(None);
    let (sub, inv) = march_fees(&s, zone, &["310"]);
    assert_eq!(
        run(&s, "2026-03-01", "2026-03-16", false, &[])["totals"]["recognized"],
        "150.00"
    );
    ok(
        &s,
        &format!("/invoices/{}/mark_paid", id(&inv)),
        json!({"payment_received_date":"2026-03-01"}),
    );
    advance(&s, "2026-03-21T00:00:00Z");
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-16","allow_invoice_credit_or_void":true}),
    );
    let note = s.get("/credit_notes")["data"][0].clone();
    assert_eq!(note["total"], "160.00");
    let line = &inv["line_items"][0];
    assert!(import(&s, &inv, line, "cancel"));
    assert!(!import(&s, &inv, line, "cancel"));
    assert_eq!(
        run(&s, "2026-03-16", "2026-04-01", false, &[])["totals"]["recognized"],
        "0.00"
    );
    assert_eq!(
        run(&s, "2026-03-01", "2026-04-01", true, &[])["totals"],
        json!({"recognized":"150.00","billed":"150.00","deferred":"0.00","unbilled":"0.00"})
    );
}

#[test]
fn paid_march_cancellation_utc() {
    cancel_march_fee("Etc/UTC");
}

#[test]
fn paid_march_cancellation_across_london_dst() {
    cancel_march_fee("Europe/London");
}

#[test]
fn correction_after_two_closes_posts_once_on_june_first() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("two-closes.sqlite");
    let s = Server::open(Some(&db));
    advance(&s, "2026-06-01T00:00:00Z");
    post(&s, "base", fixed()).unwrap();
    let closed = run(&s, "2026-04-01", "2026-06-01", false, &[Axis::Invoice]);
    for month in ["2026-04-01", "2026-05-01"] {
        for status in ["pending", "closed"] {
            report_action(
                &s,
                json!({"kind":"lock","month":month,"status":status,"key":common::KEY}),
            );
        }
    }
    let mut f = fixed();
    f["notes"] = json!([{"id":"note","net":"12","date":"2026-04-30"}]);
    let write = |s: &Server, source: &str, line: &Value| {
        report_action(s, json!({"kind":"record","source":source,"line":line}))
    };
    assert_eq!(write(&s, "new", &f)["recorded"], true);
    assert_eq!(write(&s, "new", &f)["recorded"], false);
    drop(s);
    let s = Server::open(Some(&db));
    assert_eq!(write(&s, "new", &f)["recorded"], false);
    assert_eq!(
        closed,
        run(&s, "2026-04-01", "2026-06-01", false, &[Axis::Invoice])
    );
    let r = run(&s, "2026-06-01", "2026-06-02", false, &[Axis::CreditNote]);
    assert_eq!(r["events"].as_array().unwrap().len(), 1);
    assert_eq!(r["events"][0]["date"], "2026-06-01");
    assert_eq!(r["events"][0]["catch_up"], true);
    assert_eq!(r["events"][0]["credit_note"], "note");
    assert_eq!(
        r["totals"],
        json!({"recognized":"-12.00","billed":"-12.00","deferred":"0.00","unbilled":"0.00"})
    );
    // Local policy keeps prior catch-ups in place. Only the new difference
    // lands in April, even though the same revision source can be retried.
    let history = report_action(
        &s,
        json!({"kind":"lock","month":"2026-04-01","status":"open","key":common::KEY}),
    );
    assert_eq!(history[4]["first_open"], "2026-04-01");
    f["notes"][0]["net"] = json!("15");
    assert_eq!(write(&s, "reopened", &f)["recorded"], true);
    assert_eq!(write(&s, "reopened", &f)["recorded"], false);
    let april = run(&s, "2026-04-01", "2026-05-01", true, &[]);
    assert_eq!(april["totals"]["recognized"], "297.00");
    assert_eq!(april["totals"]["billed"], "297.00");
    assert_eq!(
        run(&s, "2026-06-01", "2026-06-02", false, &[Axis::CreditNote]),
        r
    );
    assert_eq!(
        run(&s, "2026-04-01", "2026-06-02", true, &[])["totals"]["recognized"],
        "285.00"
    );
}

#[test]
fn taxed_one_off_reconciles_across_out_of_order_imports_and_close() {
    // One-off prices round independently. The first fee has the larger
    // error in both cases and must absorb the difference even if imported last.
    for (rates, first, second) in [
        (["1.004", "1.003"], "1.01", "1.00"),
        (["1.006", "1.007"], "1.00", "1.01"),
    ] {
        let s = Server::configured(
            None,
            json!({"providers":{"invoices":{"tax_fraction":"0.10"}}}),
        );
        s.customer("payer");
        let fees = rates.map(|rate| {
            let item = s.post("/items", json!({"name":rate}));
            json!({"item_id":id(&item),"name":rate,"quantity":1,"start_date":"2026-03-01",
                "end_date":"2026-04-01","model_type":"unit","unit_config":{"unit_amount":rate}})
        });
        let inv = s.post(
            "/invoices",
            json!({"currency":"USD","external_customer_id":"payer",
            "invoice_date":"2026-03-01","net_terms":30,"line_items":fees,"will_auto_issue":true}),
        );
        assert_eq!(inv["total"], "2.21");
        let lines = &inv["line_items"];
        assert!(import(&s, &inv, &lines[1], "second"));
        advance(&s, "2026-04-02T00:00:00Z");
        let march = || run(&s, "2026-03-01", "2026-04-01", true, &[Axis::Item]);
        let closed = march();
        assert_eq!(closed["totals"]["billed"], second);
        for status in ["pending", "closed"] {
            report_action(
                &s,
                json!({"kind":"lock","month":"2026-03-01","status":status,"key":common::KEY}),
            );
        }
        assert!(import(&s, &inv, &lines[0], "first"));
        assert!(!import(&s, &inv, &lines[0], "first"));
        assert!(!import(&s, &inv, &lines[1], "second"));
        assert_eq!(march(), closed);
        let april = run(&s, "2026-04-01", "2026-04-02", false, &[Axis::Item]);
        assert_eq!(april["events"].as_array().unwrap().len(), 1);
        let event = &april["events"][0];
        assert_eq!(event["line"], id(&lines[0]));
        assert_eq!(event["dimensions"]["item"], id(&lines[0]["price"]["item"]));
        assert_eq!(event["catch_up"], true);
        assert_eq!(event["billed"], first);
        assert_eq!(event["recognized"], first);
        assert_eq!(
            run(&s, "2026-03-01", "2026-04-02", true, &[])["totals"],
            json!({"recognized":"2.01","billed":"2.01","deferred":"0.00","unbilled":"0.00"})
        );
    }
}

#[test]
fn london_payment_midnight_and_service_days_use_separate_clocks() {
    let s = Server::open(None);
    let (sub, inv) = march_fees(&s, "Europe/London", &["310"]);
    advance(&s, "2026-03-31T12:00:00Z");
    // March 29 and March 30 local midnight are both on March 29 UTC.
    assert_eq!(
        run(&s, "2026-03-29", "2026-03-30", false, &[])["totals"]["recognized"],
        "20.00"
    );
    assert_eq!(
        run(&s, "2026-03-01", "2026-04-01", false, &[])["totals"]["recognized"],
        "310.00"
    );
    ok(
        &s,
        &format!("/invoices/{}/mark_paid", id(&inv)),
        json!({"payment_received_date":"2026-03-30"}),
    );
    let age = |d: &str| report_action(&s, json!({"kind":"aging","currency":"USD","as_of":d}));
    assert_eq!(age("2026-03-29")["rows"][0]["amount"], "310.00");
    assert_eq!(age("2026-03-30")["rows"], json!([]));

    // Cancel only the second of the two shares posted on March 29 UTC.
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-30",
            "allow_invoice_credit_or_void":true}),
    );
    assert_eq!(s.get("/credit_notes")["data"][0]["total"], "20.00");
    assert!(import(&s, &inv, &inv["line_items"][0], "cancel"));
    assert_eq!(
        run(&s, "2026-03-29", "2026-03-30", false, &[])["totals"]["recognized"],
        "10.00"
    );
    assert_eq!(
        run(&s, "2026-03-01", "2026-04-01", false, &[])["totals"],
        json!({"recognized":"290.00","billed":"290.00","deferred":"0.00","unbilled":"0.00"})
    );
}

#[test]
fn london_october_service_crosses_a_closed_utc_month_and_the_clock_change() {
    let s = Server::open(None);
    s.post(
        "/customers",
        json!({"external_customer_id":"payer","name":"Payer","email":"a@example.invalid",
            "timezone":"Europe/London","currency":"USD"}),
    );
    advance(&s, "2026-11-02T00:00:00Z");
    let item = s.post("/items", json!({"name":"October"}));
    let inv = s.post(
        "/invoices",
        json!({"currency":"USD","external_customer_id":"payer","invoice_date":"2026-10-01",
            "net_terms":30,"will_auto_issue":true,
            "line_items":[{"item_id":id(&item),"name":"October","quantity":1,
                "start_date":"2026-10-01","end_date":"2026-11-01","model_type":"unit",
                "unit_config":{"unit_amount":"310"}}]}),
    );
    let line = &inv["line_items"][0];
    assert_eq!(line["start_date"], "2026-09-30T23:00:00Z");
    assert_eq!(line["end_date"], "2026-11-01T00:00:00Z");
    for status in ["pending", "closed"] {
        s.control(json!({"op":"drain","limit":200}));
        report_action(
            &s,
            json!({"kind":"lock","month":"2026-09-01","status":status,"key":common::KEY}),
        );
    }
    assert!(import(&s, &inv, line, "october"));
    let october = run(&s, "2026-10-01", "2026-11-01", false, &[]);
    let catchups: Vec<_> = october["events"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["catch_up"] == true)
        .collect();
    assert_eq!(catchups.len(), 1);
    let catchup = catchups[0];
    assert_eq!(catchup["date"], "2026-10-01");
    assert_eq!(catchup["original_dates"], json!(["2026-09-30"]));
    assert_eq!(catchup["recognized"], "10.00");
    assert_eq!(catchup["billed"], "310.00");
    assert_eq!(october["rows"][0]["recognized"], "20.00");
    assert_eq!(
        october["totals"],
        json!({"recognized":"310.00","billed":"310.00","deferred":"0.00","unbilled":"0.00"})
    );
}

fn reopened_receivable(spend: Option<&str>, expected: &str) {
    let s = Server::open(None);
    let customer = s.post(
        "/customers",
        json!({"external_customer_id":"payer","name":"Payer","email":"a@example.invalid",
            "currency":"USD","timezone":"Asia/Tokyo"}),
    );
    let payer = format!("/customers/{}", id(&customer));
    s.cash(&payer, "increment", "5");
    let item = s.post("/items", json!({"name":"Setup"}));
    let issue = |amount: &str| {
        s.post(
            "/invoices",
            json!({"external_customer_id":"payer","currency":"USD","invoice_date":"2026-03-01",
                "will_auto_issue":true,"net_terms":0,"auto_collection":false,
                "line_items":[{"item_id":id(&item),"name":"Setup","start_date":"2026-03-01",
                "end_date":"2026-04-01","quantity":1,"model_type":"unit","unit_config":{"unit_amount":amount}}]}),
        )
    };
    let inv = issue("10");
    let path = format!("/invoices/{}", id(&inv));
    let line = &inv["line_items"][0];
    assert_eq!(inv["amount_due"], "5.00");
    assert!(import(&s, &inv, line, "issued"));

    // Post both changes at exactly midnight in Tokyo, on March 2 and March 4.
    advance(&s, "2026-03-01T15:00:00Z");
    let note = s.post(
        "/credit_notes",
        json!({"reason":"order_change","line_items":[{"invoice_line_item_id":id(line),"amount":"7"}]}),
    );
    assert_eq!(s.get(&path)["amount_due"], "0.00");
    assert_eq!(s.get(&payer)["balance"], "2.00");
    advance(&s, "2026-03-02T15:00:00Z");
    if let Some(amount) = spend {
        assert_eq!(issue(amount)["amount_due"], "0.00");
    }
    advance(&s, "2026-03-03T15:00:00Z");
    s.control(json!({"op":"payment","action":{"kind":"void_adjustment","note":id(&note)}}));
    assert_eq!(s.get(&path)["amount_due"], expected);
    advance(&s, "2026-03-04T15:00:00Z");

    let age =
        |as_of: &str| report_action(&s, json!({"kind":"aging","currency":"USD","as_of":as_of}));
    assert_eq!(age("2026-03-01")["rows"][0]["amount"], "5.00");
    for day in ["2026-03-02", "2026-03-03"] {
        assert_eq!(age(day)["rows"], json!([]));
    }
    let reopened = age("2026-03-04");
    assert_eq!(reopened["rows"][0]["invoice"], id(&inv));
    assert_eq!(reopened["rows"][0]["amount"], expected);
    assert_eq!(reopened["totals"], json!({"1-30":expected}));

    // Cash changes affect collections only. Reimport the first bill after the note void.
    assert!(import(&s, &inv, line, "reopened"));
    assert_eq!(
        run(&s, "2026-02-28", "2026-04-01", true, &[])["totals"],
        json!({"billed":"10.00","recognized":"10.00","deferred":"0.00","unbilled":"0.00"})
    );
}

#[test]
fn aging_after_released_cash_is_spent_on_another_invoice() {
    reopened_receivable(Some("2"), "7.00");
}

#[test]
fn aging_after_released_cash_is_partially_spent() {
    reopened_receivable(Some("1.25"), "6.25");
}

#[test]
fn aging_after_unspent_cash_is_reapplied_in_full() {
    reopened_receivable(None, "5.00");
}
