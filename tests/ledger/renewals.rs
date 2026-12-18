use super::*;

const APRIL: &str = "2026-04-01T00:00:00Z";
const MAY: &str = "2026-05-01T00:00:00Z";

fn contract(s: &Server, cost: &str) -> Value {
    s.customer("a");
    subscribe(
        s,
        json!([{"allocation_price":{"amount":"10","currency":"USD",
        "cadence":"monthly","expires_at_end_of_cadence":true,"per_unit_cost_basis":cost}},
        {"price":price(s)}]),
    )
}

fn allocation(sub: &Value) -> &Value {
    sub["price_intervals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| !p["price"]["credit_allocation"].is_null())
        .unwrap()
}

fn expires(s: &Server, date: &str) -> Value {
    s.get(&format!("{C}/credits?currency=USD"))["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["expiry_date"] == date)
        .unwrap()
        .clone()
}

fn fee(s: &Server, date: &str) -> Value {
    let mut fees = s
        .invoices()
        .into_iter()
        .filter(|v| v["invoice_date"] == date && v["invoice_source"] == "subscription");
    let result = fees.next().unwrap();
    assert!(fees.next().is_none());
    result
}

fn upcoming(s: &Server, sub: &Value, n: i32) {
    ok(
        s,
        &format!("/subscriptions/{}/update_fixed_fee_quantity", id(sub)),
        json!({"price_id":allocation(sub)["price"]["id"],"quantity":n,"change_option":"upcoming_invoice"}),
    );
}

#[test]
fn renewal_revises_one_draft_and_grant_before_issue_and_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("renewal.sqlite");
    let s = Server::open(Some(&db));
    let sub = contract(&s, "0.25");
    let march = fee(&s, "2026-03-01T00:00:00Z");
    let april = expires(&s, MAY);
    let initial = fee(&s, APRIL);
    for (n, total) in [(6, "1.50"), (20, "5.00")] {
        upcoming(&s, &sub, n);
        assert_eq!(s.get(SUMMARY)["balance"], 10);
        let b = expires(&s, MAY);
        assert_eq!(id(&b), id(&april));
        assert_eq!(b["balance"], n);
        assert_eq!(b["maximum_initial_balance"], n);
        let draft = fee(&s, APRIL);
        assert_eq!(id(&draft), id(&initial));
        assert_eq!(draft["status"], "draft");
        assert_eq!(draft["amount_due"], total);
        assert_eq!(draft["subtotal"], total);
        let line = &draft["line_items"][0];
        assert_eq!(line["id"], initial["line_items"][0]["id"]);
        assert_eq!(line["quantity"], n);
        assert_eq!(line["amount"], total);
        assert_eq!(line["adjusted_subtotal"], total);
        let grants = rows(&s, "increment");
        assert_eq!(grants.len(), 2);
        assert_eq!(grants[1]["amount"], n);
        assert_eq!(grants[1]["created_invoices"][0], draft);
    }
    drop(s);
    let s = Server::open(Some(&db));
    for date in [APRIL, MAY] {
        advance(&s, date);
        let invoice = fee(&s, date);
        assert_eq!(invoice["status"], "issued");
        assert_eq!(invoice["total"], "5.00");
        assert_eq!(invoice["line_items"][0]["quantity"], 20);
        assert_eq!(s.get(SUMMARY)["balance"], 20);
        frozen(&s, &march);
    }
    assert_eq!(id(&fee(&s, APRIL)), id(&initial));
}

#[test]
fn unscheduling_restores_future_fee_and_zero_skips_only_its_period() {
    let s = Server::open(None);
    let sub = contract(&s, "0.25");
    let draft = fee(&s, APRIL);
    upcoming(&s, &sub, 20);
    ok(
        &s,
        &format!(
            "/subscriptions/{}/unschedule_fixed_fee_quantity_updates",
            id(&sub)
        ),
        json!({"price_id":allocation(&sub)["price"]["id"]}),
    );
    assert_eq!(draft, fee(&s, APRIL));
    assert_eq!(expires(&s, MAY)["balance"], 10);
    upcoming(&s, &sub, 0);
    ok(
        &s,
        &format!("/subscriptions/{}/update_fixed_fee_quantity", id(&sub)),
        json!({"price_id":allocation(&sub)["price"]["id"],"quantity":8,"effective_date":"2026-05-01"}),
    );
    advance(&s, APRIL);
    assert_eq!(s.get(SUMMARY)["balance"], 0);
    assert!(s.invoices().iter().all(|v| v["invoice_date"] != APRIL));
    assert_eq!(fee(&s, MAY)["status"], "draft");
    advance(&s, MAY);
    assert_eq!(s.get(SUMMARY)["balance"], 8);
    assert_eq!(fee(&s, MAY)["total"], "2.00");
}

fn split(s: &Server, source: &Value, n: i32, target: &str) {
    s.entry(
        C,
        json!({"entry_type":"expiration_change","currency":"USD","amount":n,
        "block_id":id(source),"expiry_date":&source["expiry_date"].as_str().unwrap()[..10],
        "target_expiry_date":target}),
    );
}

#[test]
fn scheduled_reduction_keeps_only_transfers_the_new_grant_can_cover() {
    let s = Server::open(None);
    let sub = contract(&s, "0.25");
    let initial = fee(&s, APRIL);
    split(&s, &expires(&s, MAY), 4, "2026-05-15");
    upcoming(&s, &sub, 6);
    assert_eq!(id(&fee(&s, APRIL)), id(&initial));
    assert_eq!(expires(&s, MAY)["balance"], 2);
    assert_eq!(expires(&s, "2026-05-15T00:00:00Z")["balance"], 4);
    upcoming(&s, &sub, 3);
    let replacement = fee(&s, APRIL);
    assert_ne!(id(&replacement), id(&initial));
    assert_eq!(replacement["total"], "0.75");
    advance(&s, APRIL);
    assert_eq!(s.get(SUMMARY)["balance"], 3);
    assert_eq!(fee(&s, APRIL)["status"], "issued");
    advance(&s, MAY);
    assert_eq!(s.get(SUMMARY)["balance"], 3);
}

#[test]
fn backdated_cancellation_removes_free_split_grant_and_undoes_usage() {
    let s = Server::open(None);
    let sub = contract(&s, "0");
    let bought = grant(&s, 7, json!({}));
    advance(&s, "2026-04-02T00:00:00Z");
    split(&s, &expires(&s, MAY), 4, "2026-05-15");
    let mut report = event("removed", 8);
    report["timestamp"] = json!("2026-04-01T23:00:00Z");
    ingest(&s, json!([report]));
    assert_eq!(rows(&s, "decrement").len(), 2);
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-31T00:00:00Z"}),
    );
    assert!(rows(&s, "decrement").is_empty());
    assert!(rows(&s, "expiration_change").is_empty());
    assert_eq!(s.get(SUMMARY)["balance"], 7);
    advance(&s, "2026-05-16T00:00:00Z");
    assert_eq!(s.get(&block(&bought))["balance"], 7);
    assert_eq!(s.get(SUMMARY)["balance"], 7);
}

#[test]
fn removing_split_line_replays_usage_and_reverses_one_shared_fee() {
    for paid in [false, true] {
        let s = Server::open(None);
        let sub = contract(&s, "0.25");
        let bought = grant(&s, 7, json!({}));
        advance(&s, "2026-04-02T00:00:00Z");
        let april = fee(&s, APRIL);
        if paid {
            s.runtime()
                .transaction(|state| ledger::pay_invoice(state, id(&april)))
                .unwrap();
        }
        let root = expires(&s, MAY);
        split(&s, &root, 4, "2026-05-15");
        let child = expires(&s, "2026-05-15T00:00:00Z");
        split(&s, &child, 2, "2026-05-20");
        let leaf = expires(&s, "2026-05-20T00:00:00Z");
        s.call(
            "DELETE",
            &format!("/credit_blocks/{}", id(&child)),
            Value::Null,
            &[],
            400,
        );
        let mut report = event("moved", 9);
        report["timestamp"] = json!("2026-04-01T23:00:00Z");
        ingest(&s, json!([report]));
        let draws = rows(&s, "decrement");
        assert_eq!(draws.len(), 3);
        let issued = issue(&s, &draws[0]);
        ok(
            &s,
            &format!("/subscriptions/{}/price_intervals", id(&sub)),
            json!({"edit":[{"price_interval_id":id(allocation(&sub)),"end_date":"2026-04-01"}]}),
        );
        for b in [&root, &child, &leaf] {
            assert_eq!(
                s.get(&format!("/credit_blocks/{}", id(b)))["status"],
                "deleted"
            );
            assert!(
                s.get(HISTORY)["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|r| r["credit_block"]["id"] != b["id"])
            );
        }
        let remaining = rows(&s, "decrement");
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0]["credit_block"], bought["credit_block"]);
        assert_eq!(remaining[0]["amount"], 7);
        let reversed = fee(&s, APRIL);
        if paid {
            assert_eq!(reversed["credit_notes"].as_array().unwrap().len(), 1);
            assert_eq!(s.get(C)["balance"], "2.50");
        } else {
            assert_eq!(reversed["status"], "void");
            assert_eq!(s.get(C)["balance"], "0.00");
        }
        assert_eq!(s.get(SUMMARY)["balance"], 0);
        advance(&s, "2026-05-21T00:00:00Z");
        frozen(&s, &issued);
        frozen(&s, &reversed);
        assert_eq!(s.get(SUMMARY)["balance"], 0);
    }
}

fn allocation_plan(s: &Server, amount: &str) -> Value {
    s.post(
        "/plans",
        json!({"name":"Allowance","currency":"USD","prices":[{"allocation_price":{
            "amount":amount,"currency":"USD","cadence":"monthly",
            "expires_at_end_of_cadence":true,"per_unit_cost_basis":"0.25"}}]}),
    )
}

fn override_terms(plan: &Value, units: i32) -> Value {
    json!({"plan_id":id(plan),"replace_prices":[{"replaces_price_id":plan["prices"][0]["id"],
        "fixed_price_quantity":units}]})
}

#[test]
fn opening_override_funds_the_current_and_next_period_until_a_transition() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("opening.sqlite");
    let s = Server::open(Some(&db));
    s.customer("a");
    let plan = allocation_plan(&s, "10");
    let mut body = override_terms(&plan, 20);
    body["external_customer_id"] = json!("a");
    let sub = s.post("/subscriptions", body);
    assert_eq!(sub["fixed_fee_quantity_schedule"][0]["quantity"], 20);
    assert_eq!(s.get(SUMMARY)["balance"], 20);
    let march = fee(&s, "2026-03-01T00:00:00Z");
    let april = fee(&s, APRIL);
    assert_eq!(march["status"], "issued");
    assert_eq!(april["status"], "draft");
    assert_eq!(expires(&s, MAY)["balance"], 20);
    for invoice in [&march, &april] {
        assert_eq!(invoice["line_items"][0]["quantity"], 20);
        assert_eq!(invoice["total"], "5.00");
    }
    drop(s);
    let s = Server::open(Some(&db));
    advance(&s, APRIL);
    assert_eq!(s.get(SUMMARY)["balance"], 20);
    assert_eq!(id(&fee(&s, APRIL)), id(&april));
    assert_eq!(fee(&s, APRIL)["status"], "issued");
    upcoming(&s, &sub, 6);
    advance(&s, MAY);
    frozen(&s, &march);
    assert_eq!(s.get(SUMMARY)["balance"], 6);
    assert_eq!(fee(&s, MAY)["total"], "1.50");
}

#[test]
fn zero_override_skips_grants_and_fees_until_a_later_transition() {
    let s = Server::open(None);
    s.customer("a");
    let mut body = override_terms(&allocation_plan(&s, "10"), 0);
    body["external_customer_id"] = json!("a");
    let sub = s.post("/subscriptions", body);
    ok(
        &s,
        &format!("/subscriptions/{}/update_fixed_fee_quantity", id(&sub)),
        json!({"price_id":allocation(&sub)["price"]["id"],"quantity":8,"effective_date":"2026-05-01"}),
    );
    assert!(s.invoices().is_empty());
    assert!(rows(&s, "increment").is_empty());
    advance(&s, APRIL);
    assert_eq!(s.get(SUMMARY)["balance"], 0);
    assert_eq!(s.invoices().len(), 1);
    assert_eq!(fee(&s, MAY)["status"], "draft");
    advance(&s, MAY);
    assert_eq!(s.get(SUMMARY)["balance"], 8);
    assert_eq!(fee(&s, MAY)["total"], "2.00");
}

#[test]
fn plan_change_honors_override_without_rounding_the_prior_grant() {
    let s = Server::open(None);
    s.customer("a");
    let initial = allocation_plan(&s, "123456789.1234567891");
    let sub = s.post(
        "/subscriptions",
        json!({"plan_id":id(&initial),"external_customer_id":"a"}),
    );
    let mut change = override_terms(&allocation_plan(&s, "10"), 20);
    change["change_option"] = json!("requested_date");
    change["change_date"] = json!(APRIL);
    ok(
        &s,
        &format!("/subscriptions/{}/schedule_plan_change", id(&sub)),
        change,
    );
    assert_eq!(
        s.get(SUMMARY)["balance"].to_string(),
        "123456789.1234567891"
    );
    assert_eq!(fee(&s, APRIL)["status"], "draft");
    assert_eq!(fee(&s, APRIL)["total"], "5.00");
    advance(&s, APRIL);
    assert_eq!(s.get(SUMMARY)["balance"], 20);
    assert_eq!(fee(&s, APRIL)["status"], "issued");
    assert_eq!(fee(&s, MAY)["line_items"][0]["quantity"], 20);
}

fn end_allocation(sub: &Value) -> Value {
    json!({"allow_invoice_credit_or_void":false,
        "edit":[{"price_interval_id":id(allocation(sub)),"end_date":"2026-04-01"}]})
}

#[test]
fn guard_rejects_reversals_without_changing_terms_or_financial_state() {
    for paid in [false, true] {
        let s = Server::open(None);
        let sub = contract(&s, "0.25");
        advance(&s, "2026-04-02T00:00:00Z");
        let invoice = fee(&s, APRIL);
        if paid {
            s.runtime()
                .transaction(|state| ledger::pay_invoice(state, id(&invoice)))
                .unwrap();
        }
        split(&s, &expires(&s, MAY), 4, "2026-05-15");
        let path = format!("/subscriptions/{}", id(&sub));
        let snapshot = || s.runtime().read(|state| Ok(json!(state))).unwrap();
        let before = snapshot();
        for (action, body) in [
            ("price_intervals", end_allocation(&sub)),
            (
                "cancel",
                json!({"cancel_option":"requested_date","cancellation_date":"2026-03-31T00:00:00Z","allow_invoice_credit_or_void":false}),
            ),
            (
                "update_fixed_fee_quantity",
                json!({"price_id":allocation(&sub)["price"]["id"],"quantity":5,"effective_date":"2026-04-01","allow_invoice_credit_or_void":false}),
            ),
        ] {
            s.call("POST", &format!("{path}/{action}"), body, &[], 400);
            assert_eq!(before, snapshot());
        }
        assert_eq!(s.get(SUMMARY)["balance"], 10);
        assert_eq!(s.get(C)["balance"], "0.00");
        let mut allowed = end_allocation(&sub);
        allowed["allow_invoice_credit_or_void"] = json!(true);
        ok(&s, &format!("{path}/price_intervals"), allowed);
        assert_eq!(s.get(SUMMARY)["balance"], 0);
        if paid {
            assert_eq!(s.get(C)["balance"], "2.50");
            assert_eq!(fee(&s, APRIL)["credit_notes"].as_array().unwrap().len(), 1);
        } else {
            assert_eq!(fee(&s, APRIL)["status"], "void");
        }
    }
}

#[test]
fn guard_allows_draft_removal_and_free_historical_grants() {
    for cost in ["0.25", "0"] {
        let s = Server::open(None);
        let sub = contract(&s, cost);
        if cost == "0" {
            advance(&s, "2026-04-02T00:00:00Z");
        } else {
            assert_eq!(fee(&s, APRIL)["status"], "draft");
        }
        ok(
            &s,
            &format!("/subscriptions/{}/price_intervals", id(&sub)),
            end_allocation(&sub),
        );
        if cost != "0" {
            assert_eq!(s.get(SUMMARY)["balance"], 10);
            assert_eq!(s.invoices().len(), 1);
            advance(&s, APRIL);
        }
        assert_eq!(s.get(SUMMARY)["balance"], 0);
        assert!(s.invoices().iter().all(|v| v["invoice_date"] != APRIL));
    }
}

#[test]
fn pending_edit_rechecks_guard_if_draft_issues_before_apply() {
    let s = Server::open(None);
    let sub = contract(&s, "0.25");
    advance(&s, "2026-03-31T18:00:00Z");
    let staged = s
        .call(
            "POST",
            &format!("/subscriptions/{}/price_intervals", id(&sub)),
            end_allocation(&sub),
            &[("Create-Pending-Subscription-Change", "true")],
            200,
        )
        .body;
    let path = format!(
        "/subscription_changes/{}",
        id(&staged["pending_subscription_change"])
    );
    advance(&s, APRIL);
    let issued = fee(&s, APRIL);
    assert_eq!(issued["status"], "issued");
    s.call("POST", &format!("{path}/apply"), json!({}), &[], 400);
    assert_eq!(s.get(&path)["status"], "pending");
    frozen(&s, &issued);
    assert_eq!(s.get(SUMMARY)["balance"], 10);
}

#[test]
fn override_can_differ_from_catalog_by_less_than_float_precision() {
    let s = Server::open(None);
    s.customer("a");
    let plan = allocation_plan(&s, "123456789.1234567891");
    let override_amount = "123456789.12345679";
    let mut body = override_terms(&plan, 0);
    body["external_customer_id"] = json!("a");
    body["replace_prices"][0]["fixed_price_quantity"] =
        serde_json::from_str(override_amount).unwrap();
    s.post("/subscriptions", body);
    assert_eq!(s.get(SUMMARY)["balance"].to_string(), override_amount);
    assert_eq!(
        fee(&s, APRIL)["line_items"][0]["quantity"].to_string(),
        override_amount
    );
}

// LEDGER-05. Compare the same paid-rate period at the two interval boundaries.
#[test]
fn mid_march_allocation_fee_survives_only_while_the_line_exists() {
    let s = Server::open(None);
    s.customer("a");
    advance(&s, "2026-03-15T00:00:00Z");
    let sub = subscribe(
        &s,
        json!([{"allocation_price":{"amount":"20","currency":"USD",
        "cadence":"monthly","expires_at_end_of_cadence":true,"per_unit_cost_basis":"0.25"}}]),
    );
    let line = allocation(&sub);
    let active = expires(&s, APRIL);
    let future = expires(&s, MAY);
    assert_eq!(active["balance"], 20);
    assert_eq!(active["effective_date"], "2026-03-15T00:00:00Z");
    assert_eq!(future["effective_date"], APRIL);
    let funding = |b: &Value| s.get(&format!("/credit_blocks/{}/invoices", id(b)));
    let invoice = format!("/invoices/{}", id(&funding(&active)["invoices"][0]));
    let issued = s.get(&invoice);
    assert_eq!(issued["status"], "issued");
    assert_eq!(issued["total"], "5.00");
    assert_eq!(funding(&future)["invoices"][0]["status"], "draft");
    advance(&s, "2026-03-16T00:00:00Z");
    s.control(json!({"op":"checkpoint","label":"full"}));
    for (end, remaining) in [("2026-03-20T00:00:00Z", 20), ("2026-03-15T00:00:00Z", 0)] {
        s.control(json!({"op":"restore","label":"full"}));
        ok(
            &s,
            &format!("/subscriptions/{}/price_intervals", id(&sub)),
            json!({"edit":[{"price_interval_id":id(line),"end_date":end}]}),
        );
        assert_eq!(s.get(SUMMARY)["balance"], remaining);
        assert_eq!(funding(&future)["invoices"], json!([]));
        advance(&s, "2026-03-21T00:00:00Z");
        assert_eq!(funding(&active)["block"]["balance"], remaining);
        if remaining == 0 {
            assert_eq!(s.get(&invoice)["status"], "void");
        } else {
            assert_eq!(s.get(&invoice), issued);
        }
        advance(&s, APRIL);
        assert_eq!(s.get(SUMMARY)["balance"], 0);
    }
}
