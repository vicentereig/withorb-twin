//! Tiered fixed seats billed in advance, with whole-dollar daily rates.
use super::*;
use rust_decimal::Decimal;

const CHANGE: &str = "2026-03-11T00:00:00Z";
const LAST: &str = "2026-03-31T23:59:59Z";

fn seats(s: &Server, count: u32, first: u32, next: u32, auto: bool) -> Value {
    let item = s.post("/items", json!({"name":"Seats"}));
    let price = json!({"price":{"name":"Seats","item_id":id(&item),"cadence":"monthly",
        "model_type":"tiered","fixed_price_quantity":count,"billed_in_advance":true,
        "tiered_config":{"tiers":[{"first_unit":0,"last_unit":10,"unit_amount":first.to_string()},
            {"first_unit":10,"last_unit":null,"unit_amount":next.to_string()}]}}});
    let mut create = plan(s, json!([price]), json!([]));
    create["auto_issuance"] = json!(auto);
    s.post("/subscriptions", create)
}

fn update(sub: &Value) -> String {
    format!("/subscriptions/{}/update_fixed_fee_quantity", id(sub))
}
fn quantity(sub: &Value, n: u32) -> Value {
    json!({"price_id":sub["price_intervals"][0]["price"]["id"],"quantity":n})
}
fn collectible(s: &Server, customer: &str) -> Decimal {
    rows(&s.get("/invoices?status=issued"))
        .iter()
        .map(|d| {
            d["amount_due"]
                .as_str()
                .unwrap()
                .parse::<Decimal>()
                .unwrap()
        })
        .sum::<Decimal>()
        - s.get(customer)["balance"]
            .as_str()
            .unwrap()
            .parse::<Decimal>()
            .unwrap()
}

// Reproduce review_tiers.rs with the same restart and calendar cutoffs.
fn crossing(from: u32, to: u32, first: u32, next: u32, scheduled: bool, expected: u32) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bills.db");
    let s = Server::open(Some(&db));
    let customer = s.customer("a");
    let sub = seats(&s, from, first, next, true);
    let mut body = quantity(&sub, to);
    if scheduled {
        body["effective_date"] = json!("2026-03-11");
    } else {
        advance(&s, CHANGE);
    }
    let change = s.call("POST", &update(&sub), body, ALL, 200).body;
    if to > from {
        let added = &change["changed_resources"]["created_invoices"][0];
        let tier = &added["line_items"][0]["sub_line_items"][0];
        assert_eq!(
            tier["tier_config"]["first_unit"],
            if from == 10 { 10 } else { 0 }
        );
        assert_eq!(tier["amount"], added["total"]);
    }
    drop(s);
    let s = Server::open(Some(&db));
    advance(&s, LAST);
    assert_eq!(collectible(&s, &customer), Decimal::from(expected));
    assert!(rows(&s.get("/invoices?status=draft")).is_empty());
}
#[test]
fn immediate_increase() {
    crossing(10, 11, 31, 62, false, 352);
}
#[test]
fn immediate_decrease() {
    crossing(11, 10, 31, 62, false, 330);
}
#[test]
fn scheduled_increase() {
    crossing(10, 11, 31, 62, true, 352);
}
#[test]
fn scheduled_decrease() {
    crossing(11, 10, 31, 62, true, 330);
}
#[test]
fn free_first_ten() {
    crossing(10, 11, 0, 31, false, 21);
}
#[test]
fn cheaper_next_tier() {
    crossing(10, 11, 62, 31, false, 641);
}
#[test]
fn within_first_tier() {
    crossing(9, 10, 31, 62, false, 300);
}
#[test]
fn same_rate() {
    crossing(10, 11, 31, 31, false, 331);
}
#[test]
fn same_rate_reduction() {
    crossing(11, 10, 31, 31, false, 320);
}
#[test]
fn scheduled_same_rate() {
    crossing(10, 11, 31, 31, true, 331);
}

#[test]
fn draft_refresh_then_issue_and_backdate() {
    let s = Server::open(None);
    let customer = s.customer("a");
    let sub = seats(&s, 11, 31, 62, false);
    let original = &s.invoices()[0];
    advance(&s, CHANGE);
    ok(&s, &update(&sub), quantity(&sub, 10));
    let draft = s.get(&path(original));
    assert_eq!(
        draft["line_items"][0]["id"],
        original["line_items"][0]["id"]
    );
    assert_eq!(draft["total"], "330.00");
    assert_eq!(
        draft["line_items"][0]["sub_line_items"][1]["amount"],
        "20.00"
    );
    let issued = ok(&s, &format!("{}/issue", path(original)), Value::Null);
    advance(&s, "2026-03-15T00:00:00Z");
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-06"}),
    );
    let corrected = s.get(&path(original));
    assert_eq!(corrected["line_items"], issued["line_items"]);
    assert_eq!(corrected["credit_notes"][0]["total"], "270.00");
    assert_eq!(collectible(&s, &customer), 60.into());
}

#[test]
fn stage_apply_and_repeat_across_two_documents() {
    let s = Server::open(None);
    let customer = s.customer("a");
    let sub = seats(&s, 9, 31, 62, true);
    advance(&s, CHANGE);
    let url = update(&sub);
    let body = quantity(&sub, 11);
    let before = s.invoices();
    let dry = s
        .call(
            "POST",
            &url,
            body.clone(),
            &[ALL[0], ("Dry-Run", "true")],
            200,
        )
        .body;
    let staged = s
        .call(
            "POST",
            &url,
            body.clone(),
            &[ALL[0], ("Create-Pending-Subscription-Change", "true")],
            200,
        )
        .body;
    assert_eq!(s.invoices(), before);
    let apply = format!(
        "/subscription_changes/{}/apply",
        id(&staged["pending_subscription_change"])
    );
    let applied = s.call("POST", &apply, json!({}), ALL, 200).body;
    for result in [&dry, &staged, &applied["subscription"]] {
        let added = &result["changed_resources"]["created_invoices"][0];
        assert_eq!(added["total"], "63.00");
        let tiers = &added["line_items"][0]["sub_line_items"];
        assert_eq!(tiers[0]["amount"], "21.00");
        assert_eq!(tiers[1]["amount"], "42.00");
    }
    let docs = s.invoices();
    ok(&s, &url, body);
    assert_eq!(s.invoices(), docs);
    advance(&s, "2026-03-21T00:00:00Z");
    let reduced = s.call("POST", &url, quantity(&sub, 10), ALL, 200).body;
    let notes = reduced["changed_resources"]["created_credit_notes"]
        .as_array()
        .unwrap();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0]["total"], "22.00");
    assert!(s.invoices().contains(&before[0]));
    assert_eq!(collectible(&s, &customer), 320.into());
    let costs = s.get(&format!(
        "/subscriptions/{}/costs?timeframe_start={START}&timeframe_end=2026-03-21T00:00:00Z",
        id(&sub)
    ));
    assert_eq!(rows(&costs).last().unwrap()["total"], "320.00");
}

#[test]
fn guard_and_move_reduction_after_payment() {
    let s = Server::open(None);
    let customer = s.customer("a");
    let sub = seats(&s, 11, 31, 62, true);
    let invoice = &s.invoices()[0];
    s.runtime()
        .transaction(|st| ledger::pay_invoice(st, id(invoice)))
        .unwrap();
    let mut guarded = quantity(&sub, 10);
    guarded["effective_date"] = json!("2026-03-11");
    guarded["allow_invoice_credit_or_void"] = json!(false);
    bad(&s, &update(&sub), guarded);
    advance(&s, CHANGE);
    assert_eq!(s.get(&customer)["balance"], "0.00");
    ok(&s, &update(&sub), quantity(&sub, 10));
    assert_eq!(s.get(&customer)["balance"], "42.00");
    advance(&s, "2026-03-15T00:00:00Z");
    let edit = format!("/subscriptions/{}/price_intervals", id(&sub));
    let moved = json!({"edit":[{"price_interval_id":sub["price_intervals"][0]["id"],
        "fixed_fee_quantity_transitions":[{"effective_date":"2026-03-06","quantity":10}]}]});
    ok(&s, &edit, moved.clone());
    let docs = s.invoices();
    ok(&s, &edit, moved);
    assert_eq!(s.invoices(), docs);
    assert_eq!(s.get(&customer)["balance"], "52.00");
}

#[test]
fn same_instant_purchase_then_decrease_preserves_base_charge() {
    let s = Server::open(None);
    let customer = s.customer("a");
    let sub = seats(&s, 10, 31, 62, true);
    let original = s.invoices().remove(0);
    ok(&s, &update(&sub), quantity(&sub, 11));
    assert_eq!(collectible(&s, &customer), 372.into());
    advance(&s, CHANGE);
    ok(&s, &update(&sub), quantity(&sub, 10));
    assert!(s.invoices().contains(&original));
    assert_eq!(collectible(&s, &customer), 330.into());
}

#[test]
fn free_extra_seat_never_credits_the_paid_tier() {
    let s = Server::open(None);
    let customer = s.customer("a");
    let sub = seats(&s, 11, 31, 0, true);
    let original = s.invoices();
    let mut body = quantity(&sub, 10);
    body["allow_invoice_credit_or_void"] = json!(false);
    body["effective_date"] = json!("2026-03-11");
    ok(&s, &update(&sub), body);
    advance(&s, CHANGE);
    assert_eq!(s.invoices(), original);
    advance(&s, "2026-03-21T00:00:00Z");
    ok(&s, &update(&sub), quantity(&sub, 9));
    assert_eq!(collectible(&s, &customer), 299.into());
}

#[test]
fn preview_stage_apply_reduction_and_restore() {
    let s = Server::open(None);
    let customer = s.customer("a");
    let sub = seats(&s, 11, 31, 62, true);
    let before = s.invoices();
    advance(&s, CHANGE);
    let url = update(&sub);
    let body = quantity(&sub, 10);
    let dry = s
        .call(
            "POST",
            &url,
            body.clone(),
            &[ALL[0], ("Dry-Run", "true")],
            200,
        )
        .body;
    let staged = s
        .call(
            "POST",
            &url,
            body,
            &[ALL[0], ("Create-Pending-Subscription-Change", "true")],
            200,
        )
        .body;
    assert_eq!(s.invoices(), before);
    let apply = format!(
        "/subscription_changes/{}/apply",
        id(&staged["pending_subscription_change"])
    );
    let applied = s.call("POST", &apply, json!({}), ALL, 200).body;
    for result in [&dry, &staged, &applied["subscription"]] {
        let changes = &result["changed_resources"];
        assert_eq!(changes["created_credit_notes"][0]["total"], "42.00");
        assert_eq!(changes["created_invoices"], json!([]));
    }
    advance(&s, "2026-03-15T00:00:00Z");
    let edit = format!("/subscriptions/{}/price_intervals", id(&sub));
    let restore = json!({"edit":[{"price_interval_id":sub["price_intervals"][0]["id"],
        "fixed_fee_quantity_transitions":[]}]});
    ok(&s, &edit, restore.clone());
    assert_eq!(collectible(&s, &customer), 372.into());
    let docs = s.invoices();
    ok(&s, &edit, restore);
    assert_eq!(s.invoices(), docs);
    advance(&s, "2026-03-21T00:00:00Z");
    ok(&s, &url, quantity(&sub, 9));
    assert_eq!(collectible(&s, &customer), 339.into());
}

#[test]
fn replacing_future_increase_previews_the_entire_new_charge() {
    let s = Server::open(None);
    let customer = s.customer("a");
    let sub = seats(&s, 10, 31, 62, true);
    for (q, amount) in [(11, "42.00"), (12, "84.00"), (11, "42.00")] {
        let mut body = quantity(&sub, q);
        body["effective_date"] = json!("2026-03-11");
        let change = s.call("POST", &update(&sub), body, ALL, 200).body;
        let upcoming = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
        assert_eq!(upcoming["total"], amount);
        assert_eq!(
            change["changed_resources"]["created_invoices"][0]["total"],
            amount
        );
        assert_eq!(collectible(&s, &customer), 310.into());
    }
    advance(&s, CHANGE);
    assert_eq!(collectible(&s, &customer), 352.into());
    assert_eq!(s.invoices().len(), 2);
}
