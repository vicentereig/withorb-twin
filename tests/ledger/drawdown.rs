//! Production routes over loopback. Only issuance is a Rust fixture.
use super::*;
#[path = "periods.rs"]
mod periods;
#[path = "renewals.rs"]
mod renewals;

const C: &str = "/customers/external_customer_id/a";
const HISTORY: &str = "/customers/external_customer_id/a/credits/ledger?currency=USD&limit=1000";
const SUMMARY: &str = "/customers/external_customer_id/a/credits/balance?currency=USD";
const AT: &str = "2026-03-01T23:30:00Z";
const END: &str = "2026-03-02T00:00:00Z";

fn advance(s: &Server, time: &str) {
    s.control(json!({"op":"advance","to":time}));
}
fn ok(s: &Server, path: &str, body: Value) -> Value {
    s.call("POST", path, body, &[], 200).body
}
fn subscribe(s: &Server, prices: Value) -> Value {
    let plan = s.post(
        "/plans",
        json!({"name":"Draws","currency":"USD","prices":prices}),
    );
    s.post(
        "/subscriptions",
        json!({"plan_id":id(&plan),"external_customer_id":"a"}),
    )
}
fn price(s: &Server) -> Value {
    let item = s.post("/items", json!({"name":"A"}));
    let metric=s.post("/metrics",json!({"name":"Calls","item_id":id(&item),"description":null,"sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}));
    json!({"name":"Calls","item_id":id(&item),"billable_metric_id":id(&metric),"model_type":"unit","unit_config":{"unit_amount":"1"},"cadence":"monthly"})
}
fn grant(s: &Server, n: i32, extra: Value) -> Value {
    let mut body = json!({"entry_type":"increment","currency":"USD","amount":n});
    body.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    s.entry(C, body)
}
fn event(key: &str, n: i32) -> Value {
    json!({"event_name":"calls","timestamp":AT,"external_customer_id":"a","idempotency_key":key,"properties":{"units":n,"editor":"first"}})
}
fn ingest(s: &Server, rows: Value) {
    assert_eq!(
        ok(s, "/ingest", json!({"events":rows})),
        json!({"validation_failed":[]})
    );
}
fn rows(s: &Server, kind: &str) -> Vec<Value> {
    s.get(HISTORY)["data"]
        .as_array()
        .unwrap()
        .iter()
        .rev()
        .filter(|v| v["entry_type"] == kind)
        .cloned()
        .collect()
}
fn issue(s: &Server, entry: &Value) -> Value {
    s.runtime()
        .transaction(|state| {
            ledger::issue_usage(
                state,
                id(&entry["customer"]),
                entry["invoice_id"].as_str().unwrap(),
            )
        })
        .unwrap()
}
fn frozen(s: &Server, doc: &Value) {
    assert!(s.invoices().contains(doc));
}

#[test]
fn full_advance_allocation_and_cancel_preserves_purchase() {
    let s = Server::open(None);
    s.customer("a");
    advance(&s, "2026-03-15T12:00:00Z");
    let purchase = grant(
        &s,
        7,
        json!({"per_unit_cost_basis":"1","invoice_settings":{"auto_collection":false,"net_terms":0}}),
    );
    let sub = subscribe(
        &s,
        json!([{"allocation_price":{"amount":"20","currency":"USD","cadence":"monthly","per_unit_cost_basis":"0.25","expires_at_end_of_cadence":true}}]),
    );
    assert_eq!(s.get(SUMMARY)["balance"], 27);
    let list = s.get(&format!("{C}/credits?currency=USD"));
    let grants: Vec<_> = list["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["credit_block_source"] == "allocation")
        .collect();
    assert_eq!(grants.len(), 2);
    for b in grants {
        assert_eq!(b["balance"], 20);
        assert!(b["credit_allocation"]["item_id"].is_string());
        assert_eq!(
            s.get(&format!("/credit_blocks/{}/invoices", id(b)))["invoices"][0]["subscription"]["id"],
            sub["id"]
        );
    }
    let invoices = s.invoices();
    let fee = invoices
        .iter()
        .find(|i| i["status"] == "issued" && i["subscription"]["id"] == sub["id"])
        .unwrap();
    assert_eq!(fee["total"], "5.00");
    assert_eq!(fee["line_items"][0]["quantity"], 20);
    assert_eq!(fee["line_items"][0]["credits_applied"], "0");
    advance(&s, "2026-03-16T12:00:00Z");
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"immediate"}),
    );
    assert_eq!(s.get(SUMMARY)["balance"], 7);
    assert_eq!(s.get(&block(&purchase))["balance"], 7);
    assert_eq!(rows(&s, "void").len(), 1);
    advance(&s, "2026-05-01T12:00:00Z");
    assert_eq!(s.get(SUMMARY)["balance"], 7);
    assert_eq!(s.invoices().len(), 2);
}

#[test]
fn matching_scope_then_expiry_and_deleted_grant_fallback() {
    let s = Server::open(None);
    s.customer("a");
    let p = price(&s);
    let a = &p["item_id"];
    subscribe(&s, json!([{"price":p}]));
    let scoped = |n, ids: Value, end: &str| {
        grant(
            &s,
            n,
            json!({"expiry_date":end,"filters":[{"field":"item_id","operator":"includes","values":ids}]}),
        )
    };
    let global = grant(&s, 6, json!({"expiry_date":"2026-03-03"}));
    let b = scoped(8, json!(["B"]), "2026-03-02");
    let narrow = scoped(3, json!([a]), "2026-03-05");
    let both = scoped(2, json!([a, "B"]), "2026-03-04");
    advance(&s, AT);
    ingest(&s, json!([event("spend", 9)]));
    let debits = rows(&s, "decrement");
    assert_eq!(debits.len(), 3);
    for (row, (block, amount)) in debits.iter().zip([(&both, 2), (&narrow, 3), (&global, 4)]) {
        assert_eq!(row["credit_block"], block["credit_block"]);
        assert_eq!(row["amount"], amount);
        assert!(row["actor"].is_null());
    }
    assert_eq!(s.get(&block(&b))["balance"], 8);
    let doc = issue(&s, &debits[0]);
    assert_eq!(doc["line_items"][0]["credits_applied"], "9");
    s.delete(&block(&both));
    let debits = rows(&s, "decrement");
    assert_eq!(debits.len(), 2);
    assert_eq!(debits[1]["amount"], 6);
    assert_eq!(s.get(&block(&b))["balance"], 8);
    assert!(
        s.get(HISTORY)["data"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["credit_block"]["id"] != both["credit_block"]["id"])
    );
    frozen(&s, &doc);
}

fn late(s: &Server) -> Value {
    s.customer("a");
    subscribe(s, json!([{"price":price(s)}]));
    grant(s, 10, json!({"expiry_date":END}));
    advance(s, "2026-03-02T01:00:00Z");
    assert_eq!(rows(s, "credit_block_expiry")[0]["amount"], 10);
    ingest(s, json!([event("one", 3), event("two", 4)]));
    let debits = rows(s, "decrement");
    let expiry = rows(s, "credit_block_expiry");
    assert_eq!(debits.len(), 1);
    assert_eq!(expiry.len(), 1);
    assert_eq!(debits[0]["amount"], 7);
    assert_eq!(debits[0]["entry_status"], "pending");
    assert_eq!(debits[0]["ending_balance"], 3);
    assert_eq!(expiry[0]["starting_balance"], 3);
    assert_eq!(expiry[0]["amount"], 3);
    assert_eq!(expiry[0]["entry_status"], "pending");
    assert!(
        expiry[0]["ledger_sequence_number"].as_u64() > debits[0]["ledger_sequence_number"].as_u64()
    );
    assert_eq!(expiry[0]["ending_balance"], 0);
    advance(s, "2026-03-02T12:00:00Z");
    let committed = rows(s, "decrement");
    assert_eq!(committed[0]["id"], debits[0]["id"]);
    assert_eq!(committed[0]["entry_status"], "committed");
    assert_eq!(
        rows(s, "credit_block_expiry")[0]["entry_status"],
        "committed"
    );
    issue(s, &committed[0])
}

#[test]
fn grace_then_amend_after_issue_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ledger.sqlite");
    let s = Server::open(Some(&path));
    let doc = late(&s);
    let committed = rows(&s, "decrement").remove(0);
    drop(s);
    let s = Server::open(Some(&path));
    let mut edit = event("one", 1);
    edit.as_object_mut().unwrap().remove("idempotency_key");
    s.call("PUT", "/events/one", edit.clone(), &[], 200);
    let debits = rows(&s, "decrement");
    assert_eq!(debits.len(), 1);
    assert_eq!(debits[0]["amount"], 5);
    assert_ne!(committed["id"], debits[0]["id"]);
    s.runtime()
        .read(|state| {
            let book = &state.resources[&format!("ledger.book.{}", id(&doc["customer"]))];
            assert!(
                book["superseded"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|r| r["id"] == committed["id"]
                        && r["amount"] == 7
                        && r["entry_status"] == "committed")
            );
            Ok(())
        })
        .unwrap();
    assert_eq!(rows(&s, "credit_block_expiry")[0]["amount"], 5);
    s.call("PUT", "/events/one", edit, &[], 200);
    assert_eq!(rows(&s, "decrement"), debits);
    assert_eq!(s.get(SUMMARY)["balance"], 0);
    frozen(&s, &doc);
}

#[test]
fn historical_backfill_and_revert_do_not_change_issued_deductions() {
    let s = Server::open(None);
    let doc = late(&s);
    advance(&s, "2026-04-02T00:00:00Z");
    let bf = ok(
        &s,
        "/events/backfills",
        json!({"timeframe_start":AT,"timeframe_end":END,"external_customer_id":"a"}),
    );
    ok(
        &s,
        &format!("/ingest?backfill_id={}", id(&bf)),
        json!({"events":[event("replacement",9)]}),
    );
    assert_eq!(rows(&s, "decrement")[0]["amount"], 7);
    for (action, amount) in [("close", 9), ("revert", 7)] {
        ok(
            &s,
            &format!("/events/backfills/{}/{action}", id(&bf)),
            Value::Null,
        );
        s.control(json!({"op":"drain","limit":1000}));
        assert_eq!(rows(&s, "decrement")[0]["amount"], amount);
        assert_eq!(rows(&s, "credit_block_expiry")[0]["amount"], 10 - amount);
        assert_eq!(doc["line_items"][0]["credits_applied"], "7");
        frozen(&s, &doc);
    }
}

#[test]
fn rollover_custom_expiry_and_interval_truncation() {
    let s = Server::open(None);
    s.customer("a");
    let sub = subscribe(
        &s,
        json!([
            {"allocation_price":{"amount":"4","currency":"USD","cadence":"monthly","expires_at_end_of_cadence":false}},
            {"allocation_price":{"amount":"3","currency":"credits","cadence":"monthly","custom_expiration":{"duration":2,"duration_unit":"day"}}}
        ]),
    );
    assert_eq!(s.get(SUMMARY)["balance"], 4);
    assert_eq!(s.balance(C)["balance"], 3);
    advance(&s, "2026-03-03T00:00:00Z");
    assert_eq!(s.balance(C)["balance"], 0);
    advance(&s, "2026-04-01T00:00:00Z");
    assert_eq!(s.get(SUMMARY)["balance"], 8);
    assert_eq!(s.balance(C)["balance"], 3);
    let allocation = &sub["price_intervals"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["price"]["credit_allocation"]["currency"] == "USD")
        .unwrap()["id"];
    ok(
        &s,
        &format!("/subscriptions/{}/price_intervals", id(&sub)),
        json!({"edit":[{"price_interval_id":allocation,"end_date":"2026-04-16"}]}),
    );
    advance(&s, "2026-05-01T00:00:00Z");
    assert_eq!(s.get(SUMMARY)["balance"], 8);
    assert!(s.invoices().is_empty());
}

fn licensed_subscription(s: &Server, waive: bool) -> (Value, Value) {
    let kind = s.post(
        "/license_types",
        json!({"name":"Editor","grouping_key":"editor"}),
    );
    let mut p = price(s);
    p["license_type_id"] = kind["id"].clone();
    let fee = json!({"name":"Seats","item_id":p["item_id"],"model_type":"unit","unit_config":{"unit_amount":"75"},
        "cadence":"monthly","billed_in_advance":true,"fixed_price_quantity":2,"license_type_id":id(&kind),
        "license_allocations":[{"currency":"USD","amount":"10","write_off_overage":waive}]});
    let sub = subscribe(s, json!([{"license_allocation_price":fee},{"price":p}]));
    for name in ["first", "second"] {
        s.post("/licenses",json!({"subscription_id":id(&sub),"license_type_id":id(&kind),"external_license_id":name}));
    }
    (sub, p)
}

#[test]
fn license_then_discount_then_shared_with_write_off_branch() {
    for (waive, discount, remaining) in [(false, false, 0), (false, true, 1), (true, false, 4)] {
        let s = Server::open(None);
        s.customer("a");
        let (sub, _) = licensed_subscription(&s, waive);
        if discount {
            ok(
                &s,
                &format!("/subscriptions/{}/price_intervals", id(&sub)),
                json!({"add_adjustments":[{"start_date":"start_of_term","adjustment":{
                "adjustment_type":"percentage_discount","percentage_discount":0.5,"applies_to_all":true}}]}),
            );
        }
        grant(&s, 4, json!({}));
        advance(&s, AT);
        ingest(&s, json!([event("spend", 16)]));
        assert_eq!(s.get(SUMMARY)["balance"], remaining);
        let draws = rows(&s, "decrement");
        if waive {
            assert!(draws.is_empty());
        } else {
            assert_eq!(draws.len(), 1);
            let doc = issue(&s, &draws[0]);
            assert_eq!(doc["total"], if discount { "0.00" } else { "2.00" });
        }
    }
}

#[test]
fn lower_basis_then_created_then_id_midday_and_pending_excluded() {
    let s = Server::open(None);
    s.customer("a");
    subscribe(&s, json!([{"price":price(&s)}]));
    let buy = |basis: &str, pending| {
        grant(
            &s,
            2,
            json!({"per_unit_cost_basis":basis,"invoice_settings":{"require_successful_payment":pending,"auto_collection":false,"net_terms":0}}),
        )
    };
    let gated = buy("0.01", true);
    let expensive = buy("0.75", false);
    let first = buy("0.25", false);
    advance(&s, "2026-03-01T01:00:00Z");
    let mut same = [buy("0.25", false), buy("0.25", false)];
    same.sort_by_key(|r| id(&r["credit_block"]).to_owned());
    let noon = grant(&s, 9, json!({"effective_date":"2026-03-01T12:00:00Z"}));
    advance(&s, AT);
    ingest(&s, json!([event("spend", 7)]));
    let debits = rows(&s, "decrement");
    assert_eq!(debits.len(), 4);
    for (row, want) in debits.iter().zip([&first, &same[0], &same[1], &expensive]) {
        assert_eq!(row["credit_block"], want["credit_block"]);
    }
    assert_eq!(s.get(&block(&noon))["balance"], 9);
    assert_eq!(s.get(&block(&gated))["status"], "pending_payment");
    assert_eq!(s.get(SUMMARY)["pending_payment_balance"], 2);
    assert_eq!(s.get(SUMMARY)["balance"], 10);
}

#[test]
fn child_spends_parent_pool_and_fixed_arrears_draw_at_close() {
    let s = Server::configured(None, json!({"flags":{"customer_hierarchy":true}}));
    let payer = s.customer("a");
    let parent_id = payer.strip_prefix("/customers/").unwrap();
    let make_child = |name: &str| {
        s.post(
            "/customers",
            json!({"name":"Child","external_customer_id":name,"email":"a@example.invalid",
                "hierarchy":{"parent_customer_id":parent_id}}),
        )
    };
    let child = make_child("b");
    let sibling = make_child("c");
    let p = price(&s);
    let fee = |advance| json!({"name":if advance {"advance"}else{"arrears"},"model_type":"unit","fixed_price_quantity":1,"unit_config":{"unit_amount":"3"},"billed_in_advance":advance,"item_id":p["item_id"],"cadence":"monthly"});
    let plan=s.post("/plans",json!({"name":"Group","currency":"USD","prices":[{"price":p},{"price":fee(true)},{"price":fee(false)}]}));
    s.post(
        "/subscriptions",
        json!({"plan_id":id(&plan),"external_customer_id":"a","usage_customer_ids":[id(&child)]}),
    );
    let parent_funds = grant(&s, 12, json!({}));
    let path = format!("/customers/{}", id(&child));
    let child_funds = s.entry(
        &path,
        json!({"entry_type":"increment","currency":"USD","amount":7}),
    );
    advance(&s, AT);
    let mut report = event("child", 4);
    report["external_customer_id"] = json!("b");
    let mut excluded = event("sibling", 8);
    excluded["external_customer_id"] = json!("c");
    ingest(&s, json!([report, excluded, event("ignored", 2)]));
    assert_eq!(s.get(SUMMARY)["balance"], 8);
    advance(&s, "2026-04-01T00:00:00Z");
    assert_eq!(s.get(SUMMARY)["balance"], 5);
    assert_eq!(s.get(&block(&child_funds))["balance"], 7);
    assert_eq!(
        s.get(&format!("{path}/credits/ledger?currency=USD"))["data"],
        json!([child_funds])
    );
    assert_eq!(
        s.get(&format!(
            "/customers/{}/credits/ledger?currency=USD",
            id(&sibling)
        ))["data"],
        json!([])
    );
    let debits = rows(&s, "decrement");
    assert_eq!(debits.len(), 2);
    for debit in &debits {
        assert_eq!(debit["customer"]["id"], parent_id);
        assert_eq!(debit["credit_block"], parent_funds["credit_block"]);
        assert!(debit["actor"].is_null());
    }
    assert_eq!(debits[0]["amount"], 4);
    assert_eq!(debits[1]["amount"], 3);
    assert_ne!(debits[0]["price_id"], debits[1]["price_id"]);
    assert_eq!(debits[0]["invoice_id"], debits[1]["invoice_id"]);
}

#[test]
fn earlier_correction_reassigns_later_days_and_backdated_end_undoes_them() {
    let s = Server::open(None);
    s.customer("a");
    let sub = subscribe(&s, json!([{"price":price(&s)}]));
    grant(&s, 10, json!({}));
    advance(&s, AT);
    ingest(&s, json!([event("one", 7)]));
    advance(&s, "2026-03-02T23:30:00Z");
    let mut second = event("two", 6);
    second["timestamp"] = json!("2026-03-02T23:30:00Z");
    ingest(&s, json!([second]));
    assert_eq!(rows(&s, "decrement")[1]["amount"], 3);
    let mut edit = event("one", 2);
    edit.as_object_mut().unwrap().remove("idempotency_key");
    s.call("PUT", "/events/one", edit, &[], 200);
    assert_eq!(rows(&s, "decrement")[1]["amount"], 6);
    assert_eq!(s.get(SUMMARY)["balance"], 2);
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"requested_date","cancellation_date":END}),
    );
    assert_eq!(s.get(SUMMARY)["balance"], 8);
    assert_eq!(rows(&s, "decrement").len(), 1);
}

#[test]
fn remove_whole_line_or_switch_at_boundary_never_renews_old_allocation() {
    for remove in [false, true] {
        let s = Server::open(None);
        s.customer("a");
        let p = price(&s);
        let sub = subscribe(
            &s,
            json!([{"allocation_price":{"amount":"10","currency":"USD","cadence":"monthly","expires_at_end_of_cadence":false}},{"price":p}]),
        );
        let purchased = grant(&s, 7, json!({}));
        assert_eq!(s.get(SUMMARY)["balance"], 17);
        if remove {
            let allocation = sub["price_intervals"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| !p["price"]["credit_allocation"].is_null())
                .unwrap();
            ok(
                &s,
                &format!("/subscriptions/{}/price_intervals", id(&sub)),
                json!({"edit":[{"price_interval_id":id(allocation),"end_date":allocation["start_date"]}]}),
            );
        } else {
            let next = s.post(
                "/plans",
                json!({"name":"Other","currency":"USD","prices":[{"price":p}]}),
            );
            ok(
                &s,
                &format!("/subscriptions/{}/schedule_plan_change", id(&sub)),
                json!({"plan_id":id(&next),"change_option":"requested_date","change_date":END}),
            );
            assert_eq!(s.get(SUMMARY)["balance"], 17);
            advance(&s, END);
        }
        assert_eq!(s.get(SUMMARY)["balance"], 7);
        advance(&s, "2026-04-01T00:00:00Z");
        assert_eq!(s.get(SUMMARY)["balance"], 7);
        assert_eq!(s.get(&block(&purchased))["balance"], 7);
    }
}

#[test]
fn short_local_day_and_configured_grace_group_reports_across_utc_dates() {
    let s = Server::configured(None, json!({"grace_seconds":{"reports":3600}}));
    s.post("/customers",json!({"name":"West","timezone":"America/Los_Angeles","external_customer_id":"a","email":"a@example.invalid"}));
    subscribe(&s, json!([{"price":price(&s)}]));
    grant(
        &s,
        10,
        json!({"effective_date":"2026-03-08","expiry_date":"2026-03-09"}),
    );
    advance(&s, "2026-03-08T23:30:00Z");
    let mut one = event("one", 2);
    one["timestamp"] = json!("2026-03-08T23:30:00Z");
    ingest(&s, json!([one]));
    advance(&s, "2026-03-09T07:15:00Z");
    let mut two = event("two", 3);
    two["timestamp"] = json!("2026-03-09T06:59:59Z");
    ingest(&s, json!([two]));
    let debits = rows(&s, "decrement");
    assert_eq!(debits.len(), 1);
    assert_eq!(debits[0]["amount"], 5);
    assert_eq!(debits[0]["entry_status"], "pending");
    advance(&s, "2026-03-09T08:00:00Z");
    assert_eq!(rows(&s, "decrement")[0]["entry_status"], "committed");
    assert_eq!(rows(&s, "credit_block_expiry")[0]["amount"], 5);
}

#[test]
fn invalid_allocation_does_not_create_grants_or_funding() {
    let s = Server::open(None);
    s.customer("a");
    for patch in [
        json!({"amount":"0"}),
        json!({"currency":"EUR"}),
        json!({"custom_expiration":{"duration":0,"duration_unit":"day"}}),
    ] {
        let mut a = json!({"amount":"10","currency":"USD","cadence":"monthly","per_unit_cost_basis":"0.25"});
        a.as_object_mut()
            .unwrap()
            .extend(patch.as_object().unwrap().clone());
        s.call(
            "POST",
            "/plans",
            json!({"name":"Invalid","currency":"USD","prices":[{"allocation_price":a}]}),
            &[],
            400,
        );
    }
    assert!(s.invoices().is_empty());
    assert_eq!(s.get(HISTORY)["data"], json!([]));
}

#[test]
fn shared_price_order_and_eligible_top_up_settle_in_one_transaction() {
    let s = Server::open(None);
    s.customer("a");
    let p = price(&s);
    let mut second = p.clone();
    second["name"] = json!("Also calls");
    subscribe(&s, json!([{"price":p},{"price":second}]));
    grant(&s, 5, json!({}));
    s.post(
        &format!("{C}/credits/top_ups"),
        json!({"currency":"USD","amount":"10","per_unit_cost_basis":"0.2","threshold":"0",
        "invoice_settings":{"auto_collection":false,"net_terms":0}}),
    );
    advance(&s, AT);
    ingest(&s, json!([event("usage", 4)]));
    let before = rows(&s, "decrement");
    assert_eq!(s.get(SUMMARY)["balance"], 7);
    assert_eq!(before.len(), 3);
    assert!(before[0]["price_id"].as_str() < before[1]["price_id"].as_str());
    assert_eq!(before[1]["price_id"], before[2]["price_id"]);
    assert_eq!(before[0]["amount"], 4);
    assert_eq!(before[1]["amount"], 1);
    assert_eq!(before[2]["amount"], 3);
    ingest(&s, json!([event("usage", 4)]));
    assert_eq!(rows(&s, "decrement"), before);
    assert_eq!(s.invoices().len(), 1);
}

#[test]
fn historical_deletion_reuses_expired_funds_and_leaves_today_alone() {
    let s = Server::open(None);
    s.customer("a");
    subscribe(&s, json!([{"price":price(&s)}]));
    let deleted = grant(&s, 9, json!({"expiry_date":END}));
    let fallback = grant(&s, 3, json!({"expiry_date":"2026-03-03"}));
    advance(&s, AT);
    ingest(&s, json!([event("usage", 7)]));
    advance(&s, "2026-03-04T00:00:00Z");
    let issued = issue(&s, &rows(&s, "decrement")[0]);
    let today = grant(&s, 8, json!({}));
    s.delete(&block(&deleted));
    let debits = rows(&s, "decrement");
    assert_eq!(debits.len(), 1);
    assert_eq!(debits[0]["amount"], 3);
    assert_eq!(debits[0]["credit_block"], fallback["credit_block"]);
    assert_eq!(s.get(&block(&today))["balance"], 8);
    assert!(rows(&s, "credit_block_expiry").is_empty());
    assert_eq!(issued["total"], "0.00");
    s.runtime()
        .read(|state| {
            let current =
                ledger::projected_usage(state, id(&issued["customer"]), id(&issued)).unwrap();
            assert_eq!(current["line_items"][0]["credits_applied"], "3");
            assert_eq!(current["total"], "4.00");
            Ok(())
        })
        .unwrap();
    frozen(&s, &issued);
}

// LEDGER-04. Exercise all three tiebreakers independently in each scope.
// The other item's funds count toward the threshold even during overage.
#[test]
fn scoped_then_global_priority_and_unrelated_credits_during_overage() {
    let s = Server::open(None);
    s.customer("a");
    let p = price(&s);
    subscribe(&s, json!([{"price":p}]));
    let other = grant(
        &s,
        6,
        json!({"filters":[{"field":"item_id","operator":"includes","values":["B"]}]}),
    );
    let mut expected = Vec::new();
    for (scoped, first, last) in [
        (true, "2026-03-05", "2026-03-06"),
        (false, "2026-03-03", "2026-03-04"),
    ] {
        let buy = |expiry: &str, basis: &str| {
            let mut terms = json!({"expiry_date":expiry,"per_unit_cost_basis":basis,
                "invoice_settings":{"auto_collection":false,"net_terms":0}});
            if scoped {
                terms["filters"] =
                    json!([{"field":"item_id","operator":"includes","values":[p["item_id"]]}]);
            }
            grant(&s, 1, terms)
        };
        let expensive = buy(last, "0.80");
        let older = buy(last, "0.25");
        advance(
            &s,
            if scoped {
                "2026-03-01T01:00:00Z"
            } else {
                "2026-03-01T02:00:00Z"
            },
        );
        let newer = buy(last, "0.25");
        let soon = buy(first, "0.90");
        expected.extend([soon, older, newer, expensive]);
    }
    let mut rule = rule();
    rule["threshold"] = json!("0");
    rule["currency"] = json!("USD");
    s.post(&format!("{C}/credits/top_ups"), rule);
    let invoices = s.get("/invoices");
    advance(&s, AT);
    ingest(&s, json!([event("overage", 12)]));
    let draws = rows(&s, "decrement");
    assert_eq!(draws.len(), expected.len());
    for (draw, grant) in draws.iter().zip(expected) {
        assert_eq!(draw["credit_block"], grant["credit_block"]);
        assert_eq!(draw["amount"], 1);
    }
    assert_eq!(s.get(&block(&other))["balance"], 6);
    assert_eq!(s.get(SUMMARY)["balance"], 6);
    assert_eq!(s.get(SUMMARY)["pending_payment_balance"], 0);
    assert_eq!(s.get("/invoices"), invoices);
    let doc = issue(&s, &draws[0]);
    assert_eq!(doc["line_items"][0]["credits_applied"], "8");
    assert_eq!(doc["total"], "4.00");
}

#[test]
fn grace_correction_spills_into_backdated_fallback_without_reissuing() {
    let s = Server::open(None);
    let issued = late(&s);
    let original = rows(&s, "decrement")[0]["credit_block"].clone();
    let fallback = grant(&s, 5, json!({"effective_date":"2026-03-01"}));
    assert_eq!(s.get(SUMMARY)["balance"], 5);
    let mut edit = event("one", 8);
    edit.as_object_mut().unwrap().remove("idempotency_key");
    s.call("PUT", "/events/one", edit, &[], 200);
    let draws = rows(&s, "decrement");
    assert_eq!(draws.len(), 2);
    assert_eq!(draws[0]["credit_block"], original);
    assert_eq!(draws[0]["amount"], 10);
    assert_eq!(draws[1]["credit_block"], fallback["credit_block"]);
    assert_eq!(draws[1]["amount"], 2);
    assert!(rows(&s, "credit_block_expiry").is_empty());
    assert_eq!(s.get(&block(&fallback))["balance"], 3);
    assert_eq!(s.get(SUMMARY)["balance"], 3);
    assert_eq!(issued["line_items"][0]["credits_applied"], "7");
    frozen(&s, &issued);
}
