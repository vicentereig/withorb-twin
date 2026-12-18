//! SUBSCRIPTIONS-01..07. All inputs are synthetic. Exact problem text,
//! clock, private catalog seed and omitted trigger time are local choices.
use super::*;
#[path = "../vcr/strict.rs"]
mod strict;

fn reads(t: &Twin, p: &str) -> Value {
    let details = get(t, p);
    let schedule = get(t, &format!("{p}/schedule"));
    let invoices = get(t, "/invoices");
    let drafts = get(t, "/invoices?status=draft");
    assert_eq!(drafts["pagination_metadata"]["has_more"], false);
    assert_eq!(schedule["pagination_metadata"]["has_more"], false);
    assert_eq!(invoices["pagination_metadata"]["has_more"], false);
    // The wire order is by creation timestamp. Check adjacency in service order.
    let mut rows = data(&schedule).clone();
    rows.sort_by_key(|r| {
        r["start_date"]
            .as_str()
            .unwrap()
            .parse::<orb_twin::runtime::Instant>()
            .unwrap()
    });
    assert_eq!(rows.first().unwrap()["start_date"], details["start_date"]);
    assert_eq!(rows.last().unwrap()["end_date"], details["end_date"]);
    for pair in rows.windows(2) {
        assert_eq!(pair[0]["end_date"], pair[1]["start_date"]);
    }
    json!({"details":details,"schedule":rows,"invoices":data(&invoices),"drafts":data(&drafts)})
}

fn checked(t: &Twin, result: Value) -> Value {
    let state = reads(t, &path(&result));
    assert_eq!(state["details"], result);
    state
}

fn write(t: &Twin, p: &str, op: &str, body: Value) -> Value {
    checked(t, action(t, p, op, body))
}

fn invalid(error: &Value, field: &str) {
    assert_eq!(
        error,
        &json!({"status":400,"title":"Invalid request","detail":"Invalid request",
        "type":"https://docs.withorb.com/reference/error-responses#400-request-validation-errors",
        "validation_errors":[format!("Invalid or missing {field}")]})
    );
}

fn rejected(t: &Twin, p: &str, op: &str, body: Value, field: &str) {
    let before = reads(t, p);
    invalid(&call(t, "POST", &format!("{p}/{op}"), body, 400), field);
    assert_eq!(reads(t, p), before);
}

fn metered(t: &Twin, id: &Value) -> Value {
    let metric = post(
        t,
        "/metrics",
        json!({"item_id":id,"name":"Calls","description":null,
        "sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
    );
    let mut price = usage(id);
    price["billable_metric_id"] = metric["id"].clone();
    price
}

fn report(t: &Twin, at: &str, units: u64) {
    assert_eq!(
        call(
            t,
            "POST",
            "/ingest",
            json!({"events":[{"event_name":"calls",
        "timestamp":at,"external_customer_id":"payer","idempotency_key":at,
        "properties":{"units":units}}]}),
            200
        ),
        json!({"validation_failed":[]})
    );
}

#[test]
fn rejected_create_replays_offline() {
    let tape = serde_json::from_str(include_str!("../parity/44/rejected.json")).unwrap();
    let plan = [
        (
            0,
            json!({"account":"synthetic","method":"POST","target":"/subscriptions","headers":{},
            "body":{"customer_id":"customer","external_customer_id":"payer","external_plan_id":"A"}}),
        ),
        (
            0,
            json!({"account":"synthetic","method":"GET","target":"/subscriptions","headers":{}}),
        ),
        (
            0,
            json!({"account":"synthetic","method":"GET","target":"/invoices","headers":{}}),
        ),
    ];
    let replies = strict::replay("SUBSCRIPTIONS-01", &tape, &plan).unwrap();
    invalid(&replies[0]["body"], "customer_id");
    for r in &replies[1..] {
        assert!(data(&r["body"]).is_empty());
    }
}

#[test]
fn keyed_default_plan_and_currency_are_committed_once() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let a = get(t, "/plans/external_plan_id/A");
    post(
        t,
        &format!("/plans/{}/versions", a["id"].as_str().unwrap()),
        json!({"version":2,"set_as_default":true,"replace_prices":[{
        "replaces_price_id":a["prices"][0]["id"],"price":unit(&id,"New fee")}]}),
    );
    let customer = "/customers/external_customer_id/payer";
    let payer = get(t, customer);
    let body = json!({"external_customer_id":"payer","external_plan_id":"A"});
    for (field, value) in [
        ("customer_id", payer["id"].clone()),
        ("currency", json!("EUR")),
    ] {
        let mut bad = body.clone();
        bad[field] = value;
        invalid(&call(t, "POST", "/subscriptions", bad, 400), field);
        assert_eq!(get(t, customer), payer);
        assert!(data(&get(t, "/subscriptions")).is_empty());
        assert!(data(&get(t, "/invoices")).is_empty());
    }
    let keyed = |body| {
        t.call(
            "/subscriptions",
            Options {
                method: "POST",
                body: Some(body),
                headers: &[("Idempotency-Key", "open")],
                ..Default::default()
            },
        )
    };
    let first = keyed(body.clone());
    assert_eq!(first.status, 201);
    assert_eq!(first.headers["idempotency-key"], "open");
    assert!(!first.headers.contains_key("idempotent-replayed"));
    let p = path(&first.body);
    let state = checked(t, first.body.clone());
    assert!(payer["currency"].is_null());
    assert_eq!(get(t, customer)["currency"], "USD");
    assert_eq!(first.body["plan"]["version"], 2);
    assert_eq!(first.body["plan"], get(t, "/plans/external_plan_id/A"));
    assert_eq!(state["invoices"].as_array().unwrap().len(), 1);
    let bill = &state["invoices"][0];
    assert_eq!(bill["currency"], "USD");
    assert_eq!(bill["total"], "60.00");
    assert_eq!(bill["line_items"].as_array().unwrap().len(), 1);
    let eur = plan_for_currency(t, &id, "EUR");
    invalid(
        &call(
            t,
            "POST",
            "/subscriptions",
            json!({"external_customer_id":"payer","plan_id":eur["id"]}),
            400,
        ),
        "currency",
    );
    assert_eq!(get(t, customer)["currency"], "USD");
    assert_eq!(reads(t, &p), state);
    advance(&c, "2026-03-02T23:59:59Z");
    let retry = keyed(body.clone());
    assert_eq!(retry.status, 201);
    assert_eq!(retry.headers["idempotency-key"], "open");
    assert_eq!(retry.headers["idempotent-replayed"], "true");
    assert_eq!(retry.body, first.body);
    assert_eq!(reads(t, &p), state);
    let mut different = body;
    different["name"] = json!("changed");
    let conflict = keyed(different);
    assert_eq!(conflict.status, 409);
    assert_eq!(
        conflict.body,
        json!({"status":409,"title":"Request key already in use",
        "detail":"Request key already in use","type":"https://docs.withorb.com/reference/error-responses#409-resource-conflict"})
    );
    strict::compare(
        "SUBSCRIPTIONS-01",
        6,
        "2026-03-02T23:59:59Z",
        &state,
        &reads(t, &p),
    )
    .unwrap();
    assert_eq!(get(t, "/subscriptions")["data"], json!([first.body]));
}

#[test]
fn leap_day_handoff_usage_costs_and_paged_metadata() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("leap.db");
    let settings = json!({"clock":"2024-01-30T09:00:00Z"});
    let c = client(Some(&db), settings.clone());
    let t = &c.twin;
    customer(t, "payer", "America/Los_Angeles");
    let id = item(t);
    let rate = metered(t, &id);
    post(
        t,
        "/plans",
        json!({"name":"A","external_plan_id":"A","currency":"USD","prices":[{"price":rate}]}),
    );
    let sub = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"A",
        "start_date":"2024-01-31T08:00:00Z","align_billing_with_subscription_start_date":true}),
    );
    let p = path(&sub);
    for v in [&sub, &sub["price_intervals"][0]] {
        assert_eq!(
            v.get("current_billing_period_start_date"),
            Some(&Value::Null)
        );
        assert_eq!(v.get("current_billing_period_end_date"), Some(&Value::Null));
    }
    assert!(
        checked(t, sub.clone())["invoices"]
            .as_array()
            .unwrap()
            .is_empty()
    );
    advance(&c, "2024-02-29T07:59:59Z");
    report(t, "2024-02-29T07:59:59Z", 2);
    drop(c);
    let c = client(Some(&db), settings);
    let t = &c.twin;
    advance(&c, "2024-02-29T08:00:00Z");
    report(t, "2024-02-29T08:00:00Z", 3);
    advance(&c, "2024-03-01T08:00:00Z");
    let active = get(t, &p);
    assert_eq!(active["status"], "active");
    assert_eq!(
        active["current_billing_period_end_date"],
        "2024-03-31T07:00:00Z"
    );
    let range = "timeframe_start=2024-02-28T08:00:00Z&timeframe_end=2024-03-01T08:00:00Z&view_mode=periodic";
    let metrics = get(t, &format!("{p}/usage?{range}&granularity=day"));
    let costs = get(t, &format!("{p}/costs?{range}"));
    let rows = metrics["data"][0]["usage"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(data(&costs).len(), 2);
    for (i, (quantity, total)) in [(2, "2.00"), (3, "3.00")].into_iter().enumerate() {
        assert_eq!(rows[i]["quantity"], quantity);
        assert_eq!(costs["data"][i]["total"], total);
        for field in ["timeframe_start", "timeframe_end"] {
            assert_eq!(rows[i][field], costs["data"][i][field]);
        }
    }
    assert_eq!(rows[1]["timeframe_start"], "2024-02-29T08:00:00Z");
    let updated = checked(
        t,
        call(
            t,
            "PUT",
            &p,
            json!({"net_terms":15,"metadata":{"a":"first","b":"keep"}}),
            200,
        ),
    );
    assert_eq!(
        updated["details"]["metadata"],
        json!({"a":"first","b":"keep"})
    );
    let removed = checked(t, call(t, "PUT", &p, json!({"metadata":{"a":null}}), 200));
    assert_eq!(removed["details"]["metadata"], json!({"b":"keep"}));
    assert_eq!(removed["details"]["net_terms"], 15);
    let other = subscribe(t, "A");
    checked(t, other.clone());
    for suffix in ["", "/summary"] {
        let url = format!("/subscriptions{suffix}?status[]=active&limit=1");
        let page = get(t, &url);
        let cursor = page["pagination_metadata"]["next_cursor"].as_str().unwrap();
        let last = get(t, &format!("{url}&cursor={cursor}"));
        for (page, id) in [(&page, &other["id"]), (&last, &sub["id"])] {
            assert_eq!(data(page).len(), 1);
            assert_eq!(page["data"][0]["id"], *id);
            assert_eq!(
                page["data"][0].get("price_intervals").is_some(),
                suffix.is_empty()
            );
        }
        assert_eq!(last["pagination_metadata"]["has_more"], false);
    }
}

#[test]
fn inherited_trial_skipped_only_by_explicit_zero() {
    // NewPlan has no trial_config field. Seed just this setting with the
    // process stopped, then make every subscription change over public HTTP.
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("trial.db");
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    customer(t, "payer", "UTC");
    let id = item(t);
    let price = metered(t, &id);
    post(
        t,
        "/plans",
        json!({"name":"A","external_plan_id":"A","currency":"USD",
        "prices":[{"price":price},{"price":unit(&id,"Advance")}]}),
    );
    drop(c);
    let mut seed = snapshot(&db);
    seed.resources.get_mut("catalog").unwrap()["plans"][0]["info"]["trial_config"]["trial_period"] =
        json!(2);
    assert_eq!(
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute(
                "UPDATE twin_v1 SET state=?1 WHERE label=''",
                [serde_json::to_vec(&seed).unwrap()]
            )
            .unwrap(),
        1
    );
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    c.ok(json!({"op":"checkpoint","label":"before"}));
    let trial = subscribe(t, "A");
    let p = path(&trial);
    assert_eq!(trial["trial_info"]["end_date"], "2026-03-03T00:00:00Z");
    assert_eq!(
        trial["price_intervals"][0]["price"]["price_type"],
        "usage_price"
    );
    assert_eq!(
        trial["price_intervals"][2]["start_date"],
        trial["trial_info"]["end_date"]
    );
    assert_eq!(checked(t, trial)["invoices"], json!([]));
    rejected(
        t,
        &p,
        "update_trial",
        json!({"trial_end_date":"2026-02-28T00:00:00Z"}),
        "trial_end_date",
    );
    report(t, "2026-03-01T00:00:00Z", 7);
    advance(&c, "2026-03-04T00:00:00Z");
    let state = reads(t, &p);
    let charges: Vec<_> = state["invoices"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|i| i["discount"]["discount_type"] == "trial")
        .collect();
    assert_eq!(charges.len(), 1);
    assert_eq!(charges[0]["subtotal"], "7.00");
    assert_eq!(charges[0]["total"], "0.00");
    assert_eq!(charges[0]["line_items"].as_array().unwrap().len(), 1);
    for days in [json!(0), json!(0.0)] {
        c.ok(json!({"op":"restore","label":"before"}));
        let skipped = post(
            t,
            "/subscriptions",
            json!({"external_customer_id":"payer","external_plan_id":"A","trial_duration_days":days}),
        );
        assert_eq!(
            skipped["trial_info"]["end_date"],
            Value::Null,
            "days={days}"
        );
        assert_eq!(checked(t, skipped)["invoices"][0]["total"], "60.00");
    }
}

fn ramp(t: &Twin, zone: &str) -> Value {
    customer(t, "payer", zone);
    let id = item(t);
    post(
        t,
        "/plans",
        json!({"name":"Ramp","external_plan_id":"Ramp","currency":"USD",
        "plan_phases":[{"order":1,"duration":2,"duration_unit":"monthly"},{"order":2,"duration":null}],
        "prices":[{"price":unit(&id,"First"),"plan_phase_order":1},{"price":unit(&id,"Next"),"plan_phase_order":2}]}),
    )
}

#[test]
fn omitted_trigger_matches_customer_date_across_spring_forward() {
    // Twin-only choice on a timed plan. The guide says "current time",
    // TriggerSubscriptionPhaseParams says today in the customer's zone.
    let c = client(None, json!({"clock":"2026-03-01T08:00:00Z"}));
    let t = &c.twin;
    let plan = ramp(t, "America/Los_Angeles");
    let s = subscribe(t, "Ramp");
    let p = path(&s);
    assert_eq!(checked(t, s)["details"]["active_plan_phase_order"], 1);
    // March 8 at 19:00 PDT. Midnight that day was still PST.
    advance(&c, "2026-03-09T02:00:00Z");
    c.ok(json!({"op":"checkpoint","label":"before_trigger"}));
    let omitted = write(t, &p, "trigger_phase", json!({}));
    let prices = &omitted["details"]["price_intervals"];
    assert_eq!(omitted["details"]["active_plan_phase_order"], 2);
    assert_eq!(prices[0]["end_date"], "2026-03-08T08:00:00Z");
    assert_eq!(prices[1]["start_date"], prices[0]["end_date"]);
    assert_eq!(prices[1]["price"]["id"], plan["prices"][1]["id"]);
    rejected(t, &p, "trigger_phase", json!({}), "phase");

    c.ok(json!({"op":"restore","label":"before_trigger"}));
    let dated = write(
        t,
        &p,
        "trigger_phase",
        json!({"effective_date":"2026-03-08"}),
    );
    assert_eq!(dated, omitted);
}

#[test]
fn dated_trigger_and_initial_phase_select_the_same_prices() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let plan = ramp(t, "UTC");
    let sub = subscribe(t, "Ramp");
    let p = path(&sub);
    assert_eq!(checked(t, sub)["details"]["active_plan_phase_order"], 1);
    let next = &plan["prices"][1]["id"];
    let triggered = write(
        t,
        &p,
        "trigger_phase",
        json!({"effective_date":"2026-04-01"}),
    );
    assert_eq!(triggered["details"]["active_plan_phase_order"], 1);
    assert_eq!(
        triggered["details"]["price_intervals"][1]["start_date"],
        "2026-04-01T00:00:00Z"
    );
    advance(&c, "2026-04-01T00:00:00Z");
    let live = reads(t, &p);
    assert_eq!(live["details"]["active_plan_phase_order"], 2);
    assert_eq!(live["details"]["price_intervals"][1]["price"]["id"], *next);
    for order in [json!(2), json!(2.0)] {
        let start = post(
            t,
            "/subscriptions",
            json!({"external_customer_id":"payer","plan_id":plan["id"],"initial_phase_order":order}),
        );
        assert_eq!(start["active_plan_phase_order"], 2, "order={order}");
        assert_eq!(
            checked(t, start)["details"]["price_intervals"][0]["price"]["id"],
            *next
        );
    }
    let before = reads(t, &p);
    let list = get(t, "/subscriptions");
    invalid(
        &call(
            t,
            "POST",
            "/subscriptions",
            json!({"external_customer_id":"payer","plan_id":plan["id"],"initial_phase_order":-1}),
            400,
        ),
        "initial_phase_order",
    );
    assert_eq!(get(t, "/subscriptions"), list);
    assert_eq!(reads(t, &p), before);
}

#[test]
fn edit_adjustment_boundary_and_reactivate_removed_price_atomically() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let foreign = get(t, "/plans/external_plan_id/A");
    let plan = post(
        t,
        "/plans",
        json!({"name":"B","currency":"USD",
        "prices":[{"price":unit(&id,"Seats")},{"price":metered(t,&id)},{"price":unit(&id,"Extra")}]}),
    );
    let prices = &plan["prices"];
    let discount = |rate: f64| json!({"adjustment_type":"percentage_discount","percentage_discount":rate,"applies_to_price_ids":[prices[0]["id"]]});
    let sub = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","plan_id":plan["id"],
        "replace_prices":[{"replaces_price_id":prices[0]["id"],"fixed_price_quantity":2}],
        "remove_prices":[{"price_id":prices[2]["id"]}],"add_adjustments":[{"adjustment":discount(0.25)}]}),
    );
    let p = path(&sub);
    for i in [0, 1] {
        assert_eq!(sub["price_intervals"][i]["price"]["id"], prices[i]["id"]);
    }
    assert_eq!(
        sub["price_intervals"][0]["price"]["fixed_price_quantity"],
        2
    );
    assert_eq!(checked(t, sub.clone())["invoices"][0]["total"], "90.00");
    let added = write(
        t,
        &p,
        "price_intervals",
        json!({
        "add":[{"price_id":prices[2]["id"],"start_date":"end_of_term"}],
        "edit_adjustments":[{"adjustment_interval_id":sub["adjustment_intervals"][0]["id"],"end_date":"end_of_term"}],
        "add_adjustments":[{"adjustment":discount(0.5),"start_date":"end_of_term"}]}),
    );
    let extra = &added["details"]["price_intervals"][2];
    let discounts = &added["details"]["adjustment_intervals"];
    assert_eq!(extra["price"]["id"], prices[2]["id"]);
    assert_eq!(extra["start_date"], "2026-04-01T00:00:00Z");
    assert_eq!(discounts[0]["end_date"], extra["start_date"]);
    assert_eq!(discounts[1]["start_date"], extra["start_date"]);
    assert_eq!(discounts[1]["adjustment"]["percentage_discount"], 0.5);
    let remove = json!({"price_interval_id":extra["id"],"end_date":extra["start_date"]});
    rejected(
        t,
        &p,
        "price_intervals",
        json!({"edit":[remove],
        "add":[{"price_id":foreign["prices"][0]["id"],"start_date":"end_of_term"}]}),
        "price_id",
    );
    let removed = write(t, &p, "price_intervals", json!({"edit":[remove]}));
    assert_eq!(
        removed["details"]["price_intervals"],
        sub["price_intervals"]
    );
    advance(&c, "2026-04-02T00:00:00Z");
    assert_eq!(reads(t, &p)["invoices"][0]["total"], "60.00");
}

#[test]
fn quantities_bill_at_cutover_and_clear_only_pending_transitions() {
    let c = client(None, json!({"clock":"2026-04-01T07:00:00Z"}));
    let t = &c.twin;
    customer(t, "payer", "America/Los_Angeles");
    let id = item(t);
    let plan = post(
        t,
        "/plans",
        json!({"name":"A","external_plan_id":"A","currency":"USD",
        "prices":[{"price":unit(&id,"Seats")},{"price":metered(t,&id)}]}),
    );
    let s = subscribe(t, "A");
    let p = path(&s);
    let fixed = &plan["prices"][0]["id"];
    let update = "update_fixed_fee_quantity";
    let clear = "unschedule_fixed_fee_quantity_updates";
    let initial = checked(t, s.clone());
    assert_eq!(initial["invoices"][0]["total"], "60.00");
    rejected(
        t,
        &p,
        update,
        json!({"price_id":plan["prices"][1]["id"],"quantity":3}),
        "price_id",
    );
    for day in ["2026-04-20", "2026-04-28"] {
        let change = write(
            t,
            &p,
            "price_intervals",
            json!({"edit":[{"price_interval_id":s["price_intervals"][0]["id"],
            "fixed_fee_quantity_transitions":[{"quantity":8,"effective_date":day}]}]}),
        );
        assert_eq!(change["invoices"], initial["invoices"]);
        assert_eq!(
            change["details"]["fixed_fee_quantity_schedule"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }
    advance(&c, "2026-04-26T07:00:00Z");
    let now = write(t, &p, update, json!({"price_id":fixed,"quantity":3}));
    // Two extra USD 60 seats for five remaining days out of thirty.
    assert_eq!(now["invoices"].as_array().unwrap().len(), 2);
    assert_eq!(now["invoices"][0]["total"], "20.00");
    let dated = write(
        t,
        &p,
        update,
        json!({"price_id":fixed,"quantity":4,"effective_date":"2026-04-27"}),
    );
    assert_eq!(
        dated["details"]["fixed_fee_quantity_schedule"][2]["start_date"],
        "2026-04-27T07:00:00Z"
    );
    assert_eq!(dated["invoices"], now["invoices"]);
    let next = write(
        t,
        &p,
        update,
        json!({"price_id":fixed,"quantity":9,"change_option":"upcoming_invoice"}),
    );
    assert_eq!(
        next["details"]["fixed_fee_quantity_schedule"][4]["start_date"],
        "2026-05-01T07:00:00Z"
    );
    advance(&c, "2026-04-27T06:59:59Z");
    assert_eq!(reads(t, &p)["invoices"], now["invoices"]);
    advance(&c, "2026-04-27T07:00:00Z");
    let midnight = reads(t, &p);
    assert_eq!(midnight["invoices"][0]["total"], "8.00");
    let cleared = write(t, &p, clear, json!({"price_id":fixed}));
    assert_eq!(cleared["invoices"], midnight["invoices"]);
    let schedule = cleared["details"]["fixed_fee_quantity_schedule"]
        .as_array()
        .unwrap();
    assert_eq!(schedule.len(), 3);
    assert_eq!(schedule[2]["quantity"], 4);
    rejected(t, &p, clear, json!({"price_id":fixed}), "price_id");
    advance(&c, "2026-05-02T07:00:00Z");
    assert_eq!(reads(t, &p)["invoices"][0]["total"], "240.00");
}

#[test]
fn integer_valued_version_pins_before_default_changes() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let b = plan(t, &id, "B");
    let other = plan(t, &id, "C");
    let v = format!("/plans/{}/versions", b["id"].as_str().unwrap());
    post(
        t,
        &v,
        json!({"version":2,"add_prices":[{"price":unit(&id,"Second")}],"set_as_default":true}),
    );
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"A","plan_version_number":1.0}),
    );
    let p = path(&s);
    assert_eq!(checked(t, s)["details"]["plan"]["version"], 1);
    let schedule = "schedule_plan_change";
    let change = |plan: &Value, at: &str| json!({"plan_id":plan["id"],"change_option":"requested_date","change_date":at});
    let may = "2026-05-01T00:00:00Z";
    let june = "2026-06-01T00:00:00Z";
    let july = "2026-07-01T00:00:00Z";
    let first = write(t, &p, schedule, change(&other, may));
    assert_eq!(first["schedule"][1]["plan"]["id"], other["id"]);
    let second = write(t, &p, schedule, change(&b, may));
    assert_eq!(second["schedule"].as_array().unwrap().len(), 2);
    assert_eq!(second["schedule"][1]["plan"]["id"], b["id"]);
    assert_eq!(second["schedule"][1]["start_date"], may);
    // The failed replacement must leave the already scheduled B intact.
    let mut invalid_version = change(&other, may);
    invalid_version["plan_version_number"] = json!(0.0);
    rejected(t, &p, schedule, invalid_version, "plan_version_number");
    post(
        t,
        &v,
        json!({"version":3,"add_prices":[{"price":unit(&id,"Third")}],"set_as_default":true}),
    );
    assert_eq!(get(t, "/plans/external_plan_id/B")["version"], 3);
    assert_eq!(reads(t, &p), second);
    c.ok(json!({"op":"checkpoint","label":"switch"}));
    advance(&c, may);
    let switched = reads(t, &p);
    assert_eq!(switched["details"]["plan"]["version"], 2);
    assert_eq!(switched["details"]["plan"]["id"], b["id"]);
    assert_eq!(switched["invoices"][0]["total"], "120.00");
    c.ok(json!({"op":"restore","label":"switch"}));
    let third = write(t, &p, schedule, change(&other, june));
    assert_eq!(third["schedule"].as_array().unwrap().len(), 3);
    let stop = |at: &str| json!({"cancel_option":"requested_date","cancellation_date":at});
    let ended = write(t, &p, "cancel", stop(july));
    assert_eq!(ended["schedule"][2]["end_date"], july);
    rejected(
        t,
        &p,
        schedule,
        change(&b, "2026-07-02T00:00:00Z"),
        "change_date",
    );
    let cleared = write(t, &p, "unschedule_pending_plan_changes", Value::Null);
    assert_eq!(cleared["schedule"].as_array().unwrap().len(), 1);
    assert_eq!(cleared["details"]["end_date"], july);
    c.ok(json!({"op":"restore","label":"switch"}));
    let cancelled = write(t, &p, "cancel", stop(may));
    assert_eq!(cancelled["schedule"].as_array().unwrap().len(), 1);
    advance(&c, may);
    assert_eq!(reads(t, &p)["details"]["status"], "ended");
    rejected(t, &p, "unschedule_cancellation", Value::Null, "end_date");
}

#[test]
fn inherited_and_edited_net_terms_accept_integer_valued_numbers() {
    let c = client(None, json!({}));
    let t = &c.twin;
    customer(t, "payer", "UTC");
    post(
        t,
        "/plans",
        json!({"external_plan_id":"A","name":"A","net_terms":10.0,
        "currency":"USD","prices":[{"price":unit(&item(t),"Seats")}]}),
    );
    let s = subscribe(t, "A");
    let p = path(&s);
    let first = checked(t, s);
    let updated = checked(t, call(t, "PUT", &p, json!({"net_terms":15.0}), 200));
    assert_eq!(first["details"]["net_terms"], 10);
    assert_eq!(first["invoices"][0]["due_date"], "2026-03-10T00:00:00Z");
    assert_eq!(updated["details"]["net_terms"], 15);
}

#[test]
fn end_of_quarter_cancellation_keeps_intervening_monthly_charges() {
    let c = client(None, json!({"clock":"2026-04-01T00:00:00Z"}));
    let t = &c.twin;
    customer(t, "payer", "UTC");
    let id = item(t);
    let mut quarterly = unit(&id, "Quarterly");
    quarterly["cadence"] = json!("quarterly");
    post(
        t,
        "/plans",
        json!({"name":"A","external_plan_id":"A","currency":"USD",
        "prices":[{"price":unit(&id,"Monthly")},{"price":quarterly}]}),
    );
    let s = subscribe(t, "A");
    let p = path(&s);
    let opening = checked(t, s);
    assert_eq!(opening["invoices"][0]["total"], "120.00");
    let scheduled = write(
        t,
        &p,
        "cancel",
        json!({"cancel_option":"end_of_subscription_term"}),
    );
    let end = "2026-07-01T00:00:00Z";
    assert_eq!(scheduled["details"]["end_date"], end);
    assert_eq!(scheduled["invoices"], opening["invoices"]);
    // The local fixed-only renewal worker runs one second after the cut.
    for (count, month) in [(2, "05"), (3, "06")] {
        advance(&c, &format!("2026-{month}-01T00:00:01Z"));
        let current = reads(t, &p);
        assert_eq!(current["details"]["status"], "active");
        assert_eq!(current["invoices"].as_array().unwrap().len(), count);
        assert_eq!(
            current["invoices"][0]["invoice_date"],
            format!("2026-{month}-01T00:00:00Z")
        );
        assert_eq!(current["invoices"][0]["total"], "60.00");
        assert_eq!(current["invoices"][0]["line_items"][0]["name"], "Monthly");
    }
    let june = reads(t, &p);
    advance(&c, "2026-07-01T00:00:01Z");
    let ended = reads(t, &p);
    assert_eq!(ended["details"]["status"], "ended");
    assert_eq!(ended["invoices"], june["invoices"]);
    assert_eq!(ended["drafts"], json!([]));
    rejected(t, &p, "unschedule_cancellation", Value::Null, "end_date");
}

#[test]
fn paid_cancellation_settles_usage_and_credits_the_unused_advance() {
    let c = client(None, json!({"clock":"2026-04-01T00:00:00Z"}));
    let t = &c.twin;
    customer(t, "payer", "UTC");
    let id = item(t);
    post(
        t,
        "/plans",
        json!({"name":"A","external_plan_id":"A","currency":"USD",
        "prices":[{"price":unit(&id,"Seats")},{"price":metered(t,&id)}]}),
    );
    let s = subscribe(t, "A");
    let p = path(&s);
    let opening = checked(t, s);
    let bill = &opening["invoices"][0];
    assert_eq!(bill["total"], "60.00");
    let url = format!("/invoices/{}", bill["id"].as_str().unwrap());
    action(
        t,
        &url,
        "mark_paid",
        json!({"payment_received_date":"2026-04-01"}),
    );
    assert_eq!(get(t, &url)["status"], "paid");
    report(t, "2026-04-01T00:00:00Z", 7);
    advance(&c, "2026-04-11T00:00:00Z");
    rejected(
        t,
        &p,
        "cancel",
        json!({"cancel_option":"requested_date","cancellation_date":"2026-04-01T00:00:00Z"}),
        "billing",
    );
    rejected(
        t,
        &p,
        "cancel",
        json!({"cancel_option":"immediate","allow_invoice_credit_or_void":false}),
        "billing",
    );
    assert_eq!(
        get(t, "/customers/external_customer_id/payer")["balance"],
        "0.00"
    );
    let ended = write(t, &p, "cancel", json!({"cancel_option":"immediate"}));
    assert_eq!(ended["details"]["status"], "ended");
    assert_eq!(ended["details"]["end_date"], "2026-04-11T00:00:00Z");
    assert_eq!(get(t, &url)["credit_notes"][0]["total"], "40.00");
    assert_eq!(ended["details"]["customer"]["balance"], "40.00");
    assert_eq!(ended["drafts"].as_array().unwrap().len(), 1);
    assert_eq!(ended["drafts"][0]["total"], "7.00");
    assert_eq!(ended["drafts"][0]["line_items"][0]["name"], "Calls");
    advance(&c, "2026-04-12T00:00:00Z");
    let settled = reads(t, &p);
    assert_eq!(settled["invoices"].as_array().unwrap().len(), 2);
    assert_eq!(settled["invoices"][0]["id"], ended["drafts"][0]["id"]);
    assert_eq!(settled["invoices"][0]["status"], "paid");
    assert_eq!(settled["invoices"][0]["amount_due"], "0.00");
    assert_eq!(settled["details"]["customer"]["balance"], "33.00");
    assert_eq!(settled["drafts"], json!([]));
    assert_eq!(
        get(t, "/customers/external_customer_id/payer")["balance"],
        "33.00"
    );
    rejected(t, &p, "unschedule_cancellation", Value::Null, "end_date");
}

#[test]
fn uncancel_discards_future_phase_and_original_end() {
    let c = client(None, json!({}));
    let t = &c.twin;
    ramp(t, "UTC");
    let s = subscribe(t, "Ramp");
    let p = path(&s);
    assert_eq!(
        checked(t, s)["details"]["price_intervals"][0]["end_date"],
        "2026-05-01T00:00:00Z"
    );
    let scheduled = write(
        t,
        &p,
        "cancel",
        json!({"cancel_option":"requested_date","cancellation_date":"2026-04-01T00:00:00Z"}),
    );
    assert_eq!(
        scheduled["details"]["price_intervals"][0]["end_date"],
        "2026-04-01T00:00:00Z"
    );
    let restored = write(t, &p, "unschedule_cancellation", Value::Null);
    assert_eq!(restored["details"]["end_date"], Value::Null);
    assert_eq!(
        restored["details"]["price_intervals"][0]["end_date"],
        Value::Null
    );
    assert_eq!(
        restored["details"]["price_intervals"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    advance(&c, "2026-05-01T00:00:00Z");
    let live = reads(t, &p);
    assert_eq!(live["details"]["active_plan_phase_order"], 1);
    assert_eq!(live["invoices"][0]["line_items"][0]["name"], "First");
}

#[test]
fn shift_omission_keeps_the_next_assignment_and_rejects_trial_overrun() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let b = plan(t, &id, "B");
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"A","trial_duration_days":3}),
    );
    let p = path(&s);
    checked(t, s);
    let scheduled = write(
        t,
        &p,
        "schedule_plan_change",
        json!({"plan_id":b["id"],"change_option":"requested_date",
        "change_date":"2026-05-01T00:00:00Z"}),
    );
    assert_eq!(
        scheduled["schedule"][1]["start_date"],
        "2026-05-01T00:00:00Z"
    );
    rejected(
        t,
        &p,
        "update_trial",
        json!({"trial_end_date":"2026-05-01T00:00:01Z","shift":true}),
        "trial_end_date",
    );
    c.ok(json!({"op":"checkpoint","label":"shift"}));
    for (shift, date) in [
        (false, "2026-05-01T00:00:00Z"),
        (true, "2026-05-03T00:00:00Z"),
    ] {
        let mut body = json!({"trial_end_date":"2026-03-06T00:00:00Z"});
        if shift {
            c.ok(json!({"op":"restore","label":"shift"}));
            body["shift"] = json!(true);
        }
        let state = write(t, &p, "update_trial", body);
        assert_eq!(state["schedule"][1]["start_date"], date);
        assert_eq!(state["details"]["price_intervals"][1]["start_date"], date);
        assert_eq!(
            state["details"]["price_intervals"][0]["start_date"],
            "2026-03-06T00:00:00Z"
        );
        assert_eq!(state["invoices"], json!([]));
    }
}

#[test]
fn upcoming_cancellation_never_charges_and_backdating_revises_draft_in_place() {
    let c = client(None, json!({"clock":"2026-03-31T00:00:00Z"}));
    let t = &c.twin;
    basic(t);
    let start = "2026-04-01T00:00:00Z";
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"A",
        "start_date":start,"auto_issuance":false}),
    );
    let p = path(&s);
    assert_eq!(checked(t, s)["details"]["status"], "upcoming");
    let backdate =
        json!({"cancel_option":"requested_date","cancellation_date":"2026-04-11T00:00:00Z"});
    rejected(t, &p, "cancel", backdate.clone(), "cancellation_date");
    rejected(
        t,
        &p,
        "cancel",
        json!({"cancel_option":"end_of_subscription_term"}),
        "cancellation_date",
    );
    c.ok(json!({"op":"checkpoint","label":"upcoming"}));
    let stopped = write(t, &p, "cancel", json!({"cancel_option":"immediate"}));
    assert_eq!(stopped["details"]["end_date"], start);
    advance(&c, "2026-04-15T00:00:00Z");
    let empty = reads(t, &p);
    assert_eq!(empty["invoices"], json!([]));
    assert_eq!(empty["drafts"], json!([]));
    c.ok(json!({"op":"restore","label":"upcoming"}));
    advance(&c, "2026-04-15T00:00:00Z");
    let before = reads(t, &p);
    assert_eq!(before["drafts"][0]["total"], "60.00");
    let revised = write(t, &p, "cancel", backdate);
    assert_eq!(revised["drafts"].as_array().unwrap().len(), 1);
    assert_eq!(revised["drafts"][0]["id"], before["drafts"][0]["id"]);
    assert_eq!(revised["drafts"][0]["total"], "20.00");
    assert_eq!(revised["invoices"], json!([]));
    rejected(t, &p, "unschedule_cancellation", Value::Null, "end_date");
}
