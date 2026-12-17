use super::*;

#[test]
fn next_invoice_crossing_cycles() {
    let c = client(None, json!({"clock":"2026-01-01T00:00:00Z"}));
    let t = &c.twin;
    let id = basic(t);
    let mut two = unit(&id, "Every two months");
    two["cadence"] = json!("custom");
    two["billing_cycle_configuration"] = json!({"duration":2,"duration_unit":"month"});
    let mut three = unit(&id, "Quarterly");
    three["cadence"] = json!("quarterly");
    post(
        t,
        "/plans",
        json!({"name":"Mixed","currency":"USD","external_plan_id":"Mixed","prices":[{"price":two},{"price":three}]}),
    );
    let p = path(&subscribe(t, "Mixed"));
    advance(&c, "2026-03-02T00:00:00Z");
    let r = get(t, &p);
    let fees = &r["price_intervals"];
    assert_eq!(
        fees[0]["current_billing_period_end_date"],
        "2026-05-01T00:00:00Z"
    );
    assert_eq!(
        fees[1]["current_billing_period_end_date"],
        "2026-04-01T00:00:00Z"
    );
    let row = action(
        t,
        &p,
        "update_fixed_fee_quantity",
        json!({"price_id":fees[1]["price"]["id"],"quantity":4,"change_option":"upcoming_invoice"}),
    );
    assert_eq!(get(t, &p), row);
    assert_eq!(
        row["price_intervals"][1]["fixed_fee_quantity_transitions"][0]["effective_date"],
        "2026-04-01T00:00:00Z"
    );
}

#[test]
fn legacy_percentage_string() {
    let c = client(None, json!({}));
    let t = &c.twin;
    basic(t);
    let a = get(t, "/plans/external_plan_id/A");
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"A","price_overrides":[{"id":a["prices"][0]["id"],"model_type":"unit","unit_config":{"unit_amount":"60"},"discount":{"discount_type":"percentage","percentage_discount":"0.5"}}]}),
    );
    assert_eq!(s["discount_intervals"][0]["percentage_discount"], 0.5);
}

#[test]
fn legacy_remove_price_discount() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let mut fee = unit(&id, "Fee");
    fee["reference_id"] = json!("seat");
    let a = post(
        t,
        "/plans",
        json!({"name":"Discounted","currency":"USD","prices":[{"price":fee}],"adjustments":[{"adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.5,"is_invoice_level":false,"applies_to_price_ids":["seat"]}}]}),
    );
    let price = &a["prices"][0]["id"];
    let before = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","plan_id":a["id"]}),
    );
    assert_eq!(before["discount_intervals"].as_array().unwrap().len(), 1);
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","plan_id":a["id"],"price_overrides":[{"id":price,"model_type":"unit","unit_config":{"unit_amount":"60"},"discount":null}]}),
    );
    assert_eq!(s["plan"], a);
    assert_eq!(s["discount_intervals"], json!([]));
}

#[test]
fn trial_default_preserves_switch() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    plan(t, &id, "B");
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"A","trial_duration_days":10}),
    );
    let p = path(&s);
    let at = &s["trial_info"]["end_date"];
    action(
        t,
        &p,
        "schedule_plan_change",
        json!({"external_plan_id":"B","change_option":"requested_date","change_date":at}),
    );
    let sched = format!("{p}/schedule");
    let start = || {
        data(&get(t, &sched))
            .iter()
            .find(|r| r["plan"]["name"] == "B")
            .unwrap()["start_date"]
            .clone()
    };
    assert_eq!(start(), *at);
    let updated = action(
        t,
        &p,
        "update_trial",
        json!({"trial_end_date":"2026-03-05T00:00:00Z","shift":false}),
    );
    assert_eq!(start(), *at);
    let rows = &updated["price_intervals"];
    assert_eq!(rows.as_array().unwrap().len(), 2);
    assert_eq!(rows[0]["id"], s["price_intervals"][0]["id"]);
    assert_eq!(rows[0]["start_date"], "2026-03-05T00:00:00Z");
    assert_eq!(rows[0]["end_date"], *at);
    assert_eq!(rows[1]["start_date"], *at);
    assert_eq!(rows[1]["price"]["name"], "B");
    advance(&c, "2026-03-05T00:00:00Z");
    let paid = get(t, &p);
    assert_eq!(paid["plan"]["name"], "A");
    assert_eq!(
        paid["price_intervals"][0]["current_billing_period_end_date"],
        *at
    );
    advance(&c, at.as_str().unwrap());
    assert_eq!(get(t, &p)["plan"]["name"], "B");
}

#[test]
fn discounted_unused_service() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("prorations.db");
    let c = client(Some(&db), json!({"clock":"2026-04-01T00:00:00Z"}));
    let t = &c.twin;
    basic(t);
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"A","add_adjustments":[{"adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.5,"applies_to_all":true}}]}),
    );
    let p = path(&s);
    advance(&c, "2026-04-16T00:00:00Z");
    action(t, &p, "cancel", json!({"cancel_option":"immediate"}));
    let terms = subscriptions::load(&snapshot(&db), s["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    let deltas = subscriptions::billing::unit_deltas(&terms).unwrap();
    assert_eq!(deltas[0]["days"], 15);
    assert_eq!(deltas[0]["amount"], "-15");
}

#[test]
fn reuse_inline_addon() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let mut extra = unit(&id, "Extra");
    extra["external_price_id"] = json!("extra");
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"A","add_prices":[{"price":extra,"end_date":"2026-04-01T00:00:00Z"}]}),
    );
    let addon = &s["price_intervals"][1]["price"];
    assert_eq!(addon["name"], "Extra");
    let r = action(
        t,
        &path(&s),
        "price_intervals",
        json!({"add":[{"start_date":"2026-05-01","price_id":addon["id"]}]}),
    );
    assert_eq!(r["price_intervals"][2]["price"]["id"], addon["id"]);
    let another = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"A","add_prices":[{"external_price_id":"extra"}]}),
    );
    assert_eq!(another["price_intervals"][1]["price"]["id"], addon["id"]);
    assert!(data(&get(t, "/prices")).is_empty());
}

#[test]
fn invalid_edit_is_atomic() {
    let c = client(None, json!({}));
    let t = &c.twin;
    basic(t);
    let s = subscribe(t, "A");
    let p = path(&s);
    bad(
        t,
        &p,
        "price_intervals",
        json!({"edit":[{"price_interval_id":s["price_intervals"][0]["id"],"end_date":"2026-04-01"}],"add_adjustments":[{"start_date":"2026-03-02","adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.5,"applies_to_price_ids":["absent"]}}]}),
    );
    assert_eq!(get(t, &p), s);
}

#[test]
fn free_fee_does_not_require_a_refund() {
    let c = client(
        None,
        json!({"clock":"2026-04-01T00:00:00Z","providers":{"subscriptions":{"billing":{"balance_eligible":false}}}}),
    );
    let t = &c.twin;
    basic(t);
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"A","add_adjustments":[{"adjustment":{"adjustment_type":"percentage_discount","percentage_discount":1.0,"applies_to_all":true}}]}),
    );
    assert_eq!(s["discount_intervals"][0]["percentage_discount"], 1.0);
    advance(&c, "2026-04-16T00:00:00Z");
    let r = action(t, &path(&s), "cancel", json!({"cancel_option":"immediate"}));
    assert_eq!(r["status"], "ended");
}

#[test]
fn legacy_overrides_clear_replace_or_inherit_each_price_default() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let mut fee = unit(&id, "Seats");
    fee["reference_id"] = json!("seat");
    let a = post(
        t,
        "/plans",
        json!({
            "name":"Limits","currency":"USD","prices":[{"price":fee}],
            "adjustments":[
                {"adjustment":{"adjustment_type":"minimum","minimum_amount":"20","currency":"USD",
                    "item_id":id,"is_invoice_level":false,"applies_to_price_ids":["seat"]}},
                {"adjustment":{"adjustment_type":"maximum","maximum_amount":"100","currency":"USD",
                    "is_invoice_level":false,"applies_to_price_ids":["seat"]}},
                {"adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.5,
                    "is_invoice_level":false,"applies_to_price_ids":["seat"]}},
                {"adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.1,
                    "applies_to_all":true}}
            ]
        }),
    );
    let mut price =
        json!({"id":a["prices"][0]["id"],"model_type":"unit","unit_config":{"unit_amount":"75"}});
    let body =
        |p: &Value| json!({"external_customer_id":"payer","plan_id":a["id"],"price_overrides":[p]});
    let inherited = post(t, "/subscriptions", body(&price));
    assert_eq!(inherited["minimum_intervals"][0]["minimum_amount"], "20");
    assert_eq!(inherited["maximum_intervals"][0]["maximum_amount"], "100");
    assert_eq!(inherited["discount_intervals"].as_array().unwrap().len(), 2);
    price["minimum_amount"] = Value::Null;
    price["maximum_amount"] = json!("80");
    price["discount"] = json!({"discount_type":"percentage","percentage_discount":"0.25"});
    let updated = post(t, "/subscriptions", body(&price));
    assert_eq!(updated["minimum_intervals"], json!([]));
    assert_eq!(updated["maximum_intervals"].as_array().unwrap().len(), 1);
    assert_eq!(updated["maximum_intervals"][0]["maximum_amount"], "80");
    assert_eq!(updated["discount_intervals"].as_array().unwrap().len(), 2);
    assert_eq!(
        updated["discount_intervals"][0]["percentage_discount"],
        0.25
    );
    assert_eq!(updated["discount_intervals"][1]["percentage_discount"], 0.1);
    price["maximum_amount"] = Value::Null;
    price["discount"] = Value::Null;
    let cleared = post(t, "/subscriptions", body(&price));
    assert_eq!(cleared["maximum_intervals"], json!([]));
    assert_eq!(cleared["discount_intervals"].as_array().unwrap().len(), 1);
    assert_eq!(cleared["discount_intervals"][0]["percentage_discount"], 0.1);
    price["discount"] = json!({"discount_type":"percentage","percentage_discount":"1.01"});
    call(t, "POST", "/subscriptions", body(&price), 400);
    assert_eq!(get(t, &format!("/plans/{}", a["id"].as_str().unwrap())), a);
    assert_eq!(get(t, &path(&inherited)), inherited);
}

#[test]
fn refund_tracks_original_charge_and_full_price_increase_at_discount_end() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("basis.db");
    let c = client(Some(&db), json!({"clock":"2026-04-01T00:00:00Z"}));
    let t = &c.twin;
    basic(t);
    let s = post(
        t,
        "/subscriptions",
        json!({
            "external_customer_id":"payer","external_plan_id":"A",
            "add_adjustments":[{"end_date":"2026-04-11T00:00:00Z","adjustment":{
                "adjustment_type":"percentage_discount","percentage_discount":0.5,"applies_to_all":true
            }}]
        }),
    );
    let p = path(&s);
    advance(&c, "2026-04-11T00:00:00Z");
    action(
        t,
        &p,
        "update_fixed_fee_quantity",
        json!({"price_id":s["price_intervals"][0]["price"]["id"],"quantity":2}),
    );
    advance(&c, "2026-04-16T00:00:00Z");
    action(t, &p, "cancel", json!({"cancel_option":"immediate"}));
    let terms = subscriptions::load(&snapshot(&db), s["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    let deltas = subscriptions::billing::unit_deltas(&terms).unwrap();
    assert_eq!(deltas[0]["amount"], "40");
    assert_eq!(deltas[1]["amount"], "-45");
}

#[test]
fn tied_switch_moves_only_on_opt_in_and_unscheduling_restores_paid_usage() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let a = post(
        t,
        "/plans",
        json!({"name":"Calls","currency":"USD","prices":[{"price":usage(&id)}]}),
    );
    let s = post(
        t,
        "/subscriptions",
        json!({
            "external_customer_id":"payer","plan_id":a["id"],"trial_duration_days":10,
            "add_prices":[{"price":unit(&id,"Bonus")}],
            "add_adjustments":[{"adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.3,"applies_to_all":true}}]
        }),
    );
    let p = path(&s);
    action(
        t,
        &p,
        "schedule_plan_change",
        json!({"external_plan_id":"A","change_option":"requested_date","change_date":s["trial_info"]["end_date"]}),
    );
    let shifted = action(
        t,
        &p,
        "update_trial",
        json!({"trial_end_date":"2026-03-05T00:00:00Z","shift":true}),
    );
    let date = &shifted["trial_info"]["end_date"];
    assert_eq!(shifted["price_intervals"][0]["end_date"], *date);
    assert_eq!(shifted["price_intervals"][1]["price"]["name"], "A");
    assert_eq!(shifted["price_intervals"][1]["start_date"], *date);
    let schedule = get(t, &format!("{p}/schedule"));
    let next = data(&schedule)
        .iter()
        .find(|r| r["plan"]["name"] == "A")
        .unwrap();
    assert_eq!(next["start_date"], *date);
    let restored = action(t, &p, "unschedule_pending_plan_changes", Value::Null);
    let rows = restored["price_intervals"].as_array().unwrap();
    assert_eq!(rows.len(), 3);
    for (i, row) in rows.iter().enumerate().skip(1) {
        assert_eq!(row["price"], s["price_intervals"][i]["price"]);
        assert_eq!(row["start_date"], *date);
        assert!(row["end_date"].is_null());
    }
    assert_eq!(restored["discount_intervals"][0]["start_date"], *date);
}

#[test]
fn boundary_usage_filter_excludes_composites() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let percent = json!({"model_type":"percent","name":"Fee","item_id":id,
        "cadence":"monthly","percent_config":{"percent":0.08}});
    let plan = post(
        t,
        "/plans",
        json!({"name":"Mixed","currency":"USD",
        "prices":[{"price":unit(&id,"Fixed")},{"price":usage(&id)},{"price":percent}]}),
    );
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","plan_id":plan["id"]}),
    );
    let p = path(&s);
    let updated = action(
        t,
        &p,
        "price_intervals",
        json!({"add_adjustments":[{
            "start_date":"start_of_term","adjustment":{"adjustment_type":"percentage_discount",
            "percentage_discount":0.5,"filters":[{"field":"price_type","operator":"includes","values":["usage"]}]}
        }]}),
    );
    assert_eq!(get(t, &p), updated);
    let prices = &updated["price_intervals"];
    assert_eq!(prices[0]["price"]["price_type"], "fixed_price");
    assert_eq!(prices[1]["price"]["price_type"], "usage_price");
    assert_eq!(
        prices[1]["price"]["billable_metric"]["id"],
        "metric_synthetic"
    );
    assert_eq!(prices[2]["price"]["price_type"], "composite_price");
    assert!(prices[2]["price"]["billable_metric"].is_null());
    let expected = json!([prices[1]["id"]]);
    assert_eq!(
        updated["adjustment_intervals"][0]["applies_to_price_interval_ids"],
        expected
    );
    assert_eq!(
        updated["discount_intervals"][0]["applies_to_price_interval_ids"],
        expected
    );
}

#[test]
fn boundary_unmatched_pricing_unit_cannot_reduce_charge() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("unit.db");
    let c = client(Some(&db), json!({"clock":"2026-04-01T00:00:00Z"}));
    let t = &c.twin;
    basic(t);
    let s = subscribe(t, "A");
    let p = path(&s);
    let before = action(
        t,
        &p,
        "update_fixed_fee_quantity",
        json!({
        "price_id":s["price_intervals"][0]["price"]["id"],"quantity":2,"effective_date":"2026-04-16"}),
    );
    let amount = || {
        let terms = subscriptions::load(&snapshot(&db), s["id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        subscriptions::billing::unit_deltas(&terms).unwrap()[0]["amount"].clone()
    };
    assert_eq!(amount(), "30");
    let result=t.call(&format!("{p}/price_intervals"),Options{
        method:"POST",body:Some(json!({"add_adjustments":[{
            "start_date":"2026-04-01","adjustment":{"adjustment_type":"percentage_discount",
            "percentage_discount":0.5,"filters":[{"field":"currency","operator":"includes","values":["USD"]},
                {"field":"pricing_unit_id","operator":"includes","values":["nonexistent-unit"]}]}
        }]})),..Default::default()
    });
    let row = get(t, &p);
    if result.status == 400 {
        assert_eq!(row, before);
    } else {
        assert_eq!(result.status, 200, "{}", result.body);
        assert_eq!(row, result.body);
        let targets = &row["adjustment_intervals"][0]["applies_to_price_interval_ids"];
        assert_eq!(targets, &json!([]));
    }
    assert_eq!(amount(), "30");
}

#[test]
fn boundary_invalid_trial_extension_preserves_switch_and_cancellation_on_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("shift.db");
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    let id = basic(t);
    plan(t, &id, "B");
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"A","trial_duration_days":10}),
    );
    let p = path(&s);
    action(
        t,
        &p,
        "schedule_plan_change",
        json!({"external_plan_id":"B","change_option":"requested_date",
        "change_date":s["trial_info"]["end_date"],"billing_cycle_alignment":"plan_change_date"}),
    );
    let before = action(
        t,
        &p,
        "cancel",
        json!({"cancel_option":"requested_date","cancellation_date":"2026-05-01"}),
    );
    let sched = format!("{p}/schedule");
    let history = get(t, &sched);
    bad(
        t,
        &p,
        "update_trial",
        json!({"trial_end_date":"2026-03-11T00:00:01Z","shift":true}),
    );
    drop(c);
    let reopened = client(Some(&db), json!({}));
    assert_eq!(get(&reopened.twin, &p), before);
    assert_eq!(get(&reopened.twin, &sched), history);
    advance(&reopened, "2026-03-11T00:00:00Z");
    let switched = get(&reopened.twin, &p);
    assert_eq!(switched["plan"]["name"], "B");
    assert_eq!(switched["billing_cycle_day"], 11);
    assert_eq!(switched["end_date"], "2026-05-01T00:00:00Z");
}
