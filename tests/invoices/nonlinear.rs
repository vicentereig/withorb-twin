//! Synthetic March rates are whole dollars per day at each full quantity.
use super::*;
use rust_decimal::Decimal;

const CUT: &str = "2026-03-11T00:00:00Z";
const LATER: &str = "2026-03-21T00:00:00Z";
const LAST: &str = "2026-03-31T23:59:59Z";

fn setup(s: &Server, model: &str, from: u32, auto: bool) -> (String, Value) {
    let customer = s.customer("a");
    let item = s.post("/items", json!({"name":"Seats"}));
    let (kind, config) = match model {
        "bulk" | "cheaper" => {
            let (low, high) = if model == "bulk" {
                ("372", "341")
            } else {
                ("310", "279")
            };
            (
                "bulk",
                json!({"tiers":[{"maximum_units":10,"unit_amount":low},{"maximum_units":null,"unit_amount":high}]}),
            )
        }
        "package" => (model, json!({"package_size":10,"package_amount":"31"})),
        "package_with_allocation" => (
            model,
            json!({"package_size":"10","package_amount":"31","allocation":"2"}),
        ),
        "tiered_package" => (
            model,
            json!({"package_size":"10","tiers":[{"tier_lower_bound":"0","per_unit":"31"},{"tier_lower_bound":"10","per_unit":"62"}]}),
        ),
        _ => unreachable!(),
    };
    let mut price = json!({"name":"Seats","item_id":id(&item),"cadence":"monthly",
        "model_type":kind,"fixed_price_quantity":from,"billed_in_advance":true});
    price[format!("{kind}_config")] = config;
    let mut body = plan(s, json!([{"price":price}]), json!([]));
    body["auto_issuance"] = json!(auto);
    (customer, s.post("/subscriptions", body))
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
fn cost(s: &Server, sub: &Value, end: &str) -> Value {
    let costs = s.get(&format!(
        "/subscriptions/{}/costs?timeframe_start={START}&timeframe_end={end}",
        id(sub)
    ));
    rows(&costs).last().unwrap()["total"].clone()
}

// Both directions, including changes inside one package and bulk price
// drops large enough to reverse the sign. Use an independent daily oracle.
fn crossing(kind: &str, from: u32, to: u32, old: u32, new: u32, scheduled: bool) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("bills.db");
    let s = Server::open(Some(&db));
    let (customer, sub) = setup(&s, kind, from, true);
    let initial = s.invoices();
    assert_eq!(collectible(&s, &customer), Decimal::from(31 * old));
    let mut body = quantity(&sub, to);
    if scheduled {
        body["effective_date"] = json!("2026-03-11");
    } else {
        advance(&s, CUT);
    }
    body["allow_invoice_credit_or_void"] = json!(false);
    if new < old {
        bad(&s, &update(&sub), body.clone());
        assert_eq!(s.invoices(), initial);
        body["allow_invoice_credit_or_void"] = json!(true);
    }
    let response = s.call("POST", &update(&sub), body.clone(), ALL, 200).body;
    let resources = &response["changed_resources"];
    let added = &resources["created_invoices"];
    let notes = &resources["created_credit_notes"];
    let delta = format!("{}.00", 21 * new.abs_diff(old));
    if new > old {
        assert_eq!(added[0]["total"], delta);
        if scheduled {
            assert_eq!(
                s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)))["total"],
                delta
            );
        }
    } else {
        assert_eq!(*added, json!([]));
    }
    if new < old && !scheduled {
        assert_eq!(notes[0]["total"], delta);
    } else {
        assert_eq!(*notes, json!([]));
    }
    if scheduled || new == old {
        assert_eq!(s.invoices(), initial);
    }
    let docs = s.invoices();
    ok(&s, &update(&sub), body);
    assert_eq!(s.invoices(), docs);
    drop(s);
    let s = Server::open(Some(&db));
    advance(&s, LAST);
    let expected = 10 * old + 21 * new;
    assert_eq!(collectible(&s, &customer), Decimal::from(expected));
    assert_eq!(cost(&s, &sub, LAST), format!("{expected}.00"));
    assert_eq!(s.invoices().len(), if new > old { 2 } else { 1 });
    assert!(rows(&s.get("/invoices?status=draft")).is_empty());
}

macro_rules! transitions {
    ($($name:ident, $kind:literal, $from:literal => $to:literal, $old:literal => $new:literal;)*) => {
        $(
        #[test]
        fn $name() {
            for scheduled in [false,true] {
                crossing($kind,$from,$to,$old,$new,scheduled);
            }
        }
        )*
    }
}
transitions! {
    same_package_up, "package", 9 => 10, 1 => 1;
    same_package_down, "package", 10 => 9, 1 => 1;
    package_up, "package", 10 => 11, 1 => 2;
    package_down, "package", 11 => 10, 2 => 1;
    ladder_up, "tiered_package", 10 => 11, 1 => 3;
    ladder_down, "tiered_package", 11 => 10, 3 => 1;
    same_ladder, "tiered_package", 9 => 10, 1 => 1;
    allocation_up, "package_with_allocation", 12 => 13, 1 => 2;
    allocation_down, "package_with_allocation", 13 => 12, 2 => 1;
    bulk_up, "bulk", 10 => 11, 120 => 121;
    bulk_down, "bulk", 11 => 10, 121 => 120;
    bulk_credit_for_added_seat, "cheaper", 10 => 11, 100 => 99;
    bulk_charge_for_removed_seat, "cheaper", 11 => 10, 99 => 100;
    bulk_same_rate, "cheaper", 9 => 10, 90 => 100;
}

#[test]
fn reduced_bulk_draft_then_issue_and_backdate() {
    let s = Server::open(None);
    let (customer, sub) = setup(&s, "cheaper", 10, false);
    let original = &s.invoices()[0];
    advance(&s, CUT);
    ok(&s, &update(&sub), quantity(&sub, 11));
    let draft = s.get(&path(original));
    assert_eq!(
        draft["line_items"][0]["id"],
        original["line_items"][0]["id"]
    );
    assert_eq!(draft["total"], "3079.00");
    let issued = ok(&s, &format!("{}/issue", path(original)), Value::Null);
    advance(&s, LATER);
    ok(
        &s,
        &format!("/subscriptions/{}/cancel", id(&sub)),
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-06"}),
    );
    assert_eq!(s.get(&path(original))["line_items"], issued["line_items"]);
    assert_eq!(collectible(&s, &customer), 500.into());
}

#[test]
fn paid_bulk_credit_preview_stage_and_restore() {
    let s = Server::open(None);
    let (customer, sub) = setup(&s, "cheaper", 10, true);
    let invoice = &s.invoices()[0];
    s.runtime()
        .transaction(|st| ledger::pay_invoice(st, id(invoice)))
        .unwrap();
    advance(&s, CUT);
    let before = s.invoices();
    for header in ["Dry-Run", "Create-Pending-Subscription-Change"] {
        let v = s
            .call(
                "POST",
                &update(&sub),
                quantity(&sub, 11),
                &[ALL[0], (header, "true")],
                200,
            )
            .body;
        assert_eq!(
            v["changed_resources"]["created_credit_notes"][0]["total"],
            "21.00"
        );
        assert_eq!(v["changed_resources"]["created_invoices"], json!([]));
        assert_eq!(s.invoices(), before);
        if header != "Dry-Run" {
            let apply = format!(
                "/subscription_changes/{}/apply",
                id(&v["pending_subscription_change"])
            );
            ok(&s, &apply, json!({}));
        }
    }
    assert_eq!(s.get(&customer)["balance"], "21.00");
    advance(&s, LATER);
    let edit = format!("/subscriptions/{}/price_intervals", id(&sub));
    let restore = json!({"edit":[{"price_interval_id":sub["price_intervals"][0]["id"],"fixed_fee_quantity_transitions":[]}]});
    ok(&s, &edit, restore.clone());
    assert_eq!(collectible(&s, &customer), 0.into());
    let docs = s.invoices();
    ok(&s, &edit, restore);
    assert_eq!(s.invoices(), docs);
}

#[test]
fn bulk_supplement_and_base_share_a_later_reversal() {
    let s = Server::open(None);
    let (customer, sub) = setup(&s, "cheaper", 11, true);
    advance(&s, CUT);
    ok(&s, &update(&sub), quantity(&sub, 10));
    assert_eq!(collectible(&s, &customer), 3090.into());
    advance(&s, LATER);
    ok(&s, &update(&sub), quantity(&sub, 9));
    assert_eq!(collectible(&s, &customer), 2980.into());
    assert_eq!(cost(&s, &sub, LATER), "2980.00");
}

#[test]
fn bulk_same_instant_credit_then_repurchase() {
    let s = Server::open(None);
    let (customer, sub) = setup(&s, "cheaper", 10, true);
    for (count, total) in [(11, 3069), (10, 3100), (11, 3069)] {
        ok(&s, &update(&sub), quantity(&sub, count));
        assert_eq!(collectible(&s, &customer), Decimal::from(total));
    }
}

#[test]
fn same_instant_bulk_increase_after_credit_only_bills_the_new_difference() {
    let s = Server::open(None);
    let (customer, sub) = setup(&s, "cheaper", 10, true);
    ok(&s, &update(&sub), quantity(&sub, 11));
    ok(&s, &update(&sub), quantity(&sub, 12));
    assert_eq!(collectible(&s, &customer), 3348.into());
    advance(&s, CUT);
    ok(&s, &update(&sub), quantity(&sub, 10));
    assert_eq!(collectible(&s, &customer), 3180.into());
}

#[test]
fn same_instant_package_round_trip_has_no_correction() {
    let s = Server::open(None);
    let (_, sub) = setup(&s, "package", 9, true);
    let initial = s.invoices();
    for n in [10, 9] {
        let mut body = quantity(&sub, n);
        body["allow_invoice_credit_or_void"] = json!(false);
        ok(&s, &update(&sub), body);
        assert_eq!(s.invoices(), initial);
    }
}

#[test]
fn paid_bulk_repurchase_at_purchase_instant_preserves_original() {
    let s = Server::open(None);
    let (customer, sub) = setup(&s, "cheaper", 10, true);
    let invoice = &s.invoices()[0];
    s.runtime()
        .transaction(|st| ledger::pay_invoice(st, id(invoice)))
        .unwrap();
    ok(&s, &update(&sub), quantity(&sub, 11));
    assert_eq!(s.get(&customer)["balance"], "31.00");
    ok(&s, &update(&sub), quantity(&sub, 10));
    assert_eq!(collectible(&s, &customer), 0.into());
    assert_eq!(s.get(&path(invoice))["status"], "paid");
}

#[test]
fn cancel_at_purchase_reverses_the_remaining_bulk_charge() {
    let s = Server::open(None);
    let (customer, sub) = setup(&s, "cheaper", 10, true);
    ok(&s, &update(&sub), quantity(&sub, 11));
    let url = format!("/subscriptions/{}/cancel", id(&sub));
    bad(
        &s,
        &url,
        json!({"cancel_option":"immediate","allow_invoice_credit_or_void":false}),
    );
    assert_eq!(collectible(&s, &customer), 3069.into());
    ok(&s, &url, json!({"cancel_option":"immediate"}));
    assert_eq!(collectible(&s, &customer), 0.into());
}

#[test]
fn replacing_a_future_bulk_change_projects_only_the_last_difference() {
    let s = Server::open(None);
    let (customer, sub) = setup(&s, "cheaper", 11, true);
    for (q, amount) in [(10, "21.00"), (12, "189.00"), (10, "21.00")] {
        let mut b = quantity(&sub, q);
        b["effective_date"] = json!("2026-03-11");
        let change = s.call("POST", &update(&sub), b, ALL, 200).body;
        let upcoming = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
        assert_eq!(upcoming["total"], amount);
        assert_eq!(
            change["changed_resources"]["created_invoices"][0]["total"],
            amount
        );
    }
    advance(&s, LAST);
    assert_eq!(collectible(&s, &customer), 3090.into());
    assert_eq!(s.invoices().len(), 2);
}
