use super::*;
use orb_twin::rating::{Line, adjust, decimal};

fn discount() -> Value {
    json!({"adjustment_type":"percentage_discount","percentage_discount":0.5,
           "is_invoice_level":false,"applies_to_all":true})
}

#[test]
fn price_level_discount_rejects_two_prices_and_rolls_back_alias() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("two.db");
    let settings = json!({"clock":"2026-04-01T00:00:00Z"});
    let c = client(Some(&db), settings.clone());
    let t = &c.twin;
    let id = basic(t);
    let s = subscribe(t, "A");
    let p = path(&s);
    let mut extra = unit(&id, "Extra");
    extra["currency"] = json!("USD");
    extra["external_price_id"] = json!("extra");
    bad(
        t,
        &p,
        "price_intervals",
        json!({
            "add":[{"start_date":"2026-04-16","price":extra}],
            "add_adjustments":[{"start_date":"2026-04-16","adjustment":discount()}]
        }),
    );
    drop(c);
    let reopened = client(Some(&db), settings);
    assert_eq!(get(&reopened.twin, &p), s);
    assert_eq!(
        reopened.twin.get("/prices/external_price_id/extra").status,
        404
    );
    let terms = subscriptions::load(&snapshot(&db), s["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    assert!(
        subscriptions::billing::unit_deltas(&terms)
            .unwrap()
            .is_empty()
    );
}

#[test]
fn recheck_price_level_targets_after_all_interval_edits() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let p = path(&subscribe(t, "A"));
    let first = action(
        t,
        &p,
        "price_intervals",
        json!({
            "add_adjustments":[{"start_date":"2026-03-16","adjustment":discount()}]
        }),
    );
    let a = &first["adjustment_intervals"][0];
    let price = &first["price_intervals"][0]["id"];
    let mut extra = unit(&id, "Second");
    extra["currency"] = json!("USD");
    let add = json!([{"start_date":"2026-04-01","price":extra}]);
    // Editing prices alone can widen an existing discount or leave it empty.
    bad(t, &p, "price_intervals", json!({"add":add}));
    bad(
        t,
        &p,
        "price_intervals",
        json!({
            "edit":[{"price_interval_id":price,"end_date":"2026-03-16"}]
        }),
    );
    assert_eq!(get(t, &p), first);
    let next = action(
        t,
        &p,
        "price_intervals",
        json!({
            "edit_adjustments":[{"adjustment_interval_id":a["id"],"end_date":"2026-04-01"}],
            "add":add
        }),
    );
    assert_eq!(
        next["adjustment_intervals"][0]["applies_to_price_interval_ids"],
        json!([price])
    );
    bad(
        t,
        &p,
        "price_intervals",
        json!({
            "edit_adjustments":[{"adjustment_interval_id":a["id"],"end_date":"2026-04-02"}]
        }),
    );
    bad(
        t,
        &p,
        "price_intervals",
        json!({
            "add_adjustments":[{"start_date":"2026-04-01","adjustment_id":a["adjustment"]["id"]}]
        }),
    );
    assert_eq!(get(t, &p), next);
}

#[test]
fn invalid_explicit_price_types_abort_the_entire_edit() {
    let c = client(None, json!({}));
    let t = &c.twin;
    basic(t);
    let s = subscribe(t, "A");
    let p = path(&s);
    for (operator, values) in [
        ("excludes", json!(["fixed"])),
        ("includes", json!(["usage", "in_arrears"])),
        ("excludes", json!(["unknown"])),
    ] {
        bad(
            t,
            &p,
            "price_intervals",
            json!({
                "edit":[{"price_interval_id":s["price_intervals"][0]["id"],"end_date":"2026-04-01"}],
                "add_adjustments":[{"start_date":"2026-03-01","adjustment":{
                    "adjustment_type":"percentage_discount","percentage_discount":0.5,
                    "filters":[{"field":"price_type","operator":operator,"values":values}]}}]
            }),
        );
        assert_eq!(get(t, &p), s);
    }
}

#[test]
fn shortcuts_and_explicit_exclusions_agree_on_composites_and_rated_lines() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let percent = json!({"model_type":"percent","name":"Fee","item_id":id,
        "cadence":"monthly","percent_config":{"percent":0.08}});
    let mut arrears = unit(&id, "Arrears");
    arrears["billed_in_advance"] = json!(false);
    let plan = post(
        t,
        "/plans",
        json!({"name":"Mixed","currency":"USD",
        "prices":[{"price":unit(&id,"Fixed")},{"price":usage(&id)},{"price":percent},{"price":arrears}]}),
    );
    for (shortcut, excluded, skip) in [("in_arrears", "fixed_in_advance", 0), ("fixed", "usage", 1)]
    {
        let s = post(
            t,
            "/subscriptions",
            json!({"external_customer_id":"payer","plan_id":plan["id"]}),
        );
        let p = path(&s);
        let prices = s["price_intervals"].as_array().unwrap();
        assert_eq!(prices[2]["price"]["price_type"], "composite_price");
        let targets: Vec<_> = prices
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != skip)
            .map(|(_, row)| &row["id"])
            .collect();
        let def = json!({"adjustment_type":"percentage_discount","percentage_discount":0.5,
            "price_type":shortcut,"currency":"USD"});
        let short = action(
            t,
            &p,
            "price_intervals",
            json!({"add_adjustments":[{
                "start_date":"start_of_term","adjustment":def
            }]}),
        );
        let row = &short["adjustment_intervals"][0];
        let filters = json!([{"field":"currency","operator":"includes","values":["USD"]},
                             {"field":"price_type","operator":"excludes","values":[excluded]}]);
        assert_eq!(get(t, &p), short);
        assert_eq!(row["adjustment"]["filters"], filters);
        let explicit = action(
            t,
            &p,
            "price_intervals",
            json!({
                "edit_adjustments":[{"adjustment_interval_id":row["id"],"end_date":"start_of_term"}],
                "add_adjustments":[{"start_date":"start_of_term","adjustment":{
                    "adjustment_type":"percentage_discount","percentage_discount":0.5,"filters":filters}}]
            }),
        );
        assert_eq!(get(t, &p), explicit);
        for key in ["adjustment_intervals", "discount_intervals"] {
            assert_eq!(
                short[key][0]["applies_to_price_interval_ids"],
                json!(targets)
            );
            assert_eq!(
                explicit[key][0]["applies_to_price_interval_ids"],
                json!(targets)
            );
        }
        // A simulation can receive the shortcut directly or the stored filters.
        for term in [&def, &row["adjustment"]] {
            let lines = prices
                .iter()
                .map(|price| {
                    Line::new(
                        &price["price"],
                        decimal(&json!(1)).unwrap(),
                        decimal(&json!(60)).unwrap(),
                    )
                })
                .collect();
            let rated = adjust(lines, std::slice::from_ref(term)).unwrap();
            for (i, line) in rated.iter().enumerate() {
                let expected = if i == skip { 60 } else { 30 };
                assert_eq!(line.adjusted_subtotal, decimal(&json!(expected)).unwrap());
            }
        }
    }
}
