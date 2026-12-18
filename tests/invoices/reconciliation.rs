//! Invoice review regressions and controls on the same offline router.
use super::*;

const CUT: &str = "2026-03-11T00:00:00Z";

fn monthly(s: &Server, auto: bool) -> Value {
    let mut p = fixed(s);
    p["price"]["unit_config"]["unit_amount"] = json!("31");
    let mut body = plan(s, json!([p]), json!([]));
    body["auto_issuance"] = json!(auto);
    s.post("/subscriptions", body)
}
fn schedule(s: &Server, url: &str) {
    ok(
        s,
        &format!("{url}/cancel"),
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-11"}),
    );
}

#[test]
fn scheduled_cancellation_of_paid_month_returns_unused_days() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("scheduled.db");
    let s = Server::open(Some(&db));
    let owner = s.customer("a");
    let sub = monthly(&s, true);
    let inv = s.get("/invoices")["data"][0].clone();
    assert_eq!(inv["total"], "31.00");
    s.runtime()
        .transaction(|state| ledger::pay_invoice(state, id(&inv)))
        .unwrap();
    let url = format!("/subscriptions/{}", id(&sub));
    let paid = s.get(&path(&inv));
    let cash = format!("{owner}/balance_transactions");
    bad(
        &s,
        &format!("{url}/cancel"),
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-11","allow_invoice_credit_or_void":false}),
    );
    assert!(s.get(&url)["end_date"].is_null());
    schedule(&s, &url);
    assert_eq!(s.get(&path(&inv)), paid);
    drop(s);
    let s = Server::open(Some(&db));
    snapshot(&s, "checkpoint");
    advance(&s, READY);
    assert_eq!(s.get(&url)["status"], "ended");
    let prior = s.get(&path(&inv));
    assert_eq!(prior["status"], "paid");
    assert_eq!(prior["credit_notes"].as_array().unwrap().len(), 1);
    let note = &prior["credit_notes"][0];
    assert_eq!(note["total"], "21.00");
    assert_eq!(note["type"], "refund");
    assert_eq!(s.get(&owner)["balance"], "21.00");
    let tx = s.get(&cash);
    assert_eq!(rows(&tx).len(), 1);
    assert_eq!(tx["data"][0]["created_at"], CUT);
    assert_eq!(tx["data"][0]["credit_note"]["id"], note["id"]);
    let mut frozen = paid.clone();
    frozen["credit_notes"] = prior["credit_notes"].clone();
    assert_eq!(prior, frozen);

    snapshot(&s, "restore");
    advance(&s, "2026-03-10T23:59:59Z");
    assert_eq!(s.get(&path(&inv)), paid);
    assert!(rows(&s.get(&cash)).is_empty());
    advance(&s, CUT);
    assert_eq!(s.get(&path(&inv)), prior);
    // Another write at the same instant runs reconciliation again.
    s.call(
        "PUT",
        &owner,
        json!({"metadata":{"check":"again"}}),
        &[],
        200,
    );
    advance(&s, READY);
    assert_eq!(s.get(&cash), tx);
    assert_eq!(s.get(&path(&inv)), prior);

    snapshot(&s, "restore");
    ok(&s, &format!("{url}/unschedule_cancellation"), Value::Null);
    advance(&s, READY);
    assert_eq!(s.get(&url)["status"], "active");
    assert_eq!(s.get(&path(&inv)), paid);
    assert!(rows(&s.get(&cash)).is_empty());
    assert_eq!(s.get(&owner)["balance"], "0.00");
}

#[test]
fn scheduled_reduction_then_cancellation_only_credits_remaining_units() {
    let s = Server::open(None);
    let owner = s.customer("a");
    let mut p = fixed(&s);
    p["price"]["unit_config"]["unit_amount"] = json!("31");
    p["price"]["fixed_price_quantity"] = json!(2);
    let sub = sub(&s, json!([p]));
    let url = format!("/subscriptions/{}", id(&sub));
    let inv = s.get("/invoices")["data"][0].clone();
    ok(
        &s,
        &format!("{url}/update_fixed_fee_quantity"),
        json!({"price_id":sub["price_intervals"][0]["price"]["id"], "quantity":1,"effective_date":"2026-03-06"}),
    );
    schedule(&s, &url);
    advance(&s, "2026-03-06T00:00:00Z");
    let invoice = s.get(&path(&inv));
    assert_eq!(invoice["amount_due"], "36.00");
    assert_eq!(invoice["credit_notes"][0]["total"], "26.00");
    s.call(
        "PUT",
        &owner,
        json!({"metadata":{"check":"again"}}),
        &[],
        200,
    );
    assert_eq!(s.get(&path(&inv)), invoice);
    advance(&s, READY);
    let invoice = s.get(&path(&inv));
    assert_eq!(invoice["amount_due"], "15.00");
    assert_eq!(invoice["total"], "62.00");
    assert_eq!(invoice["credit_notes"].as_array().unwrap().len(), 2);
    assert_eq!(invoice["credit_notes"][1]["total"], "21.00");
    assert_eq!(s.get(&owner)["balance"], "0.00");
}

#[test]
fn manual_advance_draft_prorates_on_immediate_cancel() {
    let s = Server::open(None);
    s.customer("a");
    let sub = monthly(&s, false);
    let p = path(&s.get("/invoices?status=draft")["data"][0]);
    assert_eq!(s.get(&p)["total"], "31.00");
    advance(&s, "2026-03-11T00:00:00Z");
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"immediate"}),
    );
    let after = s.get(&p);
    assert_eq!(path(&after), p);
    assert_eq!(after["total"], "10.00");
    assert_eq!(after["line_items"][0]["end_date"], CUT);
    assert_eq!(after["credit_notes"], json!([]));
    let issued = ok(&s, &format!("{p}/issue"), Value::Null);
    assert_eq!(issued["total"], "10.00");
    assert_eq!(issued["service_period_end"], "2026-03-11T00:00:00Z");
}
#[test]
fn subscription_threshold_combines_monthly_and_quarterly_usage() {
    let s = Server::open(None);
    s.customer("a");
    let m = usage(&s);
    let mut q = m.clone();
    q["price"]["name"] = json!("Quarterly");
    q["price"]["cadence"] = json!("quarterly");
    let mut body = plan(&s, json!([m, q]), json!([]));
    body["invoicing_threshold"] = json!("10");
    let sub = s.post("/subscriptions", body);
    assert_eq!(sub["price_intervals"].as_array().unwrap().len(), 2);
    snapshot(&s, "checkpoint");
    report(&s, "one", START, 6);
    advance(&s, "2026-03-02T00:00:00Z");
    let docs = s.get("/invoices");
    assert_eq!(rows(&docs).len(), 1);
    let partial = &docs["data"][0];
    assert_eq!(partial["invoice_source"], "partial");
    assert_eq!(partial["total"], "12.00");
    let lines = partial["line_items"].as_array().unwrap();
    assert_eq!(lines.len(), 2);
    assert_ne!(lines[0]["price"]["id"], lines[1]["price"]["id"]);
    advance(&s, "2026-06-02T00:00:00Z");
    let closed = s.get("/invoices");
    assert_eq!(
        rows(&closed)
            .iter()
            .filter(|d| d["invoice_source"] == "partial")
            .count(),
        1
    );
    for line in lines {
        assert_eq!(line["amount"], "6.00");
        assert_eq!(line["partially_invoiced_amount"], "0.00");
        let offsets: Vec<_> = rows(&closed)
            .iter()
            .filter(|d| d["invoice_source"] == "subscription")
            .flat_map(|d| d["line_items"].as_array().unwrap())
            .filter(|l| {
                l["price"]["id"] == line["price"]["id"] && l["partially_invoiced_amount"] != "0.00"
            })
            .collect();
        assert_eq!(offsets.len(), 1);
        assert_eq!(
            offsets[0]["end_date"],
            if line["name"] == "Calls" {
                END
            } else {
                "2026-06-01T00:00:00Z"
            }
        );
        assert_eq!(offsets[0]["partially_invoiced_amount"], "6.00");
        assert_eq!(offsets[0]["amount"], "0.00");
    }
    assert!(
        rows(&closed)
            .iter()
            .all(|d| d == partial || d["total"] == "0.00")
    );
    // On a separate branch, verify both prices actually accrued six dollars.
    snapshot(&s, "restore");
    s.call(
        "PUT",
        &format!("/subscriptions/{}", id(&sub)),
        json!({"invoicing_threshold":null}),
        &[],
        200,
    );
    report(&s, "one", START, 6);
    advance(&s, "2026-06-02T00:00:00Z");
    let regular = s.get("/invoices");
    let positive: Vec<_> = rows(&regular)
        .iter()
        .flat_map(|doc| doc["line_items"].as_array().unwrap())
        .filter(|line| line["amount"] == "6.00")
        .collect();
    assert_eq!(positive.len(), 2);
    assert_ne!(positive[0]["price"]["id"], positive[1]["price"]["id"]);
}
#[test]
fn one_off_limit_one_year() {
    let s = Server::open(None);
    s.customer("a");
    let mut body = one(&s);
    body["invoice_date"] = json!("2027-03-02");
    bad(&s, "/invoices", body.clone());
    assert!(s.invoices().is_empty());
    body["invoice_date"] = json!("2027-03-01");
    assert_eq!(s.post("/invoices", body)["status"], "draft");
}
#[test]
fn immediate_cancellation_after_payment_refunds_only_unused_days_once() {
    let s = Server::open(None);
    let owner = s.customer("a");
    let sub = monthly(&s, true);
    let inv = s.get("/invoices")["data"][0].clone();
    s.runtime()
        .transaction(|state| ledger::pay_invoice(state, id(&inv)))
        .unwrap();
    let url = format!("/subscriptions/{}/cancel", id(&sub));
    advance(&s, "2026-03-11T00:00:00Z");
    let headers = [ALL[0], ("Idempotency-Key", "cancel")];
    let body = json!({"cancel_option":"immediate"});
    let first = s.call("POST", &url, body.clone(), &headers, 200).body;
    assert_eq!(s.call("POST", &url, body, &headers, 200).body, first);
    advance(&s, READY);
    assert_eq!(s.get(&owner)["balance"], "21.00");
    assert_eq!(s.get(&path(&inv))["credit_notes"][0]["total"], "21.00");
}
#[test]
fn backdated_cumulative_invoices_charge_each_increment_once() {
    let s = Server::open(None);
    s.customer("a");
    let mut q = usage(&s);
    q["price"]["cadence"] = json!("quarterly");
    q["price"]["invoicing_cycle_configuration"] = json!({"duration_unit":"month","duration":1});
    let mut body = plan(&s, json!([q]), json!([]));
    report(&s, "first", START, 10);
    advance(&s, END);
    report(&s, "second", END, 15);
    advance(&s, "2026-05-02T00:00:00Z");
    body["start_date"] = json!(START);
    s.post("/subscriptions", body);
    let bills = s.get("/invoices");
    assert_eq!(rows(&bills).len(), 2);
    assert_eq!(bills["data"][1]["total"], "10.00");
    assert_eq!(bills["data"][0]["total"], "15.00");
}

fn quarterly_usage(s: &Server, april_units: u64) -> Value {
    s.customer("a");
    let mut price = usage(s);
    price["price"]["cadence"] = json!("quarterly");
    price["price"]["invoicing_cycle_configuration"] = json!({"duration_unit":"month","duration":1});
    let mut body = plan(s, json!([price]), json!([]));
    body["start_date"] = json!(START);
    report(s, "march", START, 10);
    advance(s, END);
    report(s, "april", END, april_units);
    body
}

fn assert_cumulative_cut(response: &Value) {
    let docs = response["changed_resources"]["created_invoices"]
        .as_array()
        .unwrap();
    let may = docs
        .iter()
        .find(|d| d["invoice_date"] == "2026-05-01T00:00:00Z")
        .unwrap();
    assert_eq!(may["total"], "15.00");
    assert_eq!(may["line_items"][0]["partially_invoiced_amount"], "10.00");
}

#[test]
fn cumulative_preview_stage_and_apply_share_the_prior_cut() {
    let s = Server::open(None);
    let body = quarterly_usage(&s, 15);
    advance(&s, "2026-05-02T00:00:00Z");
    let dry = s
        .call(
            "POST",
            "/subscriptions",
            body.clone(),
            &[ALL[0], ("Dry-Run", "true")],
            201,
        )
        .body;
    assert_cumulative_cut(&dry);
    assert!(s.invoices().is_empty());
    snapshot(&s, "checkpoint");
    let direct = s
        .call("POST", "/subscriptions", body.clone(), ALL, 201)
        .body;
    assert_cumulative_cut(&direct);
    snapshot(&s, "restore");
    let pending = s
        .call(
            "POST",
            "/subscriptions",
            body,
            &[ALL[0], ("Create-Pending-Subscription-Change", "true")],
            201,
        )
        .body;
    assert_cumulative_cut(&pending);
    assert!(s.invoices().is_empty());
    let apply = format!(
        "/subscription_changes/{}/apply",
        id(&pending["pending_subscription_change"])
    );
    let applied = s.call("POST", &apply, json!({}), ALL, 200).body;
    assert_cumulative_cut(&applied["subscription"]);
    assert_eq!(open_amount(&s), 25.into());
}

fn discount_first_cut() -> Value {
    json!({"add_adjustments":[{
        "start_date":"2026-03-01","end_date":"2026-04-01",
        "adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.5,"applies_to_all":true}
    }]})
}

#[test]
fn replacing_an_earlier_cut_updates_the_next_issued_increment() {
    let s = Server::open(None);
    let body = quarterly_usage(&s, 15);
    advance(&s, "2026-05-02T00:00:00Z");
    let sub = s.post("/subscriptions", body);
    let route = format!("/subscriptions/{}/price_intervals", id(&sub));
    let edit = discount_first_cut();
    let original = s.invoices();
    let mut guarded = edit.clone();
    guarded["allow_invoice_credit_or_void"] = json!(false);
    bad(&s, &route, guarded);
    assert_eq!(s.invoices(), original);
    snapshot(&s, "checkpoint");
    let may = s.get("/invoices")["data"][0].clone();
    s.runtime()
        .transaction(|st| ledger::pay_invoice(st, id(&may)))
        .unwrap();
    let settled = s.invoices();
    bad(&s, &route, edit.clone());
    assert_eq!(s.invoices(), settled);
    snapshot(&s, "restore");
    let result = s.call("POST", &route, edit, ALL, 200).body;
    let docs = s.get("/invoices");
    assert_eq!(docs["data"][1]["total"], "5.00");
    assert_eq!(docs["data"][0]["total"], "20.00");
    assert_eq!(
        docs["data"][0]["line_items"][0]["partially_invoiced_amount"],
        "5.00"
    );
    for field in ["voided_invoices", "created_invoices"] {
        assert_eq!(
            result["changed_resources"][field].as_array().unwrap().len(),
            2
        );
    }
    assert_eq!(open_amount(&s), 25.into());
}

#[test]
fn threshold_counts_the_projected_regular_cut_once_even_at_the_boundary() {
    for (at, units) in [
        ("2026-04-15T00:00:00Z", 15),
        ("2026-04-15T00:00:00Z", 20),
        (END, 20),
    ] {
        let s = Server::open(None);
        let mut body = quarterly_usage(&s, units);
        if at != END {
            advance(&s, at);
        }
        body["invoicing_threshold"] = json!("20");
        let created = s.call("POST", "/subscriptions", body, ALL, 201).body;
        let docs = created["changed_resources"]["created_invoices"]
            .as_array()
            .unwrap();
        let partial = docs.iter().find(|d| d["invoice_source"] == "partial");
        assert_eq!(partial.is_some(), units == 20);
        if let Some(doc) = partial {
            assert_eq!(doc["total"], "20.00");
            assert_eq!(doc["line_items"][0]["partially_invoiced_amount"], "10.00");
        }
        advance(&s, "2026-06-02T00:00:00Z");
        let closed = s.get("/invoices");
        let first = rows(&closed)
            .iter()
            .find(|d| d["invoice_source"] == "subscription" && d["invoice_date"] == END)
            .unwrap();
        assert_eq!(first["total"], "10.00");
        assert_eq!(
            rows(&closed)
                .iter()
                .filter(|d| d["invoice_source"] == "partial")
                .count(),
            usize::from(units == 20)
        );
        assert_eq!(open_amount(&s), (10 + units).into());
    }
}

fn partial_during_grace(s: &Server) -> (Value, Value, Value) {
    s.customer("a");
    let mut price = usage(s);
    price["price"]["cadence"] = json!("quarterly");
    price["price"]["invoicing_cycle_configuration"] = json!({"duration_unit":"month","duration":1});
    let mut body = plan(s, json!([price]), json!([]));
    body["invoicing_threshold"] = json!("20");
    let sub = s.post("/subscriptions", body);
    report(s, "march", START, 10);
    advance(s, "2026-04-01T01:00:00Z");
    let draft = s.get("/invoices?status=draft")["data"][0].clone();
    assert_eq!(draft["total"], "10.00");
    report(s, "april", "2026-04-01T00:59:00Z", 20);
    let partial = s.get("/invoices")["data"][0].clone();
    assert_eq!(partial["invoice_source"], "partial");
    assert_eq!(partial["total"], "20.00");
    assert_eq!(
        partial["line_items"][0]["partially_invoiced_amount"],
        "10.00"
    );
    (sub, draft, partial)
}

#[test]
fn late_usage_changes_the_regular_cut_without_rebilling_the_partial() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("late.db");
    let s = Server::open(Some(&db));
    let (sub, draft, partial) = partial_during_grace(&s);
    let upcoming = format!("/invoices/upcoming?subscription_id={}", id(&sub));
    advance(&s, "2026-04-01T02:00:00Z");
    report(&s, "late", "2026-03-31T23:59:00Z", 5);
    assert_eq!(s.get(&path(&draft))["total"], "15.00");
    let next = s.get(&upcoming);
    assert_eq!(next["line_items"][0]["partially_invoiced_amount"], "35.00");
    assert_eq!(next["total"], "0.00");
    advance(&s, "2026-04-15T00:00:00Z");
    drop(s);
    let s = Server::open(Some(&db));
    assert_eq!(s.get(&path(&draft))["status"], "issued");
    report(&s, "below", "2026-04-14T23:59:00Z", 15);
    assert_eq!(s.invoices().len(), 2);
    assert_eq!(s.get(&upcoming)["total"], "15.00");
    report(&s, "exact", "2026-04-15T00:00:00Z", 5);
    let second = &s.get("/invoices")["data"][0];
    assert_eq!(second["invoice_source"], "partial");
    assert_eq!(second["total"], "20.00");
    assert_eq!(
        second["line_items"][0]["partially_invoiced_amount"],
        "35.00"
    );
    advance(&s, "2026-06-02T00:00:00Z");
    assert_eq!(s.get(&path(&partial)), partial);
    assert_eq!(open_amount(&s), 55.into());
    let closed = s.get("/invoices");
    assert_eq!(rows(&closed).len(), 5);
    for bill in &rows(&closed)[..2] {
        assert_eq!(bill["total"], "0.00");
        assert_eq!(bill["line_items"][0]["partially_invoiced_amount"], "55.00");
    }
}

#[test]
fn replacing_a_cut_rebases_the_threshold_in_preview_stage_and_apply() {
    let s = Server::open(None);
    let (sub, original, partial) = partial_during_grace(&s);
    advance(&s, "2026-04-15T00:00:00Z");
    report(&s, "below", "2026-04-14T23:59:00Z", 15);
    let before = s.invoices();
    let route = format!("/subscriptions/{}/price_intervals", id(&sub));
    let edit = discount_first_cut();
    let mut guarded = edit.clone();
    guarded["allow_invoice_credit_or_void"] = json!(false);
    bad(&s, &route, guarded);
    assert_eq!(s.invoices(), before);
    let check = |response: &Value| {
        let diff = &response["changed_resources"];
        assert_eq!(diff["voided_invoices"][0]["id"], original["id"]);
        let created = diff["created_invoices"].as_array().unwrap();
        assert_eq!(created.len(), 2);
        assert_eq!(created[0]["total"], "5.00");
        // The retained USD 20 and revised USD 5 leave exactly USD 20 unbilled.
        assert_eq!(created[1]["invoice_source"], "partial");
        assert_eq!(
            created[1]["line_items"][0]["partially_invoiced_amount"],
            "25.00"
        );
        assert_eq!(created[1]["total"], "20.00");
    };
    let dry = s.call(
        "POST",
        &route,
        edit.clone(),
        &[ALL[0], ("Dry-Run", "true")],
        200,
    );
    check(&dry.body);
    assert_eq!(s.invoices(), before);
    let pending = s
        .call(
            "POST",
            &route,
            edit,
            &[ALL[0], ("Create-Pending-Subscription-Change", "true")],
            200,
        )
        .body;
    check(&pending);
    assert_eq!(s.invoices(), before);
    let apply = format!(
        "/subscription_changes/{}/apply",
        id(&pending["pending_subscription_change"])
    );
    let applied = s.call("POST", &apply, json!({}), ALL, 200);
    check(&applied.body["subscription"]);
    assert_eq!(s.get(&path(&original))["status"], "void");
    let upcoming = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
    assert_eq!(
        upcoming["line_items"][0]["partially_invoiced_amount"],
        "45.00"
    );
    assert_eq!(upcoming["total"], "0.00");
    advance(&s, "2026-06-02T00:00:00Z");
    assert_eq!(s.get(&path(&partial)), partial);
    assert_eq!(open_amount(&s), 45.into());
}

#[test]
fn issued_cut_after_a_partial_is_corrected_atomically() {
    let s = Server::open(None);
    let (sub, first, partial) = partial_during_grace(&s);
    advance(&s, "2026-04-15T00:00:00Z");
    report(&s, "more", "2026-04-15T00:00:00Z", 8);
    advance(&s, "2026-05-02T00:00:00Z");
    let may = &s.get("/invoices")["data"][0];
    assert_eq!(may["total"], "8.00");
    let route = format!("/subscriptions/{}/price_intervals", id(&sub));
    snapshot(&s, "checkpoint");
    s.runtime()
        .transaction(|state| ledger::pay_invoice(state, id(may)))
        .unwrap();
    let settled = s.invoices();
    bad(&s, &route, discount_first_cut());
    assert_eq!(s.invoices(), settled);
    snapshot(&s, "restore");
    ok(&s, &route, discount_first_cut());
    assert_eq!(s.get(&path(&first))["status"], "void");
    assert_eq!(s.get(&path(may))["status"], "void");
    let replacement = &s.get("/invoices")["data"][0];
    assert_eq!(
        replacement["line_items"][0]["partially_invoiced_amount"],
        "25.00"
    );
    assert_eq!(replacement["total"], "13.00");
    advance(&s, "2026-06-02T00:00:00Z");
    assert_eq!(s.get(&path(&partial)), partial);
    assert_eq!(open_amount(&s), 38.into());
}

fn reduction(auto: bool, scheduled: bool) {
    let s = Server::open(None);
    let owner = s.customer("a");
    let mut p = fixed(&s);
    p["price"]["unit_config"]["unit_amount"] = json!("31");
    p["price"]["fixed_price_quantity"] = json!(2);
    let mut create = plan(&s, json!([p]), json!([]));
    create["auto_issuance"] = json!(auto);
    let sub = s.post("/subscriptions", create);
    let url = format!("/subscriptions/{}", id(&sub));
    let route = path(&s.invoices()[0]);
    let before = s.get(&route);
    assert_eq!(before["total"], "62.00");
    let cutoff = "2026-03-06T00:00:00Z";
    let mut change = json!({"price_id":sub["price_intervals"][0]["price"]["id"],"quantity":1});
    if scheduled {
        change["effective_date"] = json!("2026-03-06");
    } else {
        advance(&s, cutoff);
    }
    ok(&s, &format!("{url}/update_fixed_fee_quantity"), change);
    if scheduled {
        advance(&s, "2026-03-05T23:59:59Z");
        assert_eq!(s.get(&route), before);
        advance(&s, cutoff);
    }
    assert_eq!(
        s.get(&url)["price_intervals"][0]["fixed_fee_quantity_transitions"][0]["quantity"],
        1
    );
    // Five days at two seats plus 26 days at one, one dollar per seat-day.
    let revised = s.get(&route);
    assert_eq!(revised["amount_due"], "36.00");
    assert_eq!(
        revised["line_items"][0]["id"],
        before["line_items"][0]["id"]
    );
    s.call("PUT", &owner, json!({"metadata":{"refresh":"1"}}), &[], 200);
    assert_eq!(s.get(&route), revised);
    let issued = if auto {
        assert_eq!(revised["total"], "62.00");
        assert_eq!(revised["line_items"], before["line_items"]);
        assert_eq!(revised["credit_notes"].as_array().unwrap().len(), 1);
        assert_eq!(revised["credit_notes"][0]["total"], "26.00");
        revised
    } else {
        assert_eq!(revised["status"], "draft");
        assert_eq!(revised["subtotal"], "36.00");
        assert_eq!(revised["line_items"][0]["amount"], "36.00");
        assert_eq!(revised["credit_notes"], json!([]));
        let issued = ok(&s, &format!("{route}/issue"), Value::Null);
        assert_eq!(issued["total"], "36.00");
        assert_eq!(issued["line_items"], revised["line_items"]);
        issued
    };
    assert_eq!(issued["status"], "issued");
    assert_eq!(issued["amount_due"], "36.00");
    snapshot(&s, "checkpoint");
    advance(&s, "2026-03-31T23:59:59Z");
    assert_eq!(s.invoices().len(), 1);
    assert_eq!(s.get(&route), issued);
    assert_eq!(s.get(&owner)["balance"], "0.00");

    // A reduced draft now has 36 billed seat-days. The remaining 21 days
    // of one seat must be creditable on the same basis as the issued control.
    snapshot(&s, "restore");
    advance(&s, CUT);
    ok(
        &s,
        &format!("{url}/cancel"),
        json!({"cancel_option":"immediate"}),
    );
    advance(&s, READY);
    let canceled = s.get(&route);
    assert_eq!(canceled["line_items"], issued["line_items"]);
    assert_eq!(canceled["amount_due"], "15.00");
    let notes = canceled["credit_notes"].as_array().unwrap();
    assert_eq!(notes.len(), if auto { 2 } else { 1 });
    assert_eq!(notes.last().unwrap()["total"], "21.00");
    assert_eq!(s.get(&owner)["balance"], "0.00");
}

#[test]
fn scheduled_manual_draft() {
    reduction(false, true);
}
#[test]
fn immediate_manual_draft() {
    reduction(false, false);
}
#[test]
fn scheduled_already_issued_control() {
    reduction(true, true);
}
#[test]
fn immediate_already_issued_control() {
    reduction(true, false);
}

#[test]
fn advance_increase_then_decrease_with_one_open_draft() {
    let s = Server::open(None);
    let owner = s.customer("a");
    let sub = monthly(&s, false);
    let update = format!("/subscriptions/{}/update_fixed_fee_quantity", id(&sub));
    let price = &sub["price_intervals"][0]["price"]["id"];
    let invoice = &s.invoices()[0];
    advance(&s, "2026-03-06T00:00:00Z");
    ok(&s, &update, json!({"price_id":price,"quantity":2}));
    let second = s.get("/invoices?status=draft")["data"][0].clone();
    assert_eq!(second["total"], "26.00");
    ok(&s, &format!("{}/issue", path(invoice)), Value::Null);
    advance(&s, CUT);
    ok(&s, &update, json!({"price_id":price,"quantity":1}));
    // Of the 21 unused seat-days, half comes off each original charge.
    let first = s.get(&path(invoice));
    assert_eq!(first["total"], "31.00");
    assert_eq!(first["amount_due"], "20.50");
    assert_eq!(first["credit_notes"][0]["total"], "10.50");
    let issued = ok(&s, &format!("{}/issue", path(&second)), Value::Null);
    assert_eq!(issued["amount_due"], "15.50");
    assert_eq!(issued["credit_notes"], json!([]));
    assert_eq!(s.invoices().len(), 2);
    assert_eq!(s.get(&owner)["balance"], "0.00");
}

#[derive(Clone, Copy, PartialEq)]
enum Billing {
    Draft,
    Issued,
    Paid,
    IssuedAfterReduction,
}

fn seats(s: &Server, count: u32, auto: bool) -> Value {
    let mut p = fixed(s);
    p["price"]["unit_config"]["unit_amount"] = json!("31");
    p["price"]["fixed_price_quantity"] = json!(count);
    let mut body = plan(s, json!([p]), json!([]));
    body["auto_issuance"] = json!(auto);
    s.post("/subscriptions", body)
}

// Two seats at USD 1 each per local day. A reduction on March 11
// cannot change the cost of the five days before March 6.
fn backdate(mode: Billing, reduce: bool, day: u8, due: &str, credit: &str) {
    use Billing::*;
    let s = Server::open(None);
    let owner = s.customer("a");
    let sub = seats(&s, 2, matches!(mode, Issued | Paid));
    let url = format!("/subscriptions/{}", id(&sub));
    let invoice = &s.invoices()[0];
    let route = path(invoice);
    assert_eq!(invoice["total"], "62.00");
    if mode == Paid {
        s.runtime()
            .transaction(|st| ledger::pay_invoice(st, id(invoice)))
            .unwrap();
    }
    advance(&s, CUT);
    if reduce {
        ok(
            &s,
            &format!("{url}/update_fixed_fee_quantity"),
            json!({"price_id":sub["price_intervals"][0]["price"]["id"],"quantity":1}),
        );
        if mode == Paid {
            assert_eq!(s.get(&owner)["balance"], "21.00");
        } else {
            assert_eq!(s.get(&route)["amount_due"], "41.00");
        }
    }
    if mode == IssuedAfterReduction {
        let issued = ok(&s, &format!("{route}/issue"), Value::Null);
        assert_eq!(issued["total"], "41.00");
    }
    advance(&s, "2026-03-15T00:00:00Z");
    let cancel = format!("{url}/cancel");
    let date = format!("2026-03-{day:02}");
    let body = json!({"cancel_option":"requested_date","cancellation_date":date});
    let before = s.get(&route);
    if mode != Draft {
        let mut guarded = body.clone();
        guarded["allow_invoice_credit_or_void"] = json!(false);
        let terms = s.get(&url);
        let customer = s.get(&owner);
        bad(&s, &cancel, guarded);
        assert_eq!(s.get(&url), terms);
        assert_eq!(s.get(&owner), customer);
        let dry = s.call(
            "POST",
            &cancel,
            body.clone(),
            &[ALL[0], ("Dry-Run", "true")],
            200,
        );
        assert_eq!(
            dry.body["changed_resources"]["created_credit_notes"][0]["total"],
            credit
        );
        assert_eq!(s.get(&route), before);
        assert_eq!(s.get(&owner), customer);
    }
    let h = [ALL[0], ("Idempotency-Key", "cancel")];
    let res = s.call("POST", &cancel, body.clone(), &h, 200).body;
    assert_eq!(s.call("POST", &cancel, body, &h, 200).body, res);
    assert_eq!(s.get(&url)["end_date"], format!("{date}T00:00:00Z"));
    let notes = res["changed_resources"]["created_credit_notes"]
        .as_array()
        .unwrap();
    if mode == Draft {
        assert!(notes.is_empty());
        ok(&s, &format!("{route}/issue"), Value::Null);
    } else {
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0]["invoice_id"], invoice["id"]);
        assert_eq!(notes[0]["total"], credit);
        assert_eq!(
            notes[0]["type"],
            if mode == Paid { "refund" } else { "adjustment" }
        );
    }
    advance(&s, "2026-04-02T00:00:00Z");
    let bill = s.get(&route);
    assert_eq!(s.invoices().len(), 1);
    if mode != Draft {
        for field in ["line_items", "total", "issued_at", "paid_at", "status"] {
            assert_eq!(bill[field], before[field]);
        }
        let expected = before["credit_notes"].as_array().unwrap().clone();
        let mut actual = bill["credit_notes"].as_array().unwrap().clone();
        let posted = actual.pop().unwrap();
        assert_eq!(posted["id"], notes[0]["id"]);
        assert_eq!(posted["total"], credit);
        assert_eq!(actual, expected);
    }
    assert_eq!(bill["amount_due"], due);
    assert_eq!(
        s.get(&owner)["balance"],
        if mode == Paid { "52.00" } else { "0.00" }
    );
}

#[test]
fn issued_then_reduced() {
    backdate(Billing::Issued, true, 6, "10.00", "31.00")
}
#[test]
fn paid_then_reduced() {
    backdate(Billing::Paid, true, 6, "62.00", "31.00")
}
#[test]
fn revised_draft_issued_before_cancellation() {
    backdate(Billing::IssuedAfterReduction, true, 6, "10.00", "31.00")
}
#[test]
fn draft_then_reduced() {
    backdate(Billing::Draft, true, 6, "10.00", "0.00")
}
#[test]
fn issued_no_reduction() {
    backdate(Billing::Issued, false, 6, "10.00", "52.00")
}
#[test]
fn paid_no_reduction() {
    backdate(Billing::Paid, false, 6, "62.00", "52.00")
}
#[test]
fn issued_cut_at_reduction() {
    backdate(Billing::Issued, true, 11, "20.00", "21.00")
}
#[test]
fn issued_cut_after_reduction() {
    backdate(Billing::Issued, true, 12, "21.00", "20.00")
}

#[test]
fn backdate_deducts_the_posted_credit_after_rounding() {
    let s = Server::open(None);
    s.customer("a");
    let mut p = fixed(&s);
    p["price"]["unit_config"]["unit_amount"] = json!("10");
    p["price"]["fixed_price_quantity"] = json!(2);
    let sub = sub(&s, json!([p]));
    let url = format!("/subscriptions/{}", id(&sub));
    let route = path(&s.invoices()[0]);
    advance(&s, CUT);
    ok(
        &s,
        &format!("{url}/update_fixed_fee_quantity"),
        json!({"price_id":sub["price_intervals"][0]["price"]["id"],"quantity":1}),
    );
    assert_eq!(s.get(&route)["credit_notes"][0]["total"], "6.77");
    ok(
        &s,
        &format!("{url}/cancel"),
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-07"}),
    );
    // Six days of two seats cost 120/31. The second credit is the
    // difference between USD 16.13 unused and the USD 6.77 already posted.
    let bill = s.get(&route);
    assert_eq!(bill["amount_due"], "3.87");
    assert_eq!(bill["credit_notes"][1]["total"], "9.36");
}

#[test]
fn backdate_between_draft_reductions_after_all_units_are_credited() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("reductions.db");
    let s = Server::open(Some(&db));
    s.customer("a");
    let sub = seats(&s, 3, false);
    let url = format!("/subscriptions/{}", id(&sub));
    let route = path(&s.invoices()[0]);
    for (day, quantity) in [(4, 2), (9, 1), (11, 0)] {
        advance(&s, &format!("2026-03-{day:02}T00:00:00Z"));
        ok(
            &s,
            &format!("{url}/update_fixed_fee_quantity"),
            json!({"price_id":sub["price_intervals"][0]["price"]["id"],"quantity":quantity}),
        );
        if day == 9 {
            let issued = ok(&s, &format!("{route}/issue"), Value::Null);
            assert_eq!(issued["total"], "42.00");
        }
    }
    assert_eq!(s.get(&route)["amount_due"], "21.00");
    drop(s);
    let s = Server::open(Some(&db));
    let body = json!({"cancel_option":"requested_date","cancellation_date":"2026-03-06"});
    let cancel = format!("{url}/cancel");
    let h = [("Idempotency-Key", "backdate")];
    let committed = s.call("POST", &cancel, body.clone(), &h, 200).body;
    drop(s);
    let s = Server::open(Some(&db));
    assert_eq!(s.call("POST", &cancel, body, &h, 200).body, committed);
    advance(&s, READY);
    let bill = s.get(&route);
    // Three days at three seats plus two days at two seats.
    assert_eq!(bill["amount_due"], "13.00");
    assert_eq!(bill["credit_notes"].as_array().unwrap().len(), 2);
    assert_eq!(bill["credit_notes"][0]["total"], "21.00");
    assert_eq!(bill["credit_notes"][1]["total"], "8.00");
}

fn trial_cost_and_invoice(costs: Value, expected: &str, discount: Value) {
    let s = Server::configured(None, json!({"providers":{"costs":costs}}));
    s.customer("a");
    let plan = s.post(
        "/plans",
        json!({"name":"Trial","external_plan_id":"starter","currency":"USD","prices":[usage(&s)]}),
    );
    let sub = s.post(
        "/subscriptions",
        json!({"external_customer_id":"a","plan_id":id(&plan),"trial_duration_days":2}),
    );
    report(&s, "first", START, 10);
    let end = "2026-03-03T00:00:00Z";
    let preview = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
    advance(&s, "2026-03-03T12:00:01Z");
    let costs = s.get(&format!(
        "/subscriptions/{}/costs?timeframe_start={START}&timeframe_end={end}",
        id(&sub)
    ));
    let last = rows(&costs).last().unwrap();
    assert_eq!(last["subtotal"], "10.00");
    assert_eq!(last["total"], expected);
    let invoices = s.get("/invoices");
    assert_eq!(rows(&invoices).len(), 1);
    let invoice = &invoices["data"][0];
    assert_eq!(invoice["invoice_date"], end);
    assert_eq!(
        invoice["status"],
        if expected == "0.00" { "paid" } else { "issued" }
    );
    for doc in [&preview, invoice] {
        assert_eq!(doc["subtotal"], "10.00");
        assert_eq!(doc["total"], expected);
        assert_eq!(doc["discount"], discount);
        assert_eq!(doc["discounts"], json!([discount]));
        assert_eq!(doc["line_items"][0]["amount"], expected);
        assert_eq!(
            doc["line_items"][0]["adjustments"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }
    s.call(
        "PUT",
        &path(invoice),
        json!({"metadata":{"refresh":"1"}}),
        &[],
        200,
    );
    assert_eq!(s.get(&path(invoice))["line_items"], invoice["line_items"]);
}

#[test]
fn capped_trial() {
    trial_cost_and_invoice(
        json!({"trial_maximum":"4"}),
        "6.00",
        json!({"discount_type":"trial","trial_amount_discount":"4.00"}),
    );
}
#[test]
fn uncapped_trial_control() {
    trial_cost_and_invoice(
        json!({}),
        "0.00",
        json!({"discount_type":"trial","trial_percentage_discount":1}),
    );
}
#[test]
fn trial_plan_override_and_usage_below_cap() {
    trial_cost_and_invoice(
        json!({"trial_maximum":"4","trial_maximums":{"starter":"2.75"}}),
        "7.25",
        json!({"discount_type":"trial","trial_amount_discount":"2.75"}),
    );
    trial_cost_and_invoice(
        json!({"trial_maximum":"12"}),
        "0.00",
        json!({"discount_type":"trial","trial_amount_discount":"12.00"}),
    );
}

#[test]
fn one_trial_cap_across_mixed_cadences_and_late_usage() {
    let s = Server::configured(
        None,
        json!({"providers":{"costs":{"trial_maximum":"4.01"}}}),
    );
    s.customer("a");
    let monthly = usage(&s);
    let mut quarterly = monthly.clone();
    quarterly["price"]["name"] = json!("Extra");
    quarterly["price"]["cadence"] = json!("quarterly");
    let mut body = plan(&s, json!([monthly, quarterly]), json!([]));
    body["trial_duration_days"] = json!(2);
    body["invoicing_threshold"] = json!("1");
    let sub = s.post("/subscriptions", body);
    report(&s, "first", START, 2);
    let preview = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
    assert_eq!(preview["total"], "0.00");
    assert!(s.invoices().is_empty());
    advance(&s, "2026-03-03T00:00:00Z");
    let draft = &s.get("/invoices?status=draft")["data"][0];
    assert_eq!(draft["total"], "0.00");
    report(&s, "late", "2026-03-02T23:59:59Z", 3);
    assert_eq!(s.get(&path(draft))["total"], "5.99");
    advance(&s, "2026-03-03T12:00:01Z");
    let doc = s.get(&path(draft));
    assert_eq!(s.invoices().len(), 1);
    assert_eq!(doc["subtotal"], "10.00");
    assert_eq!(doc["amount_due"], "5.99");
    // Each price receives exactly half of the cap. The displayed amounts
    // must sum to the invoice total even when the shares contain half cents.
    let lines = doc["line_items"].as_array().unwrap();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["amount"], "3.00");
    assert_eq!(lines[0]["adjustments"][0]["amount"], "-2.00");
    assert_eq!(lines[1]["amount"], "2.99");
    assert_eq!(lines[1]["adjustments"][0]["amount"], "-2.01");
    for l in lines {
        assert_eq!(l["adjusted_subtotal"], "2.995");
    }
}

#[test]
fn cancel_after_void_and_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("replacement.db");
    let s = Server::open(Some(&db));
    let owner = s.customer("a");
    let mut seats = fixed(&s);
    seats["price"]["unit_config"]["unit_amount"] = json!("31");
    seats["price"]["fixed_price_quantity"] = json!(2);
    let mut other = fixed(&s);
    other["price"]["name"] = json!("Other");
    let sub = sub(&s, json!([seats, other]));
    let url = format!("/subscriptions/{}", id(&sub));
    let first = &s.get("/invoices")["data"][0];
    assert_eq!(first["total"], "102.00");
    advance(&s, "2026-03-03T00:00:00Z");
    let fee = sub["price_intervals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["price"]["name"] == "Other")
        .unwrap();
    ok(
        &s,
        &format!("{url}/price_intervals"),
        json!({"edit":[{"price_interval_id":id(fee),"end_date":"2026-03-01"}]}),
    );
    let voided = s.get(&path(first));
    assert_eq!(voided["status"], "void");
    let bill = &s.get("/invoices")["data"][0];
    assert_eq!(bill["amount_due"], "62.00");
    drop(s);
    let s = Server::open(Some(&db));
    advance(&s, CUT);
    let cancel = format!("{url}/cancel");
    bad(
        &s,
        &cancel,
        json!({"cancel_option":"immediate","allow_invoice_credit_or_void":false}),
    );
    assert_eq!(s.get(&path(bill)), *bill);
    ok(&s, &cancel, json!({"cancel_option":"immediate"}));
    advance(&s, READY);
    assert_eq!(s.get(&path(first)), voided);
    let after = s.get(&path(bill));
    assert_eq!(after["line_items"], bill["line_items"]);
    assert_eq!(after["credit_notes"][0]["total"], "42.00");
    assert_eq!(after["amount_due"], "20.00");
    assert_eq!(rows(&s.get("/invoices")).len(), 1);
    assert_eq!(s.get(&owner)["balance"], "0.00");
}

fn transition_edit(sub: &Value, day: Option<u8>) -> Value {
    let changes = day.map_or(
        json!([]),
        |d| json!([{"effective_date":format!("2026-03-{d:02}"),"quantity":1}]),
    );
    json!({"edit":[{"price_interval_id":sub["price_intervals"][0]["id"],"fixed_fee_quantity_transitions":changes}]})
}

fn reduced(s: &Server, mode: Billing) -> (String, Value, Value) {
    let owner = s.customer("a");
    let sub = seats(s, 2, matches!(mode, Billing::Issued | Billing::Paid));
    let bill = &s.invoices()[0];
    if mode == Billing::Paid {
        s.runtime()
            .transaction(|st| ledger::pay_invoice(st, id(bill)))
            .unwrap();
    }
    advance(s, CUT);
    ok(
        s,
        &format!("/subscriptions/{}/update_fixed_fee_quantity", id(&sub)),
        json!({"price_id":sub["price_intervals"][0]["price"]["id"],"quantity":1}),
    );
    if mode == Billing::IssuedAfterReduction {
        ok(s, &format!("{}/issue", path(bill)), Value::Null);
    }
    advance(s, "2026-03-15T00:00:00Z");
    (owner, sub, s.get(&path(bill)))
}

fn open_amount(s: &Server) -> rust_decimal::Decimal {
    rows(&s.get("/invoices?status=issued"))
        .iter()
        .map(|d| {
            d["amount_due"]
                .as_str()
                .unwrap()
                .parse::<rust_decimal::Decimal>()
                .unwrap()
        })
        .sum()
}

#[test]
fn replacing_an_increase_voids_only_the_extra_charge() {
    for mode in [Billing::Issued, Billing::Paid, Billing::Draft] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("increase.db");
        let s = Server::open(Some(&db));
        let owner = s.customer("a");
        let sub = seats(&s, 2, mode != Billing::Draft);
        let base = s.invoices()[0].clone();
        if mode == Billing::Paid {
            s.runtime()
                .transaction(|st| ledger::pay_invoice(st, id(&base)))
                .unwrap();
        }
        let url = format!("/subscriptions/{}", id(&sub));
        let edit = format!("{url}/price_intervals");
        let increase = |day: Option<u8>| {
            let mut body = transition_edit(&sub, day);
            if day.is_some() {
                body["edit"][0]["fixed_fee_quantity_transitions"][0]["quantity"] = json!(3);
            }
            body
        };
        advance(&s, CUT);
        ok(&s, &edit, increase(Some(11)));
        let extra = s
            .invoices()
            .into_iter()
            .find(|d| d["total"] == "21.00")
            .unwrap();
        snapshot(&s, "checkpoint");
        for day in [Some(6), Some(15), None] {
            snapshot(&s, "restore");
            advance(&s, "2026-03-20T00:00:00Z");
            let original = s.invoices();
            let terms = s.get(&url);
            let body = increase(day);
            if mode != Billing::Draft {
                let mut guarded = body.clone();
                guarded["allow_invoice_credit_or_void"] = json!(false);
                bad(&s, &edit, guarded);
            }
            let dry = s
                .call(
                    "POST",
                    &edit,
                    body.clone(),
                    &[ALL[0], ("Dry-Run", "true")],
                    200,
                )
                .body;
            assert_eq!(s.get(&url), terms);
            assert_eq!(s.invoices(), original);
            let saved = s.call("POST", &edit, body.clone(), ALL, 200).body;
            for response in [&dry, &saved] {
                let changes = &response["changed_resources"];
                assert_eq!(changes["created_credit_notes"], json!([]));
                if mode != Billing::Draft {
                    assert_eq!(changes["voided_invoices"][0]["id"], extra["id"]);
                }
            }
            let docs = s.invoices();
            ok(&s, &edit, body);
            assert_eq!(s.invoices(), docs);
            for d in rows(&s.get("/invoices?status=draft")) {
                ok(&s, &format!("{}/issue", path(d)), Value::Null);
            }
            let opening = if mode == Billing::Paid { 0 } else { 62 };
            let expected = opening + day.map_or(0, |d| 32 - d);
            assert_eq!(open_amount(&s), expected.into());
            assert_eq!(s.get(&owner)["balance"], "0.00");
            let after = s.get(&path(&base));
            assert_eq!(after["line_items"], base["line_items"]);
            assert_eq!(after["credit_notes"], json!([]));
        }
        drop(s);
        let s = Server::open(Some(&db));
        advance(&s, "2026-03-25T00:00:00Z");
        ok(
            &s,
            &format!("{url}/cancel"),
            json!({"cancel_option":"immediate"}),
        );
        let after = s.get(&path(&base));
        assert_eq!(after["credit_notes"].as_array().unwrap().len(), 1);
        assert_eq!(after["credit_notes"][0]["total"], "14.00");
        if mode == Billing::Paid {
            assert_eq!(s.get(&owner)["balance"], "14.00");
        } else {
            assert_eq!(open_amount(&s), 48.into());
        }
    }
}

#[test]
fn resize_then_remove_an_increase_at_its_effective_instant() {
    let s = Server::open(None);
    s.customer("a");
    let sub = seats(&s, 2, true);
    let edit = format!("/subscriptions/{}/price_intervals", id(&sub));
    advance(&s, CUT);
    for (quantity, due) in [(4, 104), (3, 83), (2, 62)] {
        let mut body = transition_edit(&sub, Some(11));
        body["edit"][0]["fixed_fee_quantity_transitions"][0]["quantity"] = json!(quantity);
        ok(&s, &edit, body);
        assert_eq!(open_amount(&s), due.into());
    }
}

fn edit_reduction(mode: Billing) {
    let s = Server::open(None);
    let (owner, sub, bill) = reduced(&s, mode);
    let url = format!("/subscriptions/{}", id(&sub));
    let action = format!("{url}/price_intervals");
    assert_eq!(bill["amount_due"], "41.00");
    snapshot(&s, "checkpoint");
    for (day, due) in [(Some(6), 36), (Some(13), 43), (None, 62), (Some(11), 41)] {
        snapshot(&s, "restore");
        let body = transition_edit(&sub, day);
        let before = s.get(&url);
        let mut guarded = body.clone();
        guarded["allow_invoice_credit_or_void"] = json!(false);
        if day == Some(6) && mode == Billing::Issued {
            bad(&s, &action, guarded);
            assert_eq!(s.get(&url), before);
        }
        let preview = s
            .call(
                "POST",
                &action,
                body.clone(),
                &[ALL[0], ("Dry-Run", "true")],
                200,
            )
            .body;
        assert_eq!(s.get(&path(&bill)), bill);
        assert_eq!(s.invoices().len(), 1);
        let key = [ALL[0], ("Idempotency-Key", "move")];
        let res = s.call("POST", &action, body.clone(), &key, 200).body;
        assert_eq!(s.call("POST", &action, body.clone(), &key, 200).body, res);
        for r in [&preview, &res] {
            let changes = &r["changed_resources"];
            let invoices = changes["created_invoices"].as_array().unwrap();
            let notes = changes["created_credit_notes"].as_array().unwrap();
            assert!(changes["voided_invoices"].as_array().unwrap().is_empty());
            if mode == Billing::Issued && due > 41 {
                assert_eq!(invoices.len(), 1);
                assert_eq!(invoices[0]["total"], format!("{}.00", due - 41));
            } else {
                assert!(invoices.is_empty());
            }
            if mode == Billing::Issued && due < 41 {
                assert_eq!(notes.len(), 1);
                assert_eq!(notes[0]["total"], "5.00");
            } else {
                assert!(notes.is_empty());
            }
        }
        let docs = s.invoices();
        ok(&s, &action, body);
        assert_eq!(s.invoices(), docs);
        if mode == Billing::Draft {
            ok(&s, &format!("{}/issue", path(&bill)), Value::Null);
        } else {
            let current = s.get(&path(&bill));
            assert_eq!(current["line_items"], bill["line_items"]);
            assert_eq!(current["credit_notes"][0], bill["credit_notes"][0]);
        }
        advance(&s, "2026-03-31T23:59:59Z");
        assert_eq!(open_amount(&s), rust_decimal::Decimal::from(due));
        assert_eq!(s.get("/invoices?status=draft")["data"], json!([]));
        assert_eq!(s.get(&owner)["balance"], "0.00");
    }
}
#[test]
fn replace_issued_reduction() {
    edit_reduction(Billing::Issued)
}
#[test]
fn replace_draft_reduction() {
    edit_reduction(Billing::Draft)
}

#[test]
fn restored_seats_remain_creditable_after_restart_and_another_edit() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("restore.db");
    let s = Server::open(Some(&db));
    let (owner, sub, bill) = reduced(&s, Billing::Issued);
    let url = format!("/subscriptions/{}", id(&sub));
    let action = format!("{url}/price_intervals");
    let mut remove = transition_edit(&sub, None);
    remove["allow_invoice_credit_or_void"] = json!(false);
    ok(&s, &action, remove);
    assert_eq!(open_amount(&s), 62.into());
    drop(s);
    let s = Server::open(Some(&db));
    ok(&s, &action, transition_edit(&sub, Some(13)));
    assert_eq!(open_amount(&s), 43.into());
    ok(&s, &action, transition_edit(&sub, Some(6)));
    assert_eq!(open_amount(&s), 36.into());
    assert_eq!(s.get(&path(&bill))["credit_notes"][1]["total"], "5.00");
    schedule_cancel_at_20(&s, &url);
    advance(&s, READY);
    assert_eq!(open_amount(&s), 24.into());
    assert_eq!(s.get(&owner)["balance"], "0.00");
}
fn schedule_cancel_at_20(s: &Server, url: &str) {
    ok(
        s,
        &format!("{url}/cancel"),
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-20"}),
    );
}

#[test]
fn paid_reduction_restoration_uses_refund_once() {
    let s = Server::open(None);
    let (owner, sub, bill) = reduced(&s, Billing::Paid);
    assert_eq!(s.get(&owner)["balance"], "21.00");
    let url = format!("/subscriptions/{}", id(&sub));
    let action = format!("{url}/price_intervals");
    let body = transition_edit(&sub, Some(13));
    let staged = s
        .call(
            "POST",
            &action,
            body,
            &[("Create-Pending-Subscription-Change", "true")],
            200,
        )
        .body;
    assert_eq!(s.invoices().len(), 1);
    assert_eq!(s.get(&owner)["balance"], "21.00");
    let apply = format!(
        "/subscription_changes/{}/apply",
        id(&staged["pending_subscription_change"])
    );
    ok(&s, &apply, json!({}));
    bad(&s, &apply, json!({}));
    assert_eq!(s.get(&owner)["balance"], "19.00");
    assert_eq!(s.get(&path(&bill)), bill);
    schedule_cancel_at_20(&s, &url);
    advance(&s, READY);
    assert_eq!(s.get(&owner)["balance"], "31.00");
    assert_eq!(open_amount(&s), 0.into());
}

#[test]
fn reduced_draft_issued_then_corrected_keeps_one_manual_supplement() {
    let s = Server::open(None);
    let (_, sub, bill) = reduced(&s, Billing::IssuedAfterReduction);
    let action = format!("/subscriptions/{}/price_intervals", id(&sub));
    ok(&s, &action, transition_edit(&sub, None));
    let extra = &s.get("/invoices?status=draft")["data"][0];
    assert_eq!(extra["total"], "21.00");
    ok(&s, &action, transition_edit(&sub, Some(13)));
    assert_eq!(s.get(&path(extra))["total"], "2.00");
    assert_eq!(s.get(&path(&bill)), bill);
    ok(&s, &format!("{}/issue", path(extra)), Value::Null);
    assert_eq!(open_amount(&s), 43.into());
}

#[test]
fn scheduled_credit_guard_after_zero_seats_are_restored() {
    let s = Server::open(None);
    s.customer("a");
    let sub = seats(&s, 2, true);
    let url = format!("/subscriptions/{}", id(&sub));
    let action = format!("{url}/price_intervals");
    advance(&s, CUT);
    let mut none = transition_edit(&sub, Some(11));
    none["edit"][0]["fixed_fee_quantity_transitions"][0]["quantity"] = json!(0);
    ok(&s, &action, none);
    assert_eq!(open_amount(&s), 20.into());
    advance(&s, "2026-03-15T00:00:00Z");
    ok(&s, &action, transition_edit(&sub, None));
    assert_eq!(open_amount(&s), 62.into());
    let before = s.invoices();
    bad(
        &s,
        &format!("{url}/cancel"),
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-20","allow_invoice_credit_or_void":false}),
    );
    assert!(s.get(&url)["end_date"].is_null());
    assert_eq!(s.invoices(), before);
    schedule_cancel_at_20(&s, &url);
    advance(&s, READY);
    assert_eq!(open_amount(&s), 38.into());
}

fn corrected_seats(initial_zero: Option<u32>, scheduled: bool) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("review.sqlite");
    let s = Server::open(Some(&db));
    let owner = s.customer("a");
    let sub = seats(&s, 2, true);
    let url = format!("/subscriptions/{}", id(&sub));
    let original = s.invoices()[0].clone();
    assert_eq!(open_amount(&s), 62.into());
    let edit = |s: &Server, day: u32, qty: u32| {
        let terms = json!([{"effective_date":format!("2026-03-{day:02}"),"quantity":qty}]);
        let body = json!({"edit":[{"price_interval_id":sub["price_intervals"][0]["id"],"fixed_fee_quantity_transitions":terms}]});
        ok(s, &format!("{url}/price_intervals"), body);
    };
    if let Some(day) = initial_zero {
        advance(&s, &format!("2026-03-{day:02}T00:00:00Z"));
        edit(&s, day, 0);
        assert_eq!(open_amount(&s), (2 * (day - 1)).into());
    }
    advance(&s, "2026-03-21T00:00:00Z");
    edit(&s, 2, 1);
    // One day at two seats plus 30 days at one seat.
    assert_eq!(open_amount(&s), 32.into());
    assert_eq!(
        s.get(&path(&original))["line_items"],
        original["line_items"]
    );
    drop(s);
    let s = Server::open(Some(&db));
    if !scheduled {
        advance(&s, "2026-03-25T00:00:00Z");
    }
    let before = s.invoices();
    let prior = s.get(&url);
    let mut body = if scheduled {
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-25"})
    } else {
        json!({"cancel_option":"immediate"})
    };
    let cancel = format!("{url}/cancel");
    body["allow_invoice_credit_or_void"] = json!(false);
    bad(&s, &cancel, body.clone());
    assert_eq!(s.invoices(), before);
    assert_eq!(s.get(&url), prior);
    body["allow_invoice_credit_or_void"] = json!(true);
    ok(&s, &cancel, body);
    if scheduled {
        assert_eq!(open_amount(&s), 32.into());
    }
    advance(&s, "2026-04-02T00:00:00Z");
    assert_eq!(s.get(&owner)["balance"], "0.00");
    // Mar 1 at two seats and Mar 2-24 at one seat. Seven unused days.
    assert_eq!(open_amount(&s), 25.into());
}

#[test]
fn surviving_seat_after_rewrite_uses_corrected_basis_for_guard_and_cancellation() {
    // All four histories converge to the same effective service. The rewrite
    // produces a supplement (11), no posting (17), or an extra credit (20).
    for day in [None, Some(11), Some(17), Some(20)] {
        for scheduled in [false, true] {
            corrected_seats(day, scheduled);
        }
    }
}

fn after_settlement(paid: bool, rewrite: bool, cancel: bool) {
    let s = Server::open(None);
    let owner = s.customer("a");
    let sub = seats(&s, 2, true);
    let url = format!("/subscriptions/{}", id(&sub));
    let original = s.invoices()[0].clone();
    if paid {
        s.runtime()
            .transaction(|state| ledger::pay_invoice(state, id(&original)))
            .unwrap();
    }
    let edit = |terms: Value| {
        let body = json!({"edit":[{"price_interval_id":sub["price_intervals"][0]["id"],"fixed_fee_quantity_transitions":terms}]});
        ok(&s, &format!("{url}/price_intervals"), body);
    };
    if rewrite {
        advance(&s, "2026-03-20T00:00:00Z");
        edit(json!([{"effective_date":"2026-03-20","quantity":0}]));
    }
    advance(&s, "2026-03-21T00:00:00Z");
    edit(json!([{"effective_date":"2026-03-02","quantity":1}]));
    if paid {
        assert_eq!(s.get(&owner)["balance"], "30.00");
    } else {
        assert_eq!(open_amount(&s), 32.into());
    }
    advance(&s, "2026-03-25T00:00:00Z");
    if cancel {
        ok(
            &s,
            &format!("{url}/cancel"),
            json!({"cancel_option":"immediate"}),
        );
    } else {
        ok(
            &s,
            &format!("{url}/update_fixed_fee_quantity"),
            json!({"price_id":sub["price_intervals"][0]["price"]["id"],"quantity":0}),
        );
    }
    advance(&s, "2026-03-31T23:59:59Z");
    assert_eq!(
        s.get(&path(&original))["line_items"],
        original["line_items"]
    );
    if paid {
        assert_eq!(s.get(&owner)["balance"], "37.00");
    } else {
        assert_eq!(open_amount(&s), 25.into());
    }
}

#[test]
fn rewritten_seat_refunds_and_reductions_match_direct_history() {
    for rewrite in [false, true] {
        for paid in [false, true] {
            for cancel in [false, true] {
                after_settlement(paid, rewrite, cancel);
            }
        }
    }
}

fn with_threshold(s: &Server, price: Value, adjustment: Value) -> Value {
    let mut body = plan(s, json!([price]), json!([{"adjustment":adjustment}]));
    body["invoicing_threshold"] = json!("10");
    s.post("/subscriptions", body)
}

#[test]
fn closing_maximum_credits_latest_partials_once_after_grace() {
    for (cap, first_due, second_due) in [
        ("15", "10.00", "5.00"),
        ("7.50", "7.50", "0.00"),
        ("20", "10.00", "10.00"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("closing.db");
        let s = Server::open(Some(&db));
        let owner = s.customer("a");
        let sub = with_threshold(
            &s,
            usage(&s),
            json!({"adjustment_type":"maximum","maximum_amount":cap,"currency":"USD","applies_to_all":true}),
        );
        report(&s, "first", START, 10);
        advance(&s, CUT);
        report(&s, "second", CUT, 10);
        let before = s.get("/invoices");
        assert_eq!(rows(&before).len(), 2);
        let upcoming = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
        assert_eq!(upcoming["total"], "0.00");
        advance(&s, "2026-04-01T11:59:59Z");
        let draft = s.get("/invoices?status=draft")["data"][0].clone();
        assert_eq!(draft["total"], "0.00");
        assert_eq!(s.get("/invoices"), before);
        drop(s);
        let s = Server::open(Some(&db));
        advance(&s, READY);
        let close = s.get(&path(&draft));
        assert_eq!(close["status"], "paid");
        assert_eq!(close["issue_failed_at"], Value::Null);
        assert_eq!(close["line_items"], draft["line_items"]);
        let line = &close["line_items"][0];
        assert_eq!(line["amount"], "0.00");
        assert_eq!(
            line["adjustments"],
            upcoming["line_items"][0]["adjustments"]
        );
        assert_eq!(
            line["partially_invoiced_amount"],
            format!("{:.2}", cap.parse::<rust_decimal::Decimal>().unwrap())
        );
        for (original, due) in rows(&before).iter().zip([second_due, first_due]) {
            let current = s.get(&path(original));
            assert_eq!(current["line_items"], original["line_items"]);
            assert_eq!(current["total"], "10.00");
            assert_eq!(current["amount_due"], due);
            let notes = current["credit_notes"].as_array().unwrap();
            assert_eq!(notes.len(), usize::from(due != "10.00"));
            if let Some(note) = notes.first() {
                assert_eq!(note["type"], "adjustment");
            }
        }
        let after = s.get("/invoices");
        drop(s);
        let s = Server::open(Some(&db));
        advance(&s, "2026-04-02T00:00:00Z");
        assert_eq!(s.get("/invoices"), after);
        assert_eq!(s.get(&owner)["balance"], "0.00");
        assert!(rows(&s.get("/invoices?status=draft")).is_empty());
    }
}

#[test]
fn closing_discount_recomputes_during_grace_and_refunds_paid_partial_on_manual_issue() {
    let s = Server::open(None);
    let owner = s.customer("a");
    let sub = with_threshold(
        &s,
        usage(&s),
        json!({"adjustment_type":"amount_discount","amount_discount":"5","currency":"USD","applies_to_all":true}),
    );
    report(&s, "first", START, 10);
    let partial = s.get("/invoices")["data"][0].clone();
    s.runtime()
        .transaction(|state| ledger::pay_invoice(state, id(&partial)))
        .unwrap();
    let paid = s.get(&path(&partial));
    s.call(
        "PUT",
        &format!("/subscriptions/{}", id(&sub)),
        json!({"auto_issuance":false}),
        &[],
        200,
    );
    advance(&s, END);
    let draft = s.get("/invoices?status=draft")["data"][0].clone();
    let issue = format!("{}/issue", path(&draft));
    snapshot(&s, "checkpoint");
    for (extra, due, cash) in [
        (0, "0.00", "5.00"),
        (4, "0.00", "1.00"),
        (5, "0.00", "0.00"),
        (6, "1.00", "0.00"),
    ] {
        snapshot(&s, "restore");
        if extra > 0 {
            report(&s, "late", "2026-03-31T23:59:00Z", extra);
        }
        bad(&s, &issue, Value::Null);
        assert_eq!(s.get(&path(&partial)), paid);
        advance(&s, READY);
        assert_eq!(s.get(&owner)["balance"], "0.00");
        let invoice = ok(&s, &issue, Value::Null);
        assert_eq!(invoice["amount_due"], due);
        bad(&s, &issue, Value::Null);
        let after = s.get(&path(&partial));
        assert_eq!(after["line_items"], paid["line_items"]);
        assert_eq!(after["amount_due"], paid["amount_due"]);
        assert_eq!(s.get(&owner)["balance"], cash);
        let tx = s.get(&format!("{owner}/balance_transactions"));
        assert_eq!(rows(&tx).len(), usize::from(extra < 5));
        if extra < 5 {
            let note = &after["credit_notes"][0];
            assert_eq!(note["type"], "refund");
            assert_eq!(note["total"], cash);
            assert_eq!(tx["data"][0]["credit_note"]["id"], note["id"]);
        } else {
            assert_eq!(after, paid);
        }
    }
}

#[test]
fn closing_one_price_preserves_the_other_offset_on_a_shared_partial() {
    let s = Server::open(None);
    s.customer("a");
    let monthly = usage(&s);
    let mut quarterly = monthly.clone();
    quarterly["price"]["name"] = json!("Quarterly");
    quarterly["price"]["cadence"] = json!("quarterly");
    let mut body = plan(&s, json!([monthly, quarterly]), json!([]));
    body["invoicing_threshold"] = json!("10");
    let sub = s.post("/subscriptions", body);
    report(&s, "mar", START, 6);
    let partial = s.get("/invoices")["data"][0].clone();
    assert_eq!(partial["total"], "12.00");
    advance(&s, END);
    let route = format!("/subscriptions/{}/price_intervals", id(&sub));
    let mut edit = discount_first_cut();
    edit["add_adjustments"][0]["adjustment"] = json!({"adjustment_type":"amount_discount","amount_discount":"5","currency":"USD","applies_to_all":true});
    let before = s.invoices();
    let mut blocked = edit.clone();
    blocked["allow_invoice_credit_or_void"] = json!(false);
    bad(&s, &route, blocked);
    assert_eq!(s.invoices(), before);
    s.call(
        "POST",
        &route,
        edit.clone(),
        &[("Dry-Run", "true"), ALL[0]],
        200,
    );
    assert_eq!(s.invoices(), before);
    ok(&s, &route, edit);
    assert_eq!(s.get(&path(&partial)), partial);
    advance(&s, READY);
    let credited = s.get(&path(&partial));
    assert_eq!(credited["amount_due"], "7.00");
    assert_eq!(credited["line_items"], partial["line_items"]);
    // Four units at both prices fall short of a second threshold.
    report(&s, "apr", READY, 4);
    assert_eq!(rows(&s.get("/invoices")).len(), 2);
    advance(&s, "2026-06-02T00:00:00Z");
    assert_eq!(s.get(&path(&partial)), credited);
    assert_eq!(open_amount(&s), 15.into());
}

#[test]
fn closing_quarterly_cap_can_credit_a_regular_cut_and_a_taxed_partial() {
    let s = Server::configured(
        None,
        json!({"providers":{"invoices":{"tax_fraction":"0.10"}}}),
    );
    s.customer("a");
    let mut price = usage(&s);
    price["price"]["cadence"] = json!("quarterly");
    price["price"]["invoicing_cycle_configuration"] = json!({"duration_unit":"month","duration":1});
    with_threshold(
        &s,
        price,
        json!({"adjustment_type":"maximum","maximum_amount":"6","currency":"USD","applies_to_all":true}),
    );
    report(&s, "mar", START, 8);
    advance(&s, READY);
    let regular = s.get("/invoices")["data"][0].clone();
    assert_eq!(regular["total"], "8.80");
    report(&s, "apr", READY, 10);
    let partial = s.get("/invoices")["data"][0].clone();
    assert_eq!(partial["total"], "11.00");
    advance(&s, "2026-06-02T00:00:00Z");
    let adjusted = s.get(&path(&regular));
    assert_eq!(adjusted["credit_notes"][0]["total"], "2.20");
    assert_eq!(adjusted["amount_due"], "6.60");
    let adjusted = s.get(&path(&partial));
    assert_eq!(adjusted["credit_notes"][0]["total"], "11.00");
    assert_eq!(adjusted["amount_due"], "0.00");
    assert_eq!(open_amount(&s), rust_decimal::Decimal::new(660, 2));
}

#[test]
fn closing_backdated_quarter_issues_source_cuts_before_compensation() {
    let s = Server::open(None);
    s.customer("a");
    let mut price = usage(&s);
    price["price"]["cadence"] = json!("quarterly");
    price["price"]["invoicing_cycle_configuration"] = json!({"duration_unit":"month","duration":1});
    let mut body = plan(
        &s,
        json!([price]),
        json!([{"adjustment":{
            "adjustment_type":"amount_discount","amount_discount":"12","currency":"USD","applies_to_all":true
        }}]),
    );
    body["start_date"] = json!(START);
    report(&s, "march", START, 10);
    advance(&s, END);
    report(&s, "april", END, 10);
    advance(&s, "2026-06-02T00:00:00Z");
    s.post("/subscriptions", body);
    let invoices = s.get("/invoices");
    assert_eq!(rows(&invoices).len(), 3);
    assert_eq!(open_amount(&s), 8.into());
    assert_eq!(invoices["data"][0]["total"], "0.00");
    assert_eq!(invoices["data"][1]["credit_notes"][0]["total"], "10.00");
    assert_eq!(invoices["data"][2]["credit_notes"][0]["total"], "2.00");
    assert!(
        rows(&invoices)
            .iter()
            .all(|doc| doc["issue_failed_at"].is_null())
    );
}

#[test]
fn closing_manual_credit_waits_for_the_source_invoice() {
    let s = Server::open(None);
    s.customer("a");
    let sub = with_threshold(
        &s,
        usage(&s),
        json!({"adjustment_type":"maximum","maximum_amount":"15","currency":"USD","applies_to_all":true}),
    );
    s.call(
        "PUT",
        &format!("/subscriptions/{}", id(&sub)),
        json!({"auto_issuance":false}),
        &[],
        200,
    );
    report(&s, "mar", START, 20);
    advance(&s, READY);
    let drafts = s.get("/invoices?status=draft");
    assert_eq!(rows(&drafts).len(), 2);
    let close = format!("/invoices/summary/{}/issue", id(&drafts["data"][0]));
    let source = &drafts["data"][1];
    bad(&s, &close, Value::Null);
    assert_eq!(s.get("/invoices?status=draft"), drafts);
    assert!(rows(&s.get("/invoices")).is_empty());
    ok(&s, &format!("{}/issue", path(source)), Value::Null);
    let summary = ok(&s, &close, Value::Null);
    assert_eq!(summary["status"], "paid");
    assert!(summary.get("line_items").is_none());
    assert_eq!(s.get(&path(source))["amount_due"], "15.00");
    assert_eq!(open_amount(&s), 15.into());
}

#[test]
fn credited_partial_cancellation_restores_cash_once_and_rejects_paid_history() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("cancel.db");
    let s = Server::open(Some(&db));
    let owner = s.customer("a");
    let mut fee = fixed(&s);
    fee["price"]["unit_config"]["unit_amount"] = json!("3.10");
    let mut body = plan(
        &s,
        json!([usage(&s), fee]),
        json!([{"adjustment":{
            "adjustment_type":"maximum","maximum_amount":"15","currency":"USD","applies_to_all":true
        }}]),
    );
    body["invoicing_threshold"] = json!("10");
    let sub = s.post("/subscriptions", body);
    let url = format!("/subscriptions/{}", id(&sub));
    let cancel = format!("{url}/cancel");
    s.cash(&owner, "increment", "7");
    let late = "2026-03-20T00:00:00Z";
    advance(&s, late);
    report(&s, "late", late, 20);
    let partial = s.get("/invoices")["data"][0].clone();
    assert_eq!(partial["amount_due"], "13.00");
    advance(&s, READY);
    let source = path(&partial);
    let credited = s.get(&source);
    assert_eq!(credited["credit_notes"][0]["total"], "5.00");
    assert_eq!(credited["amount_due"], "8.00");
    drop(s);
    let s = Server::open(Some(&db));
    let body = json!({"cancel_option":"requested_date","cancellation_date":"2026-03-15"});
    snapshot(&s, "checkpoint");
    s.runtime()
        .transaction(|state| ledger::pay_invoice(state, id(&partial)))
        .unwrap();
    let paid = s.invoices();
    bad(&s, &cancel, body.clone());
    assert_eq!(s.invoices(), paid);
    assert!(s.get(&url)["end_date"].is_null());
    assert_eq!(s.get(&owner)["balance"], "0.00");
    snapshot(&s, "restore");
    let before = s.invoices();
    let mut guarded = body.clone();
    guarded["allow_invoice_credit_or_void"] = json!(false);
    bad(&s, &cancel, guarded);
    assert_eq!(s.invoices(), before);
    let headers = &[("Idempotency-Key", "cancel")];
    let result = s.call("POST", &cancel, body.clone(), headers, 200).body;
    assert_eq!(s.call("POST", &cancel, body, headers, 200).body, result);
    drop(s);
    let s = Server::open(Some(&db));
    advance(&s, "2026-04-03T00:00:00Z");
    let corrected = s.get(&source);
    assert_eq!(corrected["status"], "void");
    assert_eq!(corrected["credit_notes"], credited["credit_notes"]);
    assert_eq!(open_amount(&s), rust_decimal::Decimal::new(140, 2));
    assert_eq!(s.get(&owner)["balance"], "7.00");
    let cash = s.get(&format!("{owner}/balance_transactions"));
    assert_eq!(rows(&cash).len(), 3);
    assert_eq!(cash["data"][0]["action"], "return_from_voiding");
    assert_eq!(cash["data"][0]["amount"], "7.00");
}

#[test]
fn credited_partial_replacement_preserves_other_interval_and_residual_tax() {
    let s = Server::configured(
        None,
        json!({"providers":{"invoices":{"tax_fraction":"0.10"}}}),
    );
    let owner = s.customer("a");
    let monthly = usage(&s);
    let mut quarterly = monthly.clone();
    quarterly["price"]["name"] = json!("Quarterly");
    quarterly["price"]["cadence"] = json!("quarterly");
    let mut body = plan(
        &s,
        json!([monthly, quarterly]),
        json!([{"adjustment":{
            "adjustment_type":"maximum","maximum_amount":"14.95","currency":"USD","applies_to_all":true
        }}]),
    );
    body["invoicing_threshold"] = json!("10");
    let sub = s.post("/subscriptions", body);
    advance(&s, CUT);
    report(&s, "mar", CUT, 20);
    let partial = s.get("/invoices")["data"][0].clone();
    assert_eq!(partial["total"], "44.00");
    advance(&s, END);
    let draft = s.get("/invoices?status=draft")["data"][0].clone();
    s.post("/invoice_line_items",json!({"invoice_id":id(&draft),"quantity":1,"amount":"1","name":"Extra","start_date":"2026-03-20","end_date":"2026-04-01"}));
    advance(&s, READY);
    let credited = s.get(&path(&partial));
    assert_eq!(credited["amount_due"], "38.44");
    assert_eq!(credited["credit_notes"][0]["total"], "5.56");
    let url = format!("/subscriptions/{}", id(&sub));
    let route = format!("{url}/price_intervals");
    let mut next = monthly["price"].clone();
    next["currency"] = json!("USD");
    next["unit_config"]["unit_amount"] = json!("0.25");
    let edit = json!({"edit":[{"price_interval_id":sub["price_intervals"][0]["id"],"end_date":"2026-03-01"}],
        "add":[{"start_date":"2026-03-01","price":next}]});
    let mut guarded = edit.clone();
    guarded["allow_invoice_credit_or_void"] = json!(false);
    bad(&s, &route, guarded);
    assert_eq!(s.get(&path(&partial)), credited);
    snapshot(&s, "checkpoint");
    for paid in [false, true] {
        snapshot(&s, "restore");
        if paid {
            s.runtime()
                .transaction(|state| ledger::pay_invoice(state, id(&partial)))
                .unwrap();
        }
        let headers = &[("Idempotency-Key", "replace")];
        let result = s.call("POST", &route, edit.clone(), headers, 200).body;
        assert_eq!(
            s.call("POST", &route, edit.clone(), headers, 200).body,
            result
        );
        let after = s.get(&path(&partial));
        assert_eq!(after["line_items"], partial["line_items"]);
        assert_eq!(after["credit_notes"].as_array().unwrap().len(), 2);
        // Tax on 5.05 rounded up to 0.51. Only 1.49 of the 2.00 remains.
        assert_eq!(after["credit_notes"][1]["total"], "16.44");
        assert_eq!(
            after["credit_notes"][1]["type"],
            if paid { "refund" } else { "adjustment" }
        );
        if paid {
            assert_eq!(s.get(&owner)["balance"], "10.94");
        } else {
            assert_eq!(after["amount_due"], "22.00");
            assert_eq!(open_amount(&s), rust_decimal::Decimal::new(2750, 2));
            assert_eq!(s.get(&owner)["balance"], "0.00");
        }
        s.call(
            "PUT",
            &url,
            json!({"metadata":{"refresh":"true"}}),
            &[],
            200,
        );
        assert_eq!(s.get(&path(&partial)), after);
    }
}

#[test]
fn shared_partial_draft_keeps_the_surviving_charge_and_its_offset() {
    let s = Server::open(None);
    s.customer("a");
    let monthly = usage(&s);
    let mut quarterly = monthly.clone();
    quarterly["price"]["name"] = json!("Quarterly");
    quarterly["price"]["cadence"] = json!("quarterly");
    let mut body = plan(&s, json!([monthly, quarterly]), json!([]));
    body["invoicing_threshold"] = json!("10");
    body["auto_issuance"] = json!(false);
    let sub = s.post("/subscriptions", body);
    advance(&s, CUT);
    report(&s, "mar", CUT, 6);
    let draft = s.get("/invoices?status=draft")["data"][0].clone();
    assert_eq!(draft["total"], "12.00");
    ok(
        &s,
        &format!("/subscriptions/{}/price_intervals", id(&sub)),
        json!({"edit":[{"price_interval_id":sub["price_intervals"][0]["id"],"end_date":"2026-03-01"}]}),
    );
    let revised = s.get(&path(&draft));
    assert_eq!(revised["line_items"], json!([draft["line_items"][1]]));
    assert_eq!(revised["total"], "6.00");
    ok(&s, &format!("{}/issue", path(&draft)), Value::Null);
    advance(&s, "2026-06-02T00:00:00Z");
    let close = s.get("/invoices?status=draft")["data"][0].clone();
    assert_eq!(close["line_items"][0]["partially_invoiced_amount"], "6.00");
    assert_eq!(close["total"], "0.00");
}

fn paired_usage(s: &Server, quarterly: bool) -> Value {
    let calls = usage(s);
    let mut bytes = calls.clone();
    let metric = s.post(
        "/metrics",
        json!({
            "name":"Bytes","item_id":bytes["price"]["item_id"],"description":null,
            "sql":"SELECT SUM(units) FROM events WHERE event_name='bytes'"
        }),
    );
    bytes["price"]["name"] = json!("Bytes");
    bytes["price"]["billable_metric_id"] = metric["id"].clone();
    let mut prices = [calls, bytes];
    if quarterly {
        for p in &mut prices {
            p["price"]["cadence"] = json!("quarterly");
            p["price"]["invoicing_cycle_configuration"] =
                json!({"duration_unit":"month","duration":1});
        }
    }
    let mut body = plan(s, json!(prices), json!([]));
    if !quarterly {
        body["invoicing_threshold"] = json!("10");
    }
    s.post("/subscriptions", body)
}

fn report_bytes(s: &Server, at: &str, units: u64) {
    advance(s, at);
    let result = ok(
        s,
        "/ingest",
        json!({"events":[{
            "event_name":"bytes","timestamp":at,"external_customer_id":"a",
            "idempotency_key":"bytes","properties":{"units":units}
        }]}),
    );
    assert_eq!(result["validation_failed"], json!([]));
}

fn reversed_partial(s: &Server) -> Value {
    let sub = paired_usage(s, false);
    report(s, "obsolete", START, 20);
    let first = s.get("/invoices");
    assert_eq!(first["data"][0]["total"], "20.00");
    s.call("PUT", "/events/obsolete/deprecate", Value::Null, &[], 200);
    assert_eq!(s.get("/invoices"), first);
    report_bytes(s, CUT, 30);
    let bills = s.get("/invoices");
    assert_eq!(rows(&bills).len(), 2);
    let second = &bills["data"][0];
    assert_eq!(second["line_items"][0]["amount"], "0.00");
    assert_eq!(bills["data"][1]["credit_notes"][0]["total"], "20.00");
    assert_eq!(second["line_items"][1]["amount"], "30.00");
    assert_eq!(second["total"], "30.00");
    assert_eq!(open_amount(s), 30.into());
    sub
}

#[test]
fn signed_partial_survives_restart_preview_and_another_threshold() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("signed.db");
    let s = Server::open(Some(&db));
    let owner = s.customer("a");
    let sub = reversed_partial(&s);
    drop(s);
    let s = Server::open(Some(&db));
    let at = "2026-03-15T00:00:00Z";
    advance(&s, at);
    report(&s, "new", at, 9);
    let before = s.get("/invoices");
    assert_eq!(rows(&before).len(), 2);
    let upcoming = format!("/invoices/upcoming?subscription_id={}", id(&sub));
    assert_eq!(s.get(&upcoming)["total"], "9.00");
    let dry = s.call(
        "PUT",
        &format!("/subscriptions/{}", id(&sub)),
        json!({"invoicing_threshold":"9"}),
        &[ALL[0], ("Dry-Run", "true")],
        200,
    );
    let projected = &dry.body["changed_resources"]["created_invoices"][0];
    assert_eq!(projected["invoice_source"], "partial");
    assert_eq!(projected["total"], "9.00");
    assert_eq!(s.get("/invoices"), before);
    report(&s, "exact", at, 1);
    let bills = s.get("/invoices");
    assert_eq!(rows(&bills).len(), 3);
    let third = &bills["data"][0];
    assert_eq!(third["total"], "10.00");
    assert_eq!(third["line_items"][0]["partially_invoiced_amount"], "0.00");
    assert_eq!(third["line_items"][1]["partially_invoiced_amount"], "30.00");
    advance(&s, END);
    let draft = s.get("/invoices?status=draft")["data"][0].clone();
    assert_eq!(draft["total"], "0.00");
    report(&s, "late", "2026-03-31T23:59:59Z", 4);
    assert_eq!(s.get(&path(&draft))["total"], "4.00");
    advance(&s, READY);
    assert_eq!(open_amount(&s), 44.into());
    assert_eq!(s.get(&owner)["balance"], "0.00");
    for bill in rows(&bills) {
        assert_eq!(s.get(&path(bill)), *bill);
    }
}

#[test]
fn signed_regular_cut_recomputes_during_grace_without_a_second_credit() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("discount.db");
    let s = Server::open(Some(&db));
    let owner = s.customer("a");
    let sub = paired_usage(&s, true);
    report(&s, "calls", START, 20);
    advance(&s, "2026-04-02T00:00:00Z");
    let first = s.get("/invoices")["data"][0].clone();
    assert_eq!(first["total"], "20.00");
    ok(
        &s,
        &format!("/subscriptions/{}/price_intervals", id(&sub)),
        json!({"add_adjustments":[{
            "start_date":"2026-04-02",
            "adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.5,"applies_to_all":true}
        }]}),
    );
    report_bytes(&s, "2026-04-05T00:00:00Z", 60);
    advance(&s, "2026-05-01T01:00:00Z");
    let draft = s.get("/invoices?status=draft")["data"][0].clone();
    assert_eq!(draft["line_items"][0]["amount"], "0.00");
    assert_eq!(s.get(&path(&first)), first);
    assert_eq!(draft["total"], "30.00");
    snapshot(&s, "checkpoint");
    for extra in [0, 6] {
        snapshot(&s, "restore");
        if extra != 0 {
            report(&s, "late", "2026-04-30T23:59:59Z", extra);
        }
        let next = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
        assert_eq!(next["total"], "0.00");
        assert_eq!(
            next["line_items"][0]["partially_invoiced_amount"],
            format!("{}.00", 10 + extra / 2)
        );
        advance(&s, "2026-05-02T00:00:00Z");
        let cut = s.get(&path(&draft));
        assert_eq!(cut["total"], "30.00");
        let credited = s.get(&path(&first));
        assert_eq!(
            credited["credit_notes"][0]["total"],
            format!("{}.00", 10 - extra / 2)
        );
        advance(&s, "2026-06-02T00:00:00Z");
        assert_eq!(open_amount(&s), (40 + extra / 2).into());
        assert_eq!(s.get(&owner)["balance"], "0.00");
        assert_eq!(s.get(&path(&first)), credited);
        assert_eq!(s.get(&path(&draft)), cut);
        assert!(rows(&s.get("/invoices?status=draft")).is_empty());
    }
}

#[test]
fn second_reversal_returns_only_the_net_charges() {
    let s = Server::open(None);
    let owner = s.customer("a");
    reversed_partial(&s);
    s.call("PUT", "/events/bytes/deprecate", Value::Null, &[], 200);
    advance(&s, READY);
    assert!(rows(&s.get("/invoices?status=draft")).is_empty());
    assert_eq!(open_amount(&s), 0.into());
    assert_eq!(s.get(&owner)["balance"], "0.00");
}

#[test]
fn signed_partial_reserves_refund_until_manual_issue_and_replays_once() {
    let s = Server::configured(
        None,
        json!({"providers":{"invoices":{"tax_fraction":"0.10"}}}),
    );
    let owner = s.customer("a");
    let sub = paired_usage(&s, false);
    report(&s, "obsolete", START, 20);
    let first = &s.get("/invoices")["data"][0];
    assert_eq!(first["total"], "22.00");
    s.runtime()
        .transaction(|state| ledger::pay_invoice(state, id(first)))
        .unwrap();
    s.call(
        "PUT",
        &format!("/subscriptions/{}", id(&sub)),
        json!({"auto_issuance":false}),
        &[],
        200,
    );
    s.call("PUT", "/events/obsolete/deprecate", Value::Null, &[], 200);
    report_bytes(&s, CUT, 30);
    let draft = &s.get("/invoices?status=draft")["data"][0];
    assert_eq!(draft["total"], "30.00");
    let at = "2026-03-20T00:00:00Z";
    advance(&s, at);
    report(&s, "later", at, 4);
    let next = format!("/invoices/upcoming?subscription_id={}", id(&sub));
    assert_eq!(s.get(&next)["total"], "4.00");
    assert_eq!(s.get(&owner)["balance"], "0.00");
    assert_eq!(s.get(&path(first))["credit_notes"], json!([]));
    let route = format!("{}/issue", path(draft));
    let headers = &[("Idempotency-Key", "return-once")];
    let issued = s.call("POST", &route, json!({}), headers, 200).body;
    assert_eq!(issued["total"], "33.00");
    assert_eq!(issued["amount_due"], "11.00");
    assert_eq!(s.call("POST", &route, json!({}), headers, 200).body, issued);
    let paid = s.get(&path(first));
    assert_eq!(paid["credit_notes"][0]["total"], "22.00");
    assert_eq!(paid["credit_notes"][0]["type"], "refund");
    assert_eq!(paid["credit_notes"].as_array().unwrap().len(), 1);
    assert_eq!(s.get(&owner)["balance"], "0.00");
    assert_eq!(s.get(&next)["total"], "4.00");
    advance(&s, READY);
    let final_bill = &s.get("/invoices?status=draft")["data"][0];
    let closed = ok(&s, &format!("{}/issue", path(final_bill)), Value::Null);
    assert_eq!(closed["amount_due"], "4.40");
    assert_eq!(s.get(&path(first)), paid);
}

fn crossing_in_grace(s: &Server, at: &str, auto: bool) -> (Value, Value, Value) {
    let sub = paired_usage(s, true);
    let route = format!("/subscriptions/{}", id(&sub));
    s.call(
        "PUT",
        &route,
        json!({"auto_issuance":auto,"invoicing_threshold":"10"}),
        &[],
        200,
    );
    report(s, "calls", START, 8);
    ok(
        s,
        &format!("{route}/price_intervals"),
        json!({"add_adjustments":[{
            "start_date":"2026-04-01",
            "adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.5,"applies_to_all":true}
        }]}),
    );
    // March closes at full price. The next prefix reverses four dollars
    // of calls and adds fourteen of bytes, crossing exactly.
    report_bytes(s, at, 28);
    let drafts = s.get("/invoices?status=draft");
    assert_eq!(rows(&drafts).len(), 2);
    let get = |kind: &str| {
        rows(&drafts)
            .iter()
            .find(|d| d["invoice_source"] == kind)
            .unwrap()
            .clone()
    };
    let regular = get("subscription");
    let partial = get("partial");
    assert_eq!(regular["total"], "8.00");
    assert_eq!(partial["total"], "14.00");
    assert!(partial["issue_failed_at"].is_null());
    (sub, regular, partial)
}

#[test]
fn pending_partial_tracks_revised_sources_through_grace_and_restart() {
    for (at, calls) in [
        (END, 8),
        ("2026-04-01T00:00:01Z", 2),
        ("2026-04-01T00:00:01Z", 0),
        (END, 12),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("crossing.db");
        let s = Server::open(Some(&db));
        let owner = s.customer("a");
        let (sub, regular, partial) = crossing_in_grace(&s, at, true);
        if calls == 0 {
            s.call("PUT", "/events/calls/deprecate", Value::Null, &[], 200);
        } else if calls != 8 {
            s.call(
                "PUT",
                "/events/calls",
                json!({
                    "event_name":"calls", "timestamp":START, "external_customer_id":"a",
                    "properties":{"units":calls}
                }),
                &[],
                200,
            );
        }
        let offset = format!("{}.00", calls / 2);
        let upcoming = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
        assert_eq!(upcoming["total"], "0.00");
        assert_eq!(
            upcoming["line_items"][0]["partially_invoiced_amount"],
            offset
        );
        drop(s);
        let s = Server::open(Some(&db));
        advance(&s, READY);
        assert!(rows(&s.get("/invoices?status=draft")).is_empty());
        let source = s.get(&path(&regular));
        let issued = s.get(&path(&partial));
        assert_eq!(issued["status"], "issued");
        assert!(issued["issue_failed_at"].is_null());
        assert_eq!(issued["line_items"][0]["partially_invoiced_amount"], offset);
        assert_eq!(issued["amount_due"], "14.00");
        assert_eq!(source["amount_due"], offset);
        let notes = source["credit_notes"].as_array().unwrap();
        assert_eq!(notes.len(), usize::from(calls != 0));
        if calls != 0 {
            assert_eq!(notes[0]["total"], offset);
        }
        s.call("PUT", &owner, json!({"metadata":{"retry":"1"}}), &[], 200);
        advance(&s, "2026-06-02T00:00:00Z");
        assert_eq!(open_amount(&s), (14 + calls / 2).into());
        assert_eq!(s.get(&owner)["balance"], "0.00");
        assert_eq!(s.get(&path(&regular)), source);
        assert_eq!(s.get(&path(&partial)), issued);
        assert!(rows(&s.get("/invoices?status=draft")).is_empty());
        assert_eq!(rows(&s.get("/invoices")).len(), 4);
    }
}

#[test]
fn tied_manual_partial_waits_for_regular_issue_and_credits_once() {
    let s = Server::open(None);
    s.customer("a");
    let (_, regular, partial) = crossing_in_grace(&s, END, false);
    let route = format!("{}/issue", path(&partial));
    bad(&s, &route, Value::Null);
    assert_eq!(s.get(&path(&partial)), partial);
    assert_eq!(s.get(&path(&regular)), regular);
    advance(&s, READY);
    ok(&s, &format!("{}/issue", path(&regular)), Value::Null);
    let headers = &[("Idempotency-Key", "tied-crossing")];
    let issued = s.call("POST", &route, json!({}), headers, 200).body;
    assert_eq!(issued["amount_due"], "14.00");
    assert_eq!(s.call("POST", &route, json!({}), headers, 200).body, issued);
    let source = s.get(&path(&regular));
    assert_eq!(source["credit_notes"].as_array().unwrap().len(), 1);
    assert_eq!(source["credit_notes"][0]["total"], "4.00");
    assert_eq!(open_amount(&s), 18.into());
}

#[test]
fn same_instant_crossings_keep_separate_usage_when_regular_draft_changes() {
    for late in [false, true] {
        let s = Server::open(None);
        s.customer("a");
        let (_, regular, partial) = crossing_in_grace(&s, END, true);
        report(&s, "again", END, 20);
        let second = s.get("/invoices")["data"][0].clone();
        assert_eq!(second["amount_due"], "10.00");
        // Both reports below affect March. Only the second crossing
        // should contain the extra twenty calls reported at midnight.
        if late {
            report(&s, "late", "2026-03-31T23:59:59Z", 4);
        } else {
            s.call(
                "PUT",
                "/events/calls",
                json!({
                    "event_name":"calls", "timestamp":START, "external_customer_id":"a",
                    "properties":{"units":2}
                }),
                &[],
                200,
            );
        }
        advance(&s, READY);
        assert!(rows(&s.get("/invoices?status=draft")).is_empty());
        assert_eq!(s.get(&path(&partial))["amount_due"], "14.00");
        assert_eq!(s.get(&path(&second)), second);
        let source = s.get(&path(&regular));
        assert_eq!(
            source["credit_notes"][0]["total"],
            if late { "6.00" } else { "1.00" }
        );
        let total = if late { 30 } else { 25 };
        assert_eq!(open_amount(&s), total.into());
        advance(&s, "2026-06-02T00:00:00Z");
        assert_eq!(open_amount(&s), total.into());
        assert_eq!(s.get(&path(&regular)), source);
        assert_eq!(s.get(&path(&second)), second);
    }
}

// INVOICES-03/05. Same two metered charges, first with no reports and then
// with 30 units each. A line minimum keeps its zero-quantity line visible.
// An invoice minimum contributes to the total even if both lines are hidden.
#[test]
fn upcoming_minimum_visibility_and_equal_shortfall() {
    for invoice_level in [false, true] {
        let s = Server::open(None);
        s.customer("a");
        let mut compute = usage(&s);
        compute["price"]["reference_id"] = json!("compute");
        let mut storage = compute.clone();
        storage["price"]["name"] = json!("Storage");
        storage["price"]["reference_id"] = json!("storage");
        let mut minimum = json!({"adjustment_type":"minimum","minimum_amount":"100",
            "currency":"USD","item_id":compute["price"]["item_id"],"is_invoice_level":invoice_level});
        if invoice_level {
            minimum["applies_to_all"] = json!(true);
        } else {
            minimum["applies_to_price_ids"] = json!(["compute"]);
        }
        let body = plan(
            &s,
            json!([compute, storage]),
            json!([{"adjustment":minimum}]),
        );
        let sub = s.post("/subscriptions", body);
        let url = format!("/invoices/upcoming?subscription_id={}", id(&sub));
        let full = s.get(&url);
        assert!(full.get("invoice_date").is_none());
        assert_eq!(full["target_date"], END);
        assert_eq!(full["service_period_start"], START);
        assert_eq!(full["service_period_end"], END);
        assert_eq!(full["subtotal"], "0.00");
        assert_eq!(full["total"], "100.00");
        assert_eq!(full["hidden_line_item_count"], 0);
        let lines = full["line_items"].as_array().unwrap();
        assert_eq!(lines.len(), 2);
        assert!(lines.iter().all(|l| l["quantity"] == 0));
        let mut visible = full.clone();
        visible["hidden_line_item_count"] = json!(if invoice_level { 2 } else { 1 });
        visible["line_items"] = if invoice_level {
            json!([])
        } else {
            let protected = lines.iter().find(|l| l["name"] == "Calls").unwrap();
            assert_eq!(protected["amount"], "100.00");
            json!([protected])
        };
        assert_eq!(
            s.get(&format!("{url}&include_zero_quantity_line_items=false")),
            visible
        );
        assert_eq!(s.get(&url), full);
        if invoice_level {
            report(&s, "two-prices", START, 30);
            let projected = s.get(&url);
            advance(&s, READY);
            let issued = &s.get("/invoices")["data"][0];
            assert_eq!(s.get(&path(issued)), *issued);
            for doc in [&projected, issued] {
                assert_eq!(doc["subtotal"], "60.00");
                assert_eq!(doc["total"], "100.00");
                let lines = doc["line_items"].as_array().unwrap();
                assert_eq!(lines.len(), 2);
                for line in lines {
                    assert_eq!(line["subtotal"], "30.00");
                    assert_eq!(line["adjustments"][0]["adjustment_type"], "minimum");
                    assert_eq!(line["adjustments"][0]["amount"], "20.00");
                    assert_eq!(line["amount"], "50.00");
                }
            }
        }
    }
}

// INVOICES-05. sources/llms-full.txt 17291–17321, plus $30 customer cash.
#[test]
fn virtual_prepaid_then_conversion_tax_and_cash() {
    let s = Server::configured(
        None,
        json!({"providers":{"invoices":{"tax_fraction":"0.10"}}}),
    );
    let c = s.customer("a");
    s.entry(
        &c,
        json!({"entry_type":"increment","currency":"tokens","amount":1000}),
    );
    s.cash(&c, "increment", "30");
    let mut calls = usage(&s);
    calls["price"]["currency"] = json!("tokens");
    calls["price"]["conversion_rate"] = json!(0.5);
    let sub = sub(&s, json!([calls]));
    report(&s, "units", START, 1500);
    let projected = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
    assert_eq!(projected["total"], "250.00");
    assert_eq!(s.get(&c)["balance"], "30.00");
    advance(&s, READY);
    let issued = &s.get("/invoices")["data"][0];
    assert_eq!(s.get(&path(issued)), *issued);
    assert_eq!(issued["currency"], "USD");
    let line = &issued["line_items"][0];
    assert_eq!(line["adjusted_subtotal"], "1500.00");
    assert_eq!(line["credits_applied"], "1000.00");
    assert_eq!(line["amount"], "250.00");
    assert_eq!(line["tax_amounts"][0]["amount"], "25.00");
    assert_eq!(issued["total"], "275.00");
    assert_eq!(issued["amount_due"], "245.00");
    assert_eq!(s.get(&c)["balance"], "0.00");
    assert_eq!(
        s.get(&format!("{c}/credits/balance?currency=tokens"))["balance"],
        0
    );
    assert_eq!(rows(&s.get(&format!("{c}/balance_transactions"))).len(), 2);
}
