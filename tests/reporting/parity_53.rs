//! Synthetic reporting probes. Private controls use the real local socket.
use super::*;

fn close(s: &Server, month: &str) {
    for status in ["pending", "closed"] {
        s.control(json!({"op":"drain","limit":1000}));
        let log = report_action(
            s,
            json!({"kind":"lock","month":month,"status":status,"key":common::KEY}),
        );
        assert_eq!(log.as_array().unwrap().last().unwrap()["status"], status);
    }
}

#[test]
fn first_invoice_link_preserves_closed_unbilled_usage_and_rejects_reassignment() {
    let c = control::Client::start(
        None,
        json!({"run":"usage","account":"synthetic","mode":"test"}),
    );
    let action = |a: Value| c.call(json!({"op":"reporting","action":a}));
    let record =
        |source: &str, data: &Value| action(json!({"kind":"record","source":source,"line":data}));
    let report = |start: &str, end: &str| {
        action(json!({"kind":"report","start":start,"end":end,"currency":"USD","axes":["invoice"]}))
    };
    let mut usage = line("usage", json!({"kind":"usage","days":{"2026-04-04":"90"}}));
    usage["dimensions"]
        .as_object_mut()
        .unwrap()
        .remove("invoice");
    c.ok(json!({"op":"advance","to":"2026-05-02T00:00:00Z"}));
    assert_eq!(record("unbilled", &usage), json!({"recorded":true}));
    let frozen = report("2026-04-01", "2026-05-01");
    assert_eq!(frozen["totals"]["unbilled"], "90.00");
    assert_eq!(frozen["rows"][0]["dimensions"], json!({"invoice":null}));
    for status in ["pending", "closed"] {
        let log =
            action(json!({"kind":"lock","month":"2026-04-01","status":status,"key":common::KEY}));
        assert_eq!(log.as_array().unwrap().last().unwrap()["status"], status);
    }
    usage["dimensions"]["invoice"] = json!("bill");
    assert_eq!(record("first", &usage), json!({"error":"control_rejected"}));
    usage["bills"] = json!([{"net":"90","invoice_date":"2026-04-30"}]);
    let mut wrong = usage.clone();
    wrong["dimensions"]["customer"] = json!("other");
    assert_eq!(record("first", &wrong), json!({"error":"control_rejected"}));
    let mut switched = usage.clone();
    switched["currency"] = json!("EUR");
    assert_eq!(
        record("first", &switched),
        json!({"error":"control_rejected"})
    );
    assert_eq!(report("2026-04-01", "2026-05-01"), frozen);
    assert_eq!(report("2026-05-01", "2026-05-02")["events"], json!([]));
    let eur =
        action(json!({"kind":"report","start":"2026-04-01","end":"2026-05-02","currency":"EUR"}));
    assert_eq!(eur["rows"], json!([]));
    assert_eq!(record("first", &usage), json!({"recorded":true}));
    assert_eq!(record("first", &usage), json!({"recorded":false}));
    let may = report("2026-05-01", "2026-05-02");
    assert_eq!(
        may["rows"],
        json!([{"date":"2026-05-01","dimensions":{"invoice":"bill"},
        "billed":"90.00","recognized":"0.00","deferred_change":"0.00","unbilled_change":"-90.00"}])
    );
    assert_eq!(may["totals"]["unbilled"], "0.00");
    usage["dimensions"]["invoice"] = json!("other");
    assert_eq!(
        record("replace", &usage),
        json!({"error":"control_rejected"})
    );
    assert_eq!(report("2026-04-01", "2026-05-01"), frozen);
    assert_eq!(report("2026-05-01", "2026-05-02"), may);
}

#[test]
fn invoice_link_keeps_its_original_cutoff_across_close_and_reopen() {
    let s = Server::open(None);
    advance(&s, "2026-05-03T00:00:00Z");
    let mut usage = json!({"id":"mixed","currency":"USD","dimensions":{"customer":"payer"},
        "start":"2026-03-01","end":"2026-05-02","service":{"kind":"usage",
        "days":{"2026-03-31":"10","2026-04-30":"20","2026-05-01":"30"}}});
    let record = |source: &str, data: &Value| {
        report_action(&s, json!({"kind":"record","source":source,"line":data}))["recorded"].clone()
    };
    let pivot = |end: &str| {
        report_action(
            &s,
            json!({"kind":"report","currency":"USD",
        "start":"2026-03-01","end":end,"axes":["invoice"],"monthly":true}),
        )
    };
    assert_eq!(record("accrued", &usage), true);
    let frozen = pivot("2026-05-01");
    assert_eq!(frozen["totals"]["unbilled"], "30.00");
    close(&s, "2026-04-01"); // March closes with April.
    usage["dimensions"]["invoice"] = json!("first");
    usage["bills"] = json!([{"net":"60","invoice_date":"2026-05-02"}]);
    assert_eq!(record("linked", &usage), true);
    assert_eq!(pivot("2026-05-01"), frozen);
    let linked = pivot("2026-06-01");
    assert_eq!(linked["rows"].as_array().unwrap().len(), 3);
    assert_eq!(
        linked["rows"][2],
        json!({"date":"2026-05-01","dimensions":{"invoice":"first"},
        "billed":"60.00","recognized":"30.00","deferred_change":"0.00","unbilled_change":"-30.00"})
    );
    assert_eq!(linked["events"][2]["date"], "2026-05-01");
    assert_eq!(linked["events"][2]["dimensions"]["invoice"], "first");
    assert_eq!(
        linked["totals"],
        json!({"billed":"60.00","recognized":"60.00",
        "deferred":"0.00","unbilled":"0.00"})
    );

    // A later snapshot with the same bill cannot shift attribution in either direction.
    advance(&s, "2026-06-01T00:00:00Z");
    close(&s, "2026-05-01");
    assert_eq!(record("closed", &usage), true);
    assert_eq!(pivot("2026-06-01"), linked);
    report_action(
        &s,
        json!({"kind":"lock","month":"2026-03-01","status":"open","key":common::KEY}),
    );
    assert_eq!(record("reopened", &usage), true);
    assert_eq!(record("linked", &usage), false);
    assert_eq!(pivot("2026-06-01"), linked);
}

#[test]
fn march_invoice_issued_after_close_moves_billing_and_revenue_but_not_aging() {
    let s = Server::open(None);
    s.customer("late");
    let item = s.post("/items", json!({"name":"Setup"}));
    advance(&s, "2026-03-31T12:00:00Z");
    let draft = s.post(
        "/invoices",
        json!({"currency":"USD","external_customer_id":"late",
        "invoice_date":"2026-03-31","net_terms":30,"will_auto_issue":false,
        "line_items":[{"item_id":id(&item),"name":"Setup","quantity":1,"start_date":"2026-03-01",
        "end_date":"2026-04-01","model_type":"unit","unit_config":{"unit_amount":"31"}}]}),
    );
    let path = format!("/invoices/{}", id(&draft));
    assert_eq!(s.get(&path)["status"], "draft");
    advance(&s, "2026-04-02T00:00:00Z");
    close(&s, "2026-03-01");
    let march = || run(&s, "2026-03-01", "2026-04-01", true, &[Axis::Invoice]);
    let before = march();
    let issued = ok(&s, &format!("{path}/issue"), Value::Null);
    assert_eq!(s.get(&path)["status"], "issued");
    let import = || {
        report_action(
            &s,
            json!({"kind":"invoice_line","source":"late",
        "invoice":id(&issued),"line":id(&issued["line_items"][0])}),
        )
    };
    assert_eq!(import(), json!({"recorded":true}));
    assert_eq!(import(), json!({"recorded":false}));
    assert_eq!(march(), before);
    let april = run(&s, "2026-04-01", "2026-04-03", false, &[Axis::Invoice]);
    assert_eq!(april["events"].as_array().unwrap().len(), 1);
    let event = &april["events"][0];
    assert_eq!(event["date"], "2026-04-01");
    assert_eq!(event["original_dates"].as_array().unwrap().len(), 31);
    assert_eq!(event["catch_up"], true);
    assert_eq!(event["recognized"], "31.00");
    assert_eq!(event["billed"], "31.00");
    let aging =
        |date: &str| report_action(&s, json!({"kind":"aging","currency":"USD","as_of":date}));
    assert_eq!(aging("2026-04-01")["rows"], json!([]));
    assert_eq!(aging("2026-04-02")["totals"], json!({"current":"31.00"}));
}

#[test]
fn synced_invoice_ages_through_day_92_until_manual_receipt() {
    let s = Server::open(None);
    let customer = s.post(
        "/customers",
        json!({"name":"External","email":"a@example.invalid","currency":"USD",
        "payment_provider":"stripe_invoice","payment_provider_id":"cus_synthetic"}),
    );
    let item = s.post("/items", json!({"name":"Setup"}));
    s.call(
        "PUT",
        &format!("/items/{}", id(&item)),
        json!({"external_connections":[
        {"external_connection_name":"stripe","external_entity_id":"sku"}]}),
        &[],
        200,
    );
    let doc = s.post(
        "/invoices",
        json!({"currency":"USD","customer_id":id(&customer),
        "invoice_date":"2026-03-01","net_terms":0,"will_auto_issue":true,
        "line_items":[{"item_id":id(&item),"name":"Setup","quantity":1,"start_date":"2026-03-01",
        "end_date":"2026-04-01","model_type":"unit","unit_config":{"unit_amount":"12.01"}}]}),
    );
    let path = format!("/invoices/{}", id(&doc));
    advance(&s, "2026-06-03T00:00:00Z");
    let synced = s.get(&path);
    assert_eq!(synced["status"], "synced");
    assert_eq!(synced["due_date"], "2026-03-01T00:00:00Z");
    let aging =
        |date: &str| report_action(&s, json!({"kind":"aging","currency":"USD","as_of":date}));
    // The label says 91+ but the prose says over 91. Day 91 is a local choice.
    for (date, bucket) in [
        ("2026-05-30", "61-90"),
        ("2026-05-31", "91+"),
        ("2026-06-01", "91+"),
    ] {
        assert_eq!(aging(date)["totals"], json!({(bucket):"12.01"}));
    }
    let paid = ok(
        &s,
        &format!("{path}/mark_paid"),
        json!({"payment_received_date":"2026-06-02"}),
    );
    assert_eq!(paid["status"], "paid");
    assert_eq!(s.get(&path)["payment_received_at"], "2026-06-02T00:00:00Z");
    assert_eq!(aging("2026-06-01")["totals"], json!({"91+":"12.01"}));
    assert_eq!(aging("2026-06-02")["rows"], json!([]));
}

#[test]
fn public_extension_routes_rejected_without_billing_writes() {
    let tape = serde_json::from_str(include_str!("../parity/53/extensions.json")).unwrap();
    let get = json!({"method":"GET","account":"synthetic","target":"/invoices","headers":{}});
    let mut plan = vec![(0, get.clone())];
    for target in ["/simulations", "/reports", "/custom_pricing/deploy"] {
        plan.push((
            0,
            json!({"method":"POST","account":"synthetic","target":target,"headers":{},"body":{}}),
        ));
        plan.push((0, get.clone()));
    }
    let replies = strict::replay("REPORTING-06", &tape, &plan).unwrap();
    for pair in replies[1..].chunks_exact(2) {
        assert_eq!(pair[0]["status"], 404);
        assert_eq!(pair[1], replies[0]);
    }
}
