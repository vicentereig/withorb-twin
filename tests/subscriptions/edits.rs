use super::*;

#[test]
fn split_reused_price_keeps_interval_discount_local() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("split.db");
    let settings = json!({"clock":"2026-04-01T00:00:00Z"});
    let c = client(Some(&db), settings.clone());
    let t = &c.twin;
    let id = basic(t);
    let s = subscribe(t, "A");
    let p = path(&s);
    let mut extra = unit(&id, "Bonus");
    extra["currency"] = json!("USD");
    let addon = post(t, "/prices", extra);
    let first = action(
        t,
        &p,
        "price_intervals",
        json!({"add":[{
            "price_id":addon["id"], "start_date":"2026-04-01",
            "minimum_amount":1, "maximum_amount":100,
            "discounts":[{"discount_type":"percentage","percentage_discount":0.5}]
        }]}),
    );
    let original = &first["price_intervals"][1]["id"];
    assert_eq!(
        first["discount_intervals"][0]["applies_to_price_interval_ids"],
        json!([original])
    );
    let second = action(
        t,
        &p,
        "price_intervals",
        json!({
            "edit":[{"price_interval_id":original,"end_date":"2026-04-16"}],
            "add":[{"price_id":addon["id"],"start_date":"2026-04-16"}]
        }),
    );
    drop(c);
    let reopened = client(Some(&db), settings);
    assert_eq!(get(&reopened.twin, &p), second);
    let added = &second["price_intervals"][2]["id"];
    assert_ne!(original, added);
    for key in [
        "discount_intervals",
        "minimum_intervals",
        "maximum_intervals",
    ] {
        assert_eq!(second[key][0]["end_date"], "2026-04-16T00:00:00Z");
        assert_eq!(
            second[key][0]["applies_to_price_interval_ids"],
            json!([original])
        );
    }
    let terms = subscriptions::load(&snapshot(&db), s["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    let deltas = subscriptions::billing::unit_deltas(&terms).unwrap();
    let charge = deltas
        .iter()
        .find(|row| row["price_interval_id"] == *added)
        .unwrap();
    assert_eq!(deltas.len(), 2);
    assert_eq!(deltas[0]["amount"], "-15");
    assert_eq!(charge["amount"], "30");

    // Even if the adjustment windows overlap both prices, only an independent
    // price-wide discount can target both interval IDs.
    let edits = second["adjustment_intervals"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| json!({"adjustment_interval_id":a["id"], "end_date":null}))
        .collect::<Vec<_>>();
    let both = action(
        &reopened.twin,
        &p,
        "price_intervals",
        json!({
            "edit_adjustments":edits,
            "add_adjustments":[{"start_date":"2026-04-01","adjustment":{
                "adjustment_type":"percentage_discount","percentage_discount":0.1,
                "applies_to_price_ids":[addon["id"]],"is_invoice_level":false
            }}]
        }),
    );
    let rows = both["adjustment_intervals"].as_array().unwrap();
    assert_eq!(rows.len(), 4);
    for row in &rows[..3] {
        assert!(row["end_date"].is_null());
        assert_eq!(row["applies_to_price_interval_ids"], json!([original]));
    }
    assert_eq!(
        rows[3]["applies_to_price_interval_ids"],
        json!([original, added])
    );
    let terms = subscriptions::load(&snapshot(&db), s["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    let deltas = subscriptions::billing::unit_deltas(&terms).unwrap();
    assert_eq!(deltas[0]["amount"], "-13.5");
    assert_eq!(deltas[1]["amount"], "27");
    let removed = action(
        &reopened.twin,
        &p,
        "price_intervals",
        json!({
            "edit":[{"price_interval_id":original,"end_date":"2026-04-01"}],
            "edit_adjustments":[{"adjustment_interval_id":rows[0]["id"],"end_date":"2026-04-01"}]
        }),
    );
    assert_eq!(removed["adjustment_intervals"].as_array().unwrap().len(), 1);
    assert_eq!(
        removed["discount_intervals"][0]["applies_to_price_interval_ids"],
        json!([added])
    );
}

#[test]
fn shift_respects_explicit_plan_change_alignment() {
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
    action(
        t,
        &p,
        "schedule_plan_change",
        json!({"external_plan_id":"B","change_option":"requested_date",
        "change_date":s["trial_info"]["end_date"],"billing_cycle_alignment":"plan_change_date"}),
    );
    action(
        t,
        &p,
        "update_trial",
        json!({"trial_end_date":"2026-03-05T00:00:00Z","shift":true}),
    );
    advance(&c, "2026-03-05T00:00:00Z");
    let b = get(t, &p);
    assert_eq!(b["plan"]["name"], "B");
    assert_eq!(
        b["current_billing_period_start_date"],
        "2026-03-05T00:00:00Z"
    );
    assert_eq!(b["billing_cycle_day"], 5);
    assert_eq!(b["price_intervals"][0]["billing_cycle_day"], 5);
    assert_eq!(b["current_billing_period_end_date"], "2026-04-05T00:00:00Z");
}

#[test]
fn invalid_switch_preserves_paid_terms_and_cancellation() {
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
    action(
        t,
        &p,
        "schedule_plan_change",
        json!({"external_plan_id":"B","change_option":"requested_date","change_date":s["trial_info"]["end_date"]}),
    );
    let scheduled = action(
        t,
        &p,
        "cancel",
        json!({"cancel_option":"requested_date","cancellation_date":"2026-05-01"}),
    );
    let history = get(t, &format!("{p}/schedule"));
    bad(
        t,
        &p,
        "schedule_plan_change",
        json!({"external_plan_id":"B","plan_version_number":99,"change_option":"requested_date","change_date":"2026-03-08"}),
    );
    assert_eq!(get(t, &p), scheduled);
    assert_eq!(get(t, &format!("{p}/schedule")), history);
    let restored = action(t, &p, "unschedule_pending_plan_changes", Value::Null);
    assert_eq!(restored["end_date"], "2026-05-01T00:00:00Z");
    assert_eq!(
        restored["price_intervals"][0]["id"],
        s["price_intervals"][0]["id"]
    );
    assert_eq!(
        restored["price_intervals"][0]["start_date"],
        s["trial_info"]["end_date"]
    );
    assert_eq!(
        restored["price_intervals"][0]["end_date"],
        restored["end_date"]
    );
}

#[test]
fn shift_respects_explicit_phase_alignment() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let plan = post(
        t,
        "/plans",
        json!({"name":"Ramp","currency":"USD",
        "plan_phases":[{"order":1,"duration":1,"duration_unit":"monthly"},
            {"order":2,"duration":null,"align_billing_with_phase_start_date":true}],
        "prices":[{"price":unit(&id,"Early"),"plan_phase_order":1},
            {"price":unit(&id,"Late"),"plan_phase_order":2}]}),
    );
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","plan_id":plan["id"],"trial_duration_days":3}),
    );
    let p = path(&s);
    assert_eq!(
        s["price_intervals"][1]["start_date"],
        "2026-04-01T00:00:00Z"
    );
    action(
        t,
        &p,
        "update_trial",
        json!({"trial_end_date":"2026-03-06T00:00:00Z","shift":true}),
    );
    advance(&c, "2026-04-03T00:00:00Z");
    let r = get(t, &p);
    assert_eq!(r["active_plan_phase_order"], 2);
    assert_eq!(
        r["price_intervals"][1]["start_date"],
        "2026-04-03T00:00:00Z"
    );
    assert_eq!(r["billing_cycle_day"], 3);
    assert_eq!(r["price_intervals"][1]["billing_cycle_day"], 3);
    assert_eq!(r["current_billing_period_end_date"], "2026-05-03T00:00:00Z");
}

#[test]
fn shifted_switch_uses_local_date_and_preserves_pinned_anchors_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("anchors.db");
    let settings = json!({"clock":"2026-03-01T08:00:00Z"});
    let c = client(Some(&db), settings.clone());
    let t = &c.twin;
    customer(t, "payer", "America/Los_Angeles");
    let id = item(t);
    plan(t, &id, "A");
    plan(t, &id, "B");
    let existing = json!({"day":11,"month":3,"year":2026});
    let custom = json!({"day":19,"month":7,"year":2025});
    // The old switch and inherited day both equal 11. Only the policy can
    // distinguish the anchor that should follow the new local start.
    let mut cases = vec![];
    for (policy, expected) in [
        (
            json!({"billing_cycle_alignment":"unchanged"}),
            existing.clone(),
        ),
        (json!({"billing_cycle_anchor_configuration":custom}), custom),
        (
            json!({"billing_cycle_alignment":"start_of_month"}),
            json!({"day":1,"month":3,"year":2026}),
        ),
        (
            json!({"billing_cycle_alignment":"plan_change_date"}),
            json!({"day":4,"month":3,"year":2026}),
        ),
        (
            json!({"align_billing_with_plan_change_date":true}),
            json!({"day":4,"month":3,"year":2026}),
        ),
    ] {
        let s = post(
            t,
            "/subscriptions",
            json!({
                "external_customer_id":"payer","external_plan_id":"A","trial_duration_days":10,
                "billing_cycle_anchor_configuration":existing
            }),
        );
        let p = path(&s);
        let mut change = json!({"external_plan_id":"B","change_option":"requested_date",
            "change_date":s["trial_info"]["end_date"]});
        change
            .as_object_mut()
            .unwrap()
            .extend(policy.as_object().unwrap().clone());
        action(t, &p, "schedule_plan_change", change);
        cases.push((p, expected));
    }
    drop(c);
    let c = client(Some(&db), settings);
    // March 4 at 22:00 in LA, after midnight UTC. The next local midnight
    // on day four is in daylight time.
    let at = "2026-03-05T06:00:00Z";
    for (p, _) in &cases {
        action(
            &c.twin,
            p,
            "update_trial",
            json!({"trial_end_date":at,"shift":true}),
        );
    }
    advance(&c, at);
    for (p, expected) in cases {
        let row = get(&c.twin, &p);
        assert_eq!(row["plan"]["name"], "B");
        assert_eq!(row["billing_cycle_anchor_configuration"], expected);
        assert_eq!(
            row["price_intervals"][0]["billing_cycle_day"],
            expected["day"]
        );
        if expected["day"] == 4 {
            assert_eq!(
                row["current_billing_period_end_date"],
                "2026-04-04T07:00:00Z"
            );
        }
    }
}

#[test]
fn shifted_phases_inherit_previous_alignment_unless_price_day_was_edited() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let plan = post(
        t,
        "/plans",
        json!({
            "name":"Steps","currency":"USD",
            "plan_phases":[
                {"order":1,"duration":1,"duration_unit":"monthly"},
                {"order":2,"duration":1,"duration_unit":"monthly","align_billing_with_phase_start_date":true},
                {"order":3,"duration":null}
            ],
            "prices":[{"price":unit(&id,"One"),"plan_phase_order":1},
                      {"price":unit(&id,"Two"),"plan_phase_order":2},
                      {"price":unit(&id,"Three"),"plan_phase_order":3}]
        }),
    );
    let body = json!({
        "external_customer_id":"payer","plan_id":plan["id"],"trial_duration_days":3,
        "add_prices":[{"price":unit(&id,"Extra"),"plan_phase_order":2,"start_date":"2026-04-09T00:00:00Z"}]
    });
    let s = post(t, "/subscriptions", body.clone());
    let p = path(&s);
    action(
        t,
        &p,
        "price_intervals",
        json!({"edit":[{
            "price_interval_id":s["price_intervals"][3]["id"],"billing_cycle_day":16
        }]}),
    );
    let shifted = action(
        t,
        &p,
        "update_trial",
        json!({"trial_end_date":"2026-03-06T00:00:00Z","shift":true}),
    );
    let prices = &shifted["price_intervals"];
    assert_eq!(prices[0]["billing_cycle_day"], 1);
    assert_eq!(prices[1]["billing_cycle_day"], 3);
    assert_eq!(prices[2]["start_date"], "2026-04-11T00:00:00Z");
    assert_eq!(prices[2]["billing_cycle_day"], 3);
    assert_eq!(prices[3]["billing_cycle_day"], 16);
    let manual = post(t, "/subscriptions", body);
    advance(&c, "2026-03-12T00:00:00Z");
    let triggered = action(t, &path(&manual), "trigger_phase", json!({}));
    assert_eq!(triggered["billing_cycle_day"], 12);
    for row in &triggered["price_intervals"].as_array().unwrap()[1..] {
        assert_eq!(row["billing_cycle_day"], 12);
    }
    advance(&c, "2026-05-03T00:00:00Z");
    let row = get(t, &p);
    assert_eq!(row["active_plan_phase_order"], 3);
    assert_eq!(row["billing_cycle_day"], 3);
    assert_eq!(
        row["price_intervals"][3]["current_billing_period_end_date"],
        "2026-05-16T00:00:00Z"
    );
}
