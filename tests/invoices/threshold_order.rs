//! A threshold crossing on a monthly cut inside a quarterly billing period.
use super::*;

fn usage(s: &Server, name: &str) -> Value {
    let item = s.post("/items", json!({"name":name}));
    let metric=s.post("/metrics",json!({"name":name,"item_id":id(&item),"description":null,"sql":format!("SELECT SUM(units) FROM events WHERE event_name='{name}'")}));
    json!({"price":{"name":name,"item_id":id(&item),"billable_metric_id":id(&metric),"cadence":"monthly","model_type":"unit","unit_config":{"unit_amount":"1"}}})
}
fn report(s: &Server, name: &str, t: &str, units: u64) {
    advance(s, t);
    let r = ok(
        s,
        "/ingest",
        json!({"events":[{"event_name":name,"timestamp":t,"external_customer_id":"a","idempotency_key":name,"properties":{"units":units}}]}),
    );
    assert_eq!(r["validation_failed"], json!([]));
}
// An earlier calls partial must be reversed at the intermediate cut.
// New calls on or after April 1 belong to the next invoice window.
fn check_crossing(when: &str, discount: bool, retract: u64, final_check: bool) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bills.db");
    let s = Server::open(Some(&db));
    let customer = s.customer("a");
    let mut prices = [usage(&s, "calls"), usage(&s, "bytes")];
    for p in &mut prices {
        p["price"]["cadence"] = json!("quarterly");
        p["price"]["invoicing_cycle_configuration"] = json!({"duration_unit":"month","duration":1});
    }
    let plan = s.post(
        "/plans",
        json!({"name":"Plan","currency":"USD","prices":prices}),
    );
    let sub = s.post(
        "/subscriptions",
        json!({"external_customer_id":"a","plan_id":id(&plan),"invoicing_threshold":"10"}),
    );
    if retract > 0 {
        report(&s, "calls", "2026-03-03T00:00:00Z", retract);
        let before = s.get("/invoices");
        assert_eq!(before["data"][0]["total"], format!("{retract}.00"));
        s.call("PUT", "/events/calls/deprecate", Value::Null, &[], 200);
        assert_eq!(s.get("/invoices"), before);
    }
    report(&s, "bytes", "2026-03-04T00:00:00Z", 8);
    if discount {
        ok(
            &s,
            &format!("/subscriptions/{}/price_intervals", id(&sub)),
            json!({"add_adjustments":[{"start_date":"2026-04-01","adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.5,"applies_to_all":true}}]}),
        );
    }
    advance(&s, when);
    let r = ok(
        &s,
        "/ingest",
        json!({"events":[{"event_name":"calls","timestamp":when,"external_customer_id":"a","idempotency_key":"fresh","properties":{"units":28}}]}),
    );
    assert_eq!(r["validation_failed"], json!([]));
    drop(s);
    let s = Server::open(Some(&db));
    advance(&s, "2026-04-01T12:00:01Z");
    if final_check {
        advance(&s, "2026-06-02T00:00:00Z");
    }
    let docs = s.get("/invoices");
    let drafts = s.get("/invoices?status=draft");
    let mut owed = rust_decimal::Decimal::ZERO;
    for d in rows(&docs) {
        if d["status"] == "issued" {
            owed += d["amount_due"]
                .as_str()
                .unwrap()
                .parse::<rust_decimal::Decimal>()
                .unwrap();
        }
    }
    owed -= s.get(&customer)["balance"]
        .as_str()
        .unwrap()
        .parse::<rust_decimal::Decimal>()
        .unwrap();
    let target = if discount { 18 } else { 36 };
    assert_eq!(owed, rust_decimal::Decimal::from(target));
    assert!(rows(&drafts).is_empty());
}
const CUT: &str = "2026-04-01T00:00:00Z";
#[test]
fn tied() {
    check_crossing(CUT, true, 20, false);
}
#[test]
fn tied_final() {
    check_crossing(CUT, true, 20, true);
}
#[test]
fn plus_one_second() {
    check_crossing("2026-04-01T00:00:01Z", true, 20, false);
}
#[test]
fn plus_one_second_final() {
    check_crossing("2026-04-01T00:00:01Z", true, 20, true);
}
#[test]
fn no_discount() {
    check_crossing(CUT, false, 20, true);
}
#[test]
fn no_retraction() {
    check_crossing(CUT, true, 0, true);
}

#[test]
fn tied_undercharge() {
    check_crossing(CUT, true, 10, true);
}
#[test]
fn tied_exact_total_still_must_issue() {
    check_crossing(CUT, true, 18, true);
}
#[test]
fn plus_one_second_undercharge_control() {
    check_crossing("2026-04-01T00:00:01Z", true, 10, true);
}
#[test]
fn plus_one_second_exact_control() {
    check_crossing("2026-04-01T00:00:01Z", true, 18, true);
}

// INVOICES-05. Follow sources/llms-full.txt 17498–17513 with the original
// threshold intact. The guide leaves the recalculation mechanism unspecified.
// A local event amendment leaves 130 below the next incremental threshold.
#[test]
fn recalculation_without_lowering_threshold() {
    let s = Server::open(None);
    s.customer("a");
    let mut body = plan(&s, json!([usage(&s, "calls")]), json!([]));
    body["invoicing_threshold"] = json!("500");
    let sub = s.post("/subscriptions", body);
    let url = format!("/invoices/upcoming?subscription_id={}", id(&sub));
    let initial = "2026-03-10T00:00:00Z";
    advance(&s, initial);
    super::report(&s, "initial", initial, 520);
    let issued = s.get("/invoices");
    assert_eq!(rows(&issued).len(), 1);
    let first = &issued["data"][0];
    assert_eq!(first["invoice_source"], "partial");
    assert_eq!(first["status"], "issued");
    assert_eq!(first["total"], "520.00");
    assert_eq!(s.get(&path(first)), *first);
    advance(&s, "2026-03-15T00:00:00Z");
    s.call(
        "PUT",
        "/events/initial",
        json!({"event_name":"calls","timestamp":initial,
        "external_customer_id":"a","properties":{"units":650}}),
        &[],
        200,
    );
    assert_eq!(s.get("/invoices"), issued);
    assert_eq!(s.get(&path(first)), *first);
    assert!(rows(&s.get("/invoices?status=draft")).is_empty());
    let upcoming = s.get(&url);
    assert_eq!(upcoming["subtotal"], "650.00");
    assert_eq!(
        upcoming["line_items"][0]["partially_invoiced_amount"],
        "520.00"
    );
    assert_eq!(upcoming["total"], "130.00");

    // With no second partial, the twin bills the remaining 280 at close.
    // The guide's 150 assumes 650 has already been billed.
    let last = "2026-03-30T00:00:00Z";
    advance(&s, last);
    super::report(&s, "last", last, 150);
    assert_eq!(s.get(&path(first)), *first);
    assert_eq!(s.get("/invoices"), issued);
    assert_eq!(s.get(&url)["total"], "280.00");
    advance(&s, READY);
    let bills = s.get("/invoices");
    let parent = &bills["data"][0];
    assert_eq!(bills["data"], json!([parent, first]));
    assert_eq!(s.get(&path(parent)), *parent);
    assert_eq!(parent["invoice_source"], "subscription");
    assert_eq!(parent["status"], "issued");
    assert_eq!(parent["subtotal"], "800.00");
    assert_eq!(
        parent["line_items"][0]["partially_invoiced_amount"],
        "520.00"
    );
    assert_eq!(parent["amount_due"], "280.00");
    assert!(rows(&s.get("/invoices?status=draft")).is_empty());
}
