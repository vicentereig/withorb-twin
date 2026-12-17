//! Closing charges, partial service and the balance at a cutover.
use super::*;

fn monthly_fee(s: &Server, amount: &str) -> Value {
    let item = s.post("/items", json!({"name":"Platform"}));
    json!({"price":{"name":"Platform fee","model_type":"unit",
        "fixed_price_quantity":1,"unit_config":{"unit_amount":amount},
        "billed_in_advance":false,"item_id":id(&item),"cadence":"monthly"}})
}

fn limit(s: &Server, sub: &Value, mut terms: Value) {
    terms["applies_to_all"] = json!(true);
    terms["currency"] = json!("USD");
    ok(
        s,
        &format!("/subscriptions/{}/price_intervals", id(sub)),
        json!({"add_adjustments":[{"start_date":"start_of_term","adjustment":terms}]}),
    );
}

#[test]
fn fixed_arrears_weight_seventeen_of_thirty_one_days_once() {
    let s = Server::open(None);
    s.customer("a");
    grant(&s, 100, json!({}));
    advance(&s, "2026-03-15T00:00:00Z");
    subscribe(&s, json!([monthly_fee(&s, "100")]));
    assert!(rows(&s, "decrement").is_empty());
    advance(&s, "2026-04-01T00:00:00Z");
    let debits = rows(&s, "decrement");
    assert_eq!(debits.len(), 1);
    assert_eq!(debits[0]["amount"], json!(54.8387096774));
    assert_eq!(s.get(SUMMARY)["balance"], json!(45.1612903226));
}

#[test]
fn distributed_minimum_rounds_each_cumulative_price_share() {
    let s = Server::open(None);
    s.customer("a");
    let mut p = price(&s);
    let prices = ["A", "B", "C"].map(|name| {
        p["name"] = json!(name);
        json!({"price":p})
    });
    let sub = subscribe(&s, json!(prices));
    grant(&s, 150, json!({}));
    limit(
        &s,
        &sub,
        json!({"adjustment_type":"minimum","minimum_amount":"100","item_id":p["item_id"]}),
    );
    advance(&s, AT);
    ingest(&s, json!([event("three", 1)]));
    let debits = rows(&s, "decrement");
    assert_eq!(debits.len(), 3);
    for debit in &debits {
        assert_eq!(debit["amount"], json!(33.3333333333));
    }
    assert_eq!(s.get(SUMMARY)["balance"], json!(50.0000000001));
    advance(&s, END);
    let mut more = event("next", 2);
    more["timestamp"] = json!(END);
    ingest(&s, json!([more]));
    assert_eq!(rows(&s, "decrement"), debits);
}

#[test]
fn subcent_rates_round_only_at_the_ledger_midpoint() {
    let s = Server::open(None);
    s.customer("a");
    let mut below = price(&s);
    below["unit_config"]["unit_amount"] = json!("1.000000000049999999999999999999");
    let mut tie = below.clone();
    tie["name"] = json!("Tie");
    tie["unit_config"]["unit_amount"] = json!("1.00000000005");
    subscribe(&s, json!([{"price":below},{"price":tie}]));
    grant(&s, 5, json!({}));
    advance(&s, AT);
    ingest(&s, json!([event("precise", 1)]));
    let debits = rows(&s, "decrement");
    assert_eq!(debits.len(), 2);
    assert!(debits.iter().any(|d| d["amount"] == 1));
    assert!(debits.iter().any(|d| d["amount"] == json!(1.0000000001)));
    assert_eq!(s.get(SUMMARY)["balance"], json!(2.9999999999));
}

#[test]
fn early_end_prorates_the_cap_on_fixed_arrears() {
    let s = Server::open(None);
    s.customer("a");
    let sub = subscribe(&s, json!([monthly_fee(&s, "310")]));
    grant(&s, 200, json!({}));
    limit(
        &s,
        &sub,
        json!({"adjustment_type":"maximum","maximum_amount":"31"}),
    );
    let cut = "2026-03-16T00:00:00Z";
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"requested_date","cancellation_date":cut}),
    );
    advance(&s, cut);
    assert_eq!(rows(&s, "decrement")[0]["amount"], 15);
    assert_eq!(s.get(SUMMARY)["balance"], 185);
}

#[test]
fn half_month_prorates_limits_unless_minimum_opts_out() {
    for (kind, prorate, usage, expected) in [
        ("minimum", false, 20, 100),
        ("minimum", true, 20, 50),
        ("maximum", true, 80, 50),
    ] {
        let s = Server::open(None);
        s.customer("a");
        let at = "2026-04-16T00:00:00Z";
        advance(&s, at);
        let p = price(&s);
        let sub = subscribe(&s, json!([{"price":p}]));
        assert_eq!(
            sub["current_billing_period_end_date"],
            "2026-05-01T00:00:00Z"
        );
        grant(&s, 180, json!({}));
        let terms = if kind == "minimum" {
            json!({"adjustment_type":kind,"minimum_amount":"100","item_id":p["item_id"],"prorated":prorate})
        } else {
            json!({"adjustment_type":kind,"maximum_amount":"100"})
        };
        limit(&s, &sub, terms);
        let mut row = event("short", usage);
        row["timestamp"] = json!(at);
        ingest(&s, json!([row]));
        advance(&s, "2026-05-01T12:00:00Z");
        let debits = rows(&s, "decrement");
        assert_eq!(debits.len(), 1);
        assert_eq!(debits[0]["amount"], expected);
        assert_eq!(s.get(SUMMARY)["balance"], 180 - expected);
    }
}

#[test]
fn cancellation_evaluates_final_pool_once_with_or_without_closing_arrears() {
    for scheduled in [true, false] {
        for gated in [true, false] {
            let s = Server::open(None);
            s.customer("a");
            let mut prices = vec![json!({"allocation_price":{"amount":"10","currency":"USD",
                "cadence":"monthly","expires_at_end_of_cadence":false}})];
            if !gated {
                // One day of service costs 11. Even after a single purchase
                // the pool stays at threshold, exposing duplicate triggers.
                prices.push(monthly_fee(&s, "341"));
                grant(&s, 1, json!({}));
            }
            let sub = subscribe(&s, json!(prices));
            let amount = if gated { "8" } else { "1" };
            s.post(
                &format!("{C}/credits/top_ups"),
                json!({"currency":"USD","amount":amount,"per_unit_cost_basis":"0.25","threshold":"1",
                    "invoice_settings":{"require_successful_payment":gated,"auto_collection":false,"net_terms":0}}),
            );
            assert!(s.invoices().is_empty());
            let path = format!("/subscriptions/{}/cancel", id(&sub));
            if scheduled {
                ok(
                    &s,
                    &path,
                    json!({"cancel_option":"requested_date","cancellation_date":END}),
                );
                advance(&s, END);
            } else {
                advance(&s, END);
                ok(&s, &path, json!({"cancel_option":"immediate"}));
            }
            let summary = s.get(SUMMARY);
            assert_eq!(summary["balance"], if gated { 0 } else { 1 });
            assert_eq!(
                summary["pending_payment_balance"],
                if gated { 8 } else { 0 }
            );
            assert_eq!(s.invoices().len(), 1);
            if !gated {
                let debits = rows(&s, "decrement");
                assert_eq!(debits.len(), 2);
                assert_eq!(debits[0]["amount"], 10);
                assert_eq!(debits[1]["amount"], 1);
            }
            advance(&s, "2026-03-02T12:00:00Z");
            assert_eq!(s.invoices().len(), 1);
        }
    }
}

#[test]
fn simultaneous_manual_and_scheduled_allocation_expiry_buy_once() {
    let s = Server::open(None);
    s.customer("a");
    let sub = subscribe(
        &s,
        json!([{"allocation_price":{"amount":"10","currency":"USD",
            "cadence":"monthly","expires_at_end_of_cadence":false}}]),
    );
    grant(&s, 3, json!({"expiry_date":END}));
    s.post(
        &format!("{C}/credits/top_ups"),
        json!({"currency":"USD","amount":"1","per_unit_cost_basis":"0.25","threshold":"1",
            "invoice_settings":{"auto_collection":false,"net_terms":0}}),
    );
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"requested_date","cancellation_date":END}),
    );
    advance(&s, END);
    assert_eq!(rows(&s, "credit_block_expiry").len(), 2);
    assert_eq!(s.invoices().len(), 1);
    assert_eq!(s.get(SUMMARY)["balance"], 1);
}

#[test]
fn midnight_hands_usage_to_new_funds_and_respects_exclusion() {
    let s = Server::open(None);
    s.customer("a");
    let p = price(&s);
    let excluded = grant(
        &s,
        11,
        json!({"filters":[{"field":"item_id","operator":"excludes","values":[p["item_id"]]}]}),
    );
    subscribe(&s, json!([{"price":p}]));
    let old = grant(&s, 10, json!({"expiry_date":END}));
    let new = grant(&s, 8, json!({"effective_date":END}));
    advance(&s, END);
    let mut one = event("one", 3);
    one["timestamp"] = json!("2026-03-01T23:59:59.999999999Z");
    let mut two = event("two", 4);
    two["timestamp"] = json!(END);
    ingest(&s, json!([two, one]));
    assert_eq!(s.get(&block(&old))["balance"], 0);
    assert_eq!(s.get(&block(&new))["balance"], 4);
    assert_eq!(s.get(&block(&excluded))["balance"], 11);
    assert_eq!(rows(&s, "credit_block_expiry")[0]["amount"], 7);
    assert_eq!(rows(&s, "decrement").len(), 2);
}

const APRIL: &str = "2026-04-01T00:00:00Z";

fn march_minimum(s: &Server) {
    s.customer("a");
    let p = price(s);
    let sub = subscribe(s, json!([{"price":p}]));
    grant(s, 100, json!({}));
    ok(
        s,
        &format!("/subscriptions/{}/price_intervals", id(&sub)),
        json!({"add_adjustments":[{"start_date":"start_of_term","end_date":"2026-04-01",
            "adjustment":{"adjustment_type":"minimum","minimum_amount":"50",
                "item_id":p["item_id"],"currency":"USD","applies_to_all":true}}]}),
    );
}

#[test]
fn closing_minimum_survives_missing_zero_and_amended_reports() {
    for units in [None, Some(0), Some(1)] {
        let s = Server::open(None);
        march_minimum(&s);
        advance(&s, AT);
        if let Some(n) = units {
            ingest(&s, json!([event("usage", n)]));
        }
        let issued = if units == Some(1) {
            assert_eq!(s.get(SUMMARY)["balance"], 50);
            let doc = issue(&s, &rows(&s, "decrement")[0]);
            let mut edit = event("usage", 0);
            edit.as_object_mut().unwrap().remove("idempotency_key");
            s.call("PUT", "/events/usage", edit, &[], 200);
            Some(doc)
        } else {
            None
        };
        // No unrelated mutation should be necessary to post the minimum.
        advance(&s, APRIL);
        let draws = rows(&s, "decrement");
        assert_eq!(draws.len(), 1);
        assert_eq!(draws[0]["amount"], 50);
        assert_eq!(draws[0]["entry_status"], "pending");
        assert_eq!(s.get(SUMMARY)["balance"], 50);
        advance(&s, "2026-05-01T12:00:00Z");
        let committed = rows(&s, "decrement");
        assert_eq!(committed.len(), 1);
        assert_eq!(committed[0]["id"], draws[0]["id"]);
        assert_eq!(committed[0]["entry_status"], "committed");
        if let Some(doc) = issued {
            assert_eq!(doc["id"], draws[0]["invoice_id"]);
            frozen(&s, &doc);
        }
    }
}

#[test]
fn empty_historical_replacement_keeps_floor_and_frozen_issue() {
    let s = Server::open(None);
    march_minimum(&s);
    advance(&s, AT);
    ingest(&s, json!([event("usage", 70)]));
    advance(&s, "2026-04-02T00:00:00Z");
    let issued = issue(&s, &rows(&s, "decrement")[0]);
    assert_eq!(issued["line_items"][0]["credits_applied"], "70");
    let bf = ok(
        &s,
        "/events/backfills",
        json!({"timeframe_start":AT,"timeframe_end":END,"external_customer_id":"a"}),
    );
    for (action, amount) in [("close", 50), ("revert", 70)] {
        ok(
            &s,
            &format!("/events/backfills/{}/{action}", id(&bf)),
            Value::Null,
        );
        s.control(json!({"op":"drain","limit":1000}));
        let draws = rows(&s, "decrement");
        assert_eq!(draws.len(), 1);
        assert_eq!(draws[0]["amount"], amount);
        assert_eq!(draws[0]["invoice_id"], issued["id"]);
        assert_eq!(draws[0]["entry_status"], "committed");
        assert_eq!(s.get(SUMMARY)["balance"], 100 - amount);
        frozen(&s, &issued);
    }
}

#[test]
fn empty_price_shares_prorated_minimum_before_expiry() {
    let s = Server::open(None);
    s.customer("a");
    advance(&s, "2026-03-16T00:00:00Z");
    let p = price(&s);
    let mut second = p.clone();
    second["name"] = json!("Second");
    let sub = subscribe(&s, json!([{"price":p},{"price":second}]));
    grant(&s, 40, json!({"expiry_date":APRIL}));
    limit(
        &s,
        &sub,
        json!({"adjustment_type":"minimum","minimum_amount":"62","item_id":p["item_id"]}),
    );
    advance(&s, APRIL);
    let draws = rows(&s, "decrement");
    assert_eq!(draws.len(), 2);
    assert_ne!(draws[0]["price_id"], draws[1]["price_id"]);
    assert_eq!(draws[0]["invoice_id"], draws[1]["invoice_id"]);
    assert!(draws.iter().all(|d| d["amount"] == 16));
    assert_eq!(rows(&s, "credit_block_expiry")[0]["amount"], 8);
}

#[test]
fn minimum_excludes_fixed_only_and_personal_coverage() {
    let s = Server::open(None);
    s.customer("a");
    let fee = monthly_fee(&s, "10");
    let sub = subscribe(&s, json!([fee]));
    grant(&s, 100, json!({}));
    limit(
        &s,
        &sub,
        json!({"adjustment_type":"minimum","minimum_amount":"50","item_id":fee["price"]["item_id"]}),
    );
    advance(&s, APRIL);
    assert_eq!(s.get(SUMMARY)["balance"], 90);

    for (waive, units) in [(false, 10), (true, 16)] {
        let s = Server::open(None);
        s.customer("a");
        let (sub, p) = licensed_subscription(&s, waive);
        grant(&s, 100, json!({}));
        limit(
            &s,
            &sub,
            json!({"adjustment_type":"minimum","minimum_amount":"50","item_id":p["item_id"]}),
        );
        advance(&s, AT);
        ingest(&s, json!([event("covered", units)]));
        advance(&s, APRIL);
        assert!(rows(&s, "decrement").is_empty());
        assert_eq!(s.get(SUMMARY)["balance"], 100);
    }
}

#[test]
fn transfer_target_survives_restart_and_unscheduling_but_obeys_cancellation() {
    for resume in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("transfer.sqlite");
        let s = Server::open(Some(&db));
        s.customer("a");
        let sub = subscribe(
            &s,
            json!([{"allocation_price":{"amount":"10","currency":"USD",
            "cadence":"monthly","expires_at_end_of_cadence":true}}]),
        );
        let list = s.get(&format!("{C}/credits?currency=USD"));
        let source = list["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|b| b["expiry_date"] == APRIL)
            .unwrap();
        s.entry(
            C,
            json!({"entry_type":"expiration_change","currency":"USD","amount":4,
            "block_id":id(source),"expiry_date":"2026-04-01","target_expiry_date":"2026-04-15"}),
        );
        ok(
            &s,
            &format!("/subscriptions/{}/cancel", id(&sub)),
            json!({"cancel_option":"requested_date","cancellation_date":END}),
        );
        let capped = s.get(SUMMARY);
        assert_eq!(capped["next_expiry_date"], END);
        assert_eq!(capped["next_expiry_balance"], 10);
        drop(s);
        let s = Server::open(Some(&db));
        if resume {
            ok(
                &s,
                &format!("/subscriptions/{}/unschedule_cancellation", id(&sub)),
                Value::Null,
            );
        }
        advance(&s, END);
        if !resume {
            assert_eq!(s.get(SUMMARY)["balance"], 0);
            assert_eq!(rows(&s, "credit_block_expiry").len(), 2);
            continue;
        }
        let summary = s.get(SUMMARY);
        assert_eq!(summary["balance"], 10);
        assert_eq!(summary["next_expiry_date"], APRIL);
        assert_eq!(summary["next_expiry_balance"], 6);
        advance(&s, APRIL);
        let summary = s.get(SUMMARY);
        assert_eq!(summary["balance"], 14);
        assert_eq!(summary["next_expiry_date"], "2026-04-15T00:00:00Z");
        assert_eq!(summary["next_expiry_balance"], 4);
        advance(&s, "2026-04-15T00:00:00Z");
        assert_eq!(s.get(SUMMARY)["balance"], 10);
    }
}
