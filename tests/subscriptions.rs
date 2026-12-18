//! Offline synthetic scenarios against the production service and SQLite.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "subscriptions/edits.rs"]
mod edits;
#[path = "subscriptions/parity_44.rs"]
mod parity_44;
#[path = "subscriptions/regressions.rs"]
mod regressions;
#[path = "subscriptions/targeting.rs"]
mod targeting;
use common::{Options, Twin};
use control::Client;
use orb_twin::{runtime::State, subscriptions};
use serde_json::{Value, json};
use std::path::Path;

fn client(db: Option<&Path>, settings: Value) -> Client {
    let c = Client::launch(
        db,
        json!({"run":"terms","account":"synthetic","mode":"test"}),
    );
    c.ok(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
    c
}
fn snapshot(db: &Path) -> State {
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let data: Vec<u8> = conn
        .query_row("SELECT state FROM twin_v1 WHERE label=''", [], |r| r.get(0))
        .unwrap();
    serde_json::from_slice(&data).unwrap()
}
fn call(t: &Twin, method: &str, path: &str, body: Value, status: u16) -> Value {
    let r = t.call(
        path,
        Options {
            method,
            body: (!body.is_null()).then_some(body),
            ..Default::default()
        },
    );
    assert_eq!(r.status, status, "{method} {path} {}", r.body);
    r.body
}
fn post(t: &Twin, path: &str, body: Value) -> Value {
    call(t, "POST", path, body, 201)
}
fn get(t: &Twin, path: &str) -> Value {
    call(t, "GET", path, Value::Null, 200)
}
fn action(t: &Twin, path: &str, op: &str, body: Value) -> Value {
    call(t, "POST", &format!("{path}/{op}"), body, 200)
}
fn bad(t: &Twin, path: &str, op: &str, body: Value) {
    call(t, "POST", &format!("{path}/{op}"), body, 400);
}
fn advance(c: &Client, to: &str) {
    c.ok(json!({"op":"advance","to":to}));
}
fn path(s: &Value) -> String {
    format!("/subscriptions/{}", s["id"].as_str().unwrap())
}
fn customer(t: &Twin, alias: &str, zone: &str) -> Value {
    post(
        t,
        "/customers",
        json!({"name":"Synthetic","email":"customer@example.invalid","timezone":zone,"external_customer_id":alias}),
    )
}
fn item(t: &Twin) -> Value {
    post(t, "/items", json!({"name":"Test"}))["id"].clone()
}
fn unit(id: &Value, name: &str) -> Value {
    json!({"model_type":"unit","name":name,"item_id":id,"cadence":"monthly","unit_config":{"unit_amount":"60"},"fixed_price_quantity":1,"billed_in_advance":true})
}
fn usage(id: &Value) -> Value {
    json!({"model_type":"unit","name":"Calls","item_id":id,"cadence":"monthly","unit_config":{"unit_amount":"1"},"billable_metric_id":"metric_synthetic"})
}
fn plan(t: &Twin, id: &Value, name: &str) -> Value {
    post(
        t,
        "/plans",
        json!({"name":name,"external_plan_id":name,"currency":"USD","prices":[{"price":unit(id,name)}]}),
    )
}
fn subscribe(t: &Twin, name: &str) -> Value {
    post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":name}),
    )
}
fn basic(t: &Twin) -> Value {
    customer(t, "payer", "UTC");
    let id = item(t);
    plan(t, &id, "A");
    id
}
fn data(row: &Value) -> &Vec<Value> {
    row["data"].as_array().unwrap()
}

#[test]
fn local_leap_renewals_restart_summary_and_currency() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("calendar.db");
    let settings = json!({"clock":"2024-01-30T09:00:00Z"});
    let c = client(Some(&db), settings.clone());
    let t = &c.twin;
    customer(t, "payer", "America/Los_Angeles");
    plan(t, &item(t), "A");
    let mut body = json!({"external_customer_id":"payer","external_plan_id":"A","start_date":"2024-01-31T08:00:00Z","align_billing_with_subscription_start_date":true,"currency":"EUR"});
    call(t, "POST", "/subscriptions", body.clone(), 400);
    assert!(get(t, "/customers/external_customer_id/payer")["currency"].is_null());
    body["currency"] = Value::Null;
    let r = post(t, "/subscriptions", body);
    assert_eq!(r["customer"]["currency"], "USD");
    assert_eq!(r["status"], "upcoming");
    assert!(r["current_billing_period_start_date"].is_null());
    let p = path(&r);
    drop(c);
    let c = client(Some(&db), settings);
    let t = &c.twin;
    for (start, end) in [
        ("2024-01-31T08:00:00Z", "2024-02-29T08:00:00Z"),
        ("2024-02-29T08:00:00Z", "2024-03-31T07:00:00Z"),
        ("2024-03-31T07:00:00Z", "2024-04-30T07:00:00Z"),
    ] {
        advance(&c, start);
        let row = get(t, &p);
        assert_eq!(row["billing_cycle_day"], 31);
        for x in [&row, &row["price_intervals"][0]] {
            assert_eq!(x["current_billing_period_start_date"], start);
            assert_eq!(x["current_billing_period_end_date"], end);
        }
    }
    let second = subscribe(t, "A");
    for extra in ["", "/summary"] {
        let url = format!(
            "/subscriptions{extra}?status[]=active&status[]=ended&external_customer_id[]=payer&limit=1"
        );
        let page = get(t, &url);
        assert_eq!(page["data"][0]["id"], second["id"]);
        assert_eq!(
            page["data"][0].get("price_intervals").is_some(),
            extra.is_empty()
        );
        let next = page["pagination_metadata"]["next_cursor"].as_str().unwrap();
        assert_eq!(
            get(t, &format!("{url}&cursor={next}"))["data"][0]["id"],
            r["id"]
        );
    }
}

#[test]
fn atomic_trial_edit_and_manual_phase() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let plan = post(
        t,
        "/plans",
        json!({"name":"Ramp","currency":"USD",
        "plan_phases":[{"order":1,"duration":2,"duration_unit":"monthly"},{"order":2,"duration":null}],
        "prices":[{"price":usage(&id),"plan_phase_order":1},{"price":unit(&id,"Early"),"plan_phase_order":1},{"price":unit(&id,"Late"),"plan_phase_order":2}]}),
    );
    let r = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","plan_id":plan["id"],"trial_duration_days":3}),
    );
    let p = path(&r);
    let trial = &r["price_intervals"][0];
    assert_eq!(trial["price"]["price_type"], "usage_price");
    assert_eq!(trial["end_date"], "2026-03-04T00:00:00Z");
    let mut addon = unit(&id, "Extra");
    addon["currency"] = json!("USD");
    addon["external_price_id"] = json!("extra");
    let add = json!({"start_date":"2026-03-05","price":addon});
    bad(
        t,
        &p,
        "price_intervals",
        json!({"add":[add],"edit":[{"price_interval_id":trial["id"],"filter":"true"}]}),
    );
    assert_eq!(get(t, &p), r);
    assert_eq!(t.get("/prices/external_price_id/extra").status, 404);
    bad(
        t,
        &p,
        "price_intervals",
        json!({"add":[{"start_date":"2026-03-03","price":addon}]}),
    );
    let after = action(
        t,
        &p,
        "price_intervals",
        json!({"edit":[{"price_interval_id":r["price_intervals"][1]["id"],"filter":"true"}]}),
    );
    assert_eq!(after["price_intervals"][1]["filter"], "true");
    advance(&c, "2026-03-06T09:00:00Z");
    let triggered = action(t, &p, "trigger_phase", json!({}));
    assert_eq!(triggered["active_plan_phase_order"], 2);
    let live: Vec<_> = triggered["price_intervals"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|x| !x["current_billing_period_start_date"].is_null())
        .collect();
    assert_eq!(live.len(), 1);
    assert_eq!(live[0]["price"]["id"], plan["prices"][2]["id"]);
    assert_eq!(live[0]["start_date"], "2026-03-06T00:00:00Z");
    bad(t, &p, "trigger_phase", json!({}));
}

#[test]
fn pin_survives_default_change_cancel_and_unschedule() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let b = plan(t, &id, "B");
    let versions = format!("/plans/{}/versions", b["id"].as_str().unwrap());
    post(
        t,
        &versions,
        json!({"version":2,"add_prices":[{"price":unit(&id,"Second")}],"set_as_default":true}),
    );
    let paths = [path(&subscribe(t, "A")), path(&subscribe(t, "A"))];
    for p in &paths {
        action(
            t,
            p,
            "schedule_plan_change",
            json!({"external_plan_id":"B","change_option":"end_of_subscription_term"}),
        );
    }
    post(
        t,
        &versions,
        json!({"version":3,"add_prices":[{"price":unit(&id,"Third")}],"set_as_default":true}),
    );
    for p in &paths {
        let row = action(
            t,
            p,
            "cancel",
            json!({"cancel_option":"requested_date","cancellation_date":"2026-05-01T00:00:00Z"}),
        );
        assert_eq!(row["price_intervals"].as_array().unwrap().len(), 3);
        assert_eq!(data(&get(t, &format!("{p}/schedule"))).len(), 2);
    }
    let p = &paths[0];
    let row = action(t, p, "unschedule_pending_plan_changes", Value::Null);
    assert_eq!(row["end_date"], "2026-05-01T00:00:00Z");
    assert_eq!(row["price_intervals"][0]["end_date"], row["end_date"]);
    assert_eq!(data(&get(t, &format!("{p}/schedule"))).len(), 1);
    advance(&c, "2026-04-01T00:00:00Z");
    assert_eq!(get(t, p)["plan"]["name"], "A");
    let switched = get(t, &paths[1]);
    assert_eq!(switched["plan"]["version"], 2);
    assert_eq!(switched["plan"]["name"], "B");
    assert_eq!(switched["end_date"], row["end_date"]);
    advance(&c, "2026-05-01T00:00:00Z");
    for p in paths {
        assert_eq!(get(t, &p)["status"], "ended");
        bad(t, &p, "unschedule_cancellation", Value::Null);
    }
}

#[test]
fn replace_transitions_prorate_and_unschedule() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("quantities.db");
    let c = client(Some(&db), json!({"clock":"2026-04-01T00:00:00Z"}));
    let t = &c.twin;
    basic(t);
    let r = subscribe(t, "A");
    let p = path(&r);
    let price = &r["price_intervals"][0]["price"]["id"];
    let interval = &r["price_intervals"][0]["id"];
    let update = "update_fixed_fee_quantity";
    let clear = "unschedule_fixed_fee_quantity_updates";
    bad(t, &p, update, json!({"price_id":price,"quantity":-1}));
    let later = action(
        t,
        &p,
        update,
        json!({"price_id":price,"quantity":9,"change_option":"upcoming_invoice"}),
    );
    assert_eq!(
        later["fixed_fee_quantity_schedule"][1]["start_date"],
        "2026-05-01T00:00:00Z"
    );
    let changed = action(
        t,
        &p,
        "price_intervals",
        json!({"edit":[{"price_interval_id":interval,
        "fixed_fee_quantity_transitions":[{"effective_date":"2026-04-26","quantity":2}]}]}),
    );
    assert_eq!(changed["fixed_fee_quantity_schedule"][1]["quantity"], 2);
    assert_eq!(
        changed["fixed_fee_quantity_schedule"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let deltas = || {
        let state = snapshot(&db);
        let terms = subscriptions::load(&state, r["id"].as_str().unwrap())
            .unwrap()
            .unwrap();
        subscriptions::billing::unit_deltas(&terms).unwrap()
    };
    assert_eq!(deltas()[0]["amount"], "10");
    let discount = action(
        t,
        &p,
        "price_intervals",
        json!({"add_adjustments":[{"start_date":"start_of_term","adjustment":{
        "adjustment_type":"percentage_discount","percentage_discount":0.5,"applies_to_price_ids":[price]}}]}),
    );
    assert_eq!(deltas()[0]["amount"], "5");
    assert_eq!(
        discount["adjustment_intervals"][0]["applies_to_price_interval_ids"],
        json!([interval])
    );
    let adj = &discount["adjustment_intervals"][0]["id"];
    bad(
        t,
        &p,
        "price_intervals",
        json!({"edit_adjustments":[{"adjustment_interval_id":adj,"end_date":"2026-04-26"}],
        "add_adjustments":[{"start_date":"2026-04-26","adjustment_id":"missing"}]}),
    );
    assert_eq!(get(t, &p), discount);
    action(
        t,
        &p,
        "price_intervals",
        json!({"edit_adjustments":[{"adjustment_interval_id":adj,"end_date":"2026-04-26"}]}),
    );
    assert_eq!(deltas()[0]["amount"], "10");
    advance(&c, "2026-04-26T00:00:00Z");
    action(
        t,
        &p,
        update,
        json!({"price_id":price,"quantity":3,"effective_date":"2026-05-05"}),
    );
    action(t, &p, clear, json!({"price_id":price}));
    bad(t, &p, clear, json!({"price_id":price}));
    advance(&c, "2026-05-06T00:00:00Z");
    let terms = get(t, &p);
    assert_eq!(
        terms["fixed_fee_quantity_schedule"],
        changed["fixed_fee_quantity_schedule"]
    );
}

#[test]
fn live_usage_includes_only_child_and_switch_restores_owner() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("usage.db");
    let c = client(Some(&db), json!({"flags":{"customer_hierarchy":true}}));
    let t = &c.twin;
    let owner = customer(t, "payer", "UTC");
    let child = post(
        t,
        "/customers",
        json!({"name":"Child","external_customer_id":"child","email":"a@example.invalid","hierarchy":{"parent_customer_id":owner["id"]}}),
    );
    let other = customer(t, "other", "UTC");
    let id = item(t);
    for name in ["Usage", "Next"] {
        post(
            t,
            "/plans",
            json!({"name":name,"external_plan_id":name,"currency":"USD","prices":[{"price":usage(&id)}]}),
        );
    }
    let r = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"Usage","usage_customer_ids":[child["id"]]}),
    );
    let p = path(&r);
    bad(
        t,
        &p,
        "price_intervals",
        json!({"edit":[{"price_interval_id":r["price_intervals"][0]["id"],"usage_customer_ids":[other["id"]]}]}),
    );
    action(
        t,
        &p,
        "schedule_plan_change",
        json!({"external_plan_id":"Next","change_option":"requested_date","change_date":"2026-03-01T01:00:00"}),
    );
    advance(&c, "2026-03-01T01:00:00Z");
    let mut batch = vec![];
    for (index, at) in ["2026-03-01T00:59:59.999Z", "2026-03-01T01:00:00Z"]
        .iter()
        .enumerate()
    {
        for who in ["child", "payer", "other"] {
            batch.push(json!({"event_name":"call","idempotency_key":format!("{index}-{who}"),"timestamp":at,"external_customer_id":who,"properties":{}}));
        }
    }
    assert_eq!(
        call(t, "POST", "/ingest", json!({"events":batch}), 200)["validation_failed"],
        json!([])
    );
    let state = snapshot(&db);
    let timeline = subscriptions::usage(&state, r["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    let mut included = vec![];
    let reports = orb_twin::events::effective(&state).unwrap();
    for (interval, e) in timeline.candidates(&state, reports).unwrap() {
        assert_eq!(interval.price["billable_metric"]["id"], "metric_synthetic");
        included.push(e["idempotency_key"].as_str().unwrap().to_string());
    }
    included.sort();
    assert_eq!(included, ["0-child", "1-payer"]);
}

#[test]
fn equal_time_conflicts_longest_term_and_upcoming_cancellation() {
    let c = client(None, json!({"clock":"2026-03-02T03:00:00Z"}));
    let t = &c.twin;
    customer(t, "payer", "America/Los_Angeles");
    let id = item(t);
    let mut annual = unit(&id, "Annual");
    annual["cadence"] = json!("annual");
    post(
        t,
        "/plans",
        json!({"name":"A","external_plan_id":"A","currency":"USD","prices":[{"price":unit(&id,"Monthly")},{"price":annual}]}),
    );
    plan(t, &id, "B");
    let s = subscribe(t, "A");
    let p = path(&s);
    let cancel = action(
        t,
        &p,
        "cancel",
        json!({"cancel_option":"end_of_subscription_term"}),
    );
    assert_eq!(cancel["end_date"], "2027-03-01T08:00:00Z");
    bad(
        t,
        &p,
        "schedule_plan_change",
        json!({"external_plan_id":"B","change_option":"requested_date","change_date":"2027-03-02"}),
    );
    let change =
        json!({"external_plan_id":"B","change_option":"requested_date","change_date":"2027-03-01"});
    let on = action(t, &p, "schedule_plan_change", change);
    assert!(on["end_date"].is_null());
    let sched = format!("{p}/schedule");
    assert_eq!(data(&get(t, &sched)).len(), 2);
    assert_eq!(
        data(&get(
            t,
            &format!("{sched}?start_date[gte]=2027-03-01T08:00:00Z")
        ))
        .len(),
        1
    );
    action(
        t,
        &p,
        "cancel",
        json!({"cancel_option":"requested_date","cancellation_date":"2027-03-01"}),
    );
    assert_eq!(data(&get(t, &sched)).len(), 1);
    assert!(action(t, &p, "unschedule_cancellation", Value::Null)["end_date"].is_null());
    let future = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"B","start_date":"2026-06-05T07:00:00Z"}),
    );
    let fp = path(&future);
    bad(
        t,
        &fp,
        "cancel",
        json!({"cancel_option":"end_of_subscription_term"}),
    );
    let stopped = action(t, &fp, "cancel", json!({"cancel_option":"immediate"}));
    assert_eq!(stopped["start_date"], stopped["end_date"]);
    assert_eq!(stopped["price_intervals"], json!([]));
}

#[test]
fn contracts_only_from_fixture_and_billing_veto_rolls_back() {
    let c = client(
        None,
        json!({"providers":{"subscriptions":{"contracts":[{"id":"fixed","name":"Contract","currency":"USD","external_customer_id":"payer",
        "start_date":"2026-03-01T00:00:00Z","end_date":"2026-06-01T00:00:00Z"}],"billing":{"requires_correction":true}}}}),
    );
    let t = &c.twin;
    let id = basic(t);
    let p = "/subscriptions/fixed";
    assert!(get(t, p)["plan"].is_null());
    call(
        t,
        "POST",
        "/subscriptions",
        json!({"external_customer_id":"payer","currency":"USD"}),
        400,
    );
    bad(
        t,
        p,
        "schedule_plan_change",
        json!({"external_plan_id":"A","change_option":"immediate"}),
    );
    bad(t, p, "update_trial", json!({"trial_end_date":"immediate"}));
    let mut addon = unit(&id, "Extra");
    addon["currency"] = json!("USD");
    let price = post(t, "/prices", addon);
    let edited = action(
        t,
        p,
        "price_intervals",
        json!({"add":[{"price_id":price["id"],"start_date":"2026-04-01"}]}),
    );
    assert_eq!(edited["price_intervals"][0]["end_date"], edited["end_date"]);
    let s = subscribe(t, "A");
    bad(
        t,
        &path(&s),
        "cancel",
        json!({"cancel_option":"immediate","allow_invoice_credit_or_void":false}),
    );
    assert_eq!(get(t, &path(&s)), s);
}

#[test]
fn seller_is_pinned_metadata_and_override_lineage() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let seller = post(
        t,
        "/account/billing_entities",
        json!({"name":"A","legal_name":"Alpha","address":{"country":"DE","line1":"Street"},
        "invoice_settings":{"memo":"Local"},"external_billing_entity_id":"chosen","tax_registrations":[]}),
    );
    let plan = get(t, "/plans/external_plan_id/A");
    let price = &plan["prices"][0]["id"];
    let mut extra = unit(&id, "Local");
    extra["reference_id"] = json!("extra");
    let body = json!({"external_customer_id":"payer","external_plan_id":"A","external_billing_entity_id":"chosen",
        "metadata":{"a":"first","b":"keep"},"replace_prices":[{"replaces_price_id":price,"fixed_price_quantity":2}],
        "add_prices":[{"price":extra,"minimum_amount":"20.00"}],
        "add_adjustments":[{"adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.1,"applies_to_price_ids":["extra"]}}]});
    let dry = t.call(
        "/subscriptions",
        Options {
            method: "POST",
            body: Some(body.clone()),
            headers: &[("Dry-Run", "true")],
            ..Default::default()
        },
    );
    assert_eq!(dry.status, 201, "{}", dry.body);
    assert!(data(&get(t, "/subscriptions")).is_empty());
    let r = post(t, "/subscriptions", body);
    assert_eq!(r, dry.body);
    assert_eq!(r["billing_entity_id"], seller["id"]);
    assert_eq!(r["price_intervals"][0]["price"]["fixed_price_quantity"], 2);
    assert_eq!(r["price_intervals"][0]["price"]["id"], *price);
    assert_eq!(r["plan"], plan);
    assert_eq!(r["minimum_intervals"][0]["minimum_amount"], "20.00");
    assert_eq!(
        r["discount_intervals"][0]["applies_to_price_interval_ids"],
        json!([r["price_intervals"][1]["id"]])
    );
    let p = path(&r);
    call(t, "PUT", &p, json!({"billing_entity_id":null}), 400);
    call(
        t,
        "PUT",
        &p,
        json!({"invoicing_threshold":"0","metadata":null}),
        400,
    );
    assert_eq!(get(t, &p), r);
    let edited = call(
        t,
        "PUT",
        &p,
        json!({"net_terms":15,"metadata":{"a":null},"auto_issuance":false,"default_invoice_memo":"local"}),
        200,
    );
    assert_eq!(edited["metadata"], json!({"b":"keep"}));
    assert_eq!(edited["net_terms"], 15);
    assert_eq!(edited["auto_issuance"], false);
    assert_eq!(edited["billing_entity_id"], seller["id"]);
    assert_eq!(
        data(&get(
            t,
            &format!(
                "/subscriptions/summary?billing_entity_id[]={}",
                seller["id"].as_str().unwrap()
            )
        ))
        .len(),
        1
    );
    let clear = call(t, "PUT", &p, json!({"metadata":null}), 200);
    assert_eq!(clear["metadata"], json!({}));
    let other = plan_for_currency(t, &id, "EUR");
    bad(
        t,
        &p,
        "schedule_plan_change",
        json!({"plan_id":other["id"],"change_option":"immediate"}),
    );
    assert_eq!(get(t, &p), clear);
}
fn plan_for_currency(t: &Twin, id: &Value, currency: &str) -> Value {
    post(
        t,
        "/plans",
        json!({"name":"Other","currency":currency,"prices":[{"price":unit(id,"Other")}]}),
    )
}

#[test]
fn trial_shift_moves_later_plan_only_on_request_and_timed_phase_rolls() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let ramp = post(
        t,
        "/plans",
        json!({"name":"Ramp","currency":"USD",
        "plan_phases":[{"order":1,"duration":1,"duration_unit":"monthly"},{"order":2,"duration":null}],
        "prices":[{"price":usage(&id),"plan_phase_order":1},{"price":unit(&id,"Phase two"),"plan_phase_order":2}]}),
    );
    let mut paths = vec![];
    for shift in [false, true] {
        let r = post(
            t,
            "/subscriptions",
            json!({"external_customer_id":"payer","plan_id":ramp["id"],"trial_duration_days":3}),
        );
        let p = path(&r);
        action(
            t,
            &p,
            "schedule_plan_change",
            json!({"external_plan_id":"A","change_option":"requested_date","change_date":"2026-05-01","trial_duration_days":5}),
        );
        let moved = action(
            t,
            &p,
            "update_trial",
            json!({"trial_end_date":"2026-03-06T00:00:00Z","shift":shift}),
        );
        assert_eq!(
            moved["price_intervals"][0]["end_date"],
            "2026-03-06T00:00:00Z"
        );
        assert_eq!(
            moved["price_intervals"][1]["start_date"],
            moved["trial_info"]["end_date"]
        );
        assert_eq!(
            moved["price_intervals"][2]["start_date"],
            if shift {
                "2026-04-03T00:00:00Z"
            } else {
                "2026-04-01T00:00:00Z"
            }
        );
        assert_eq!(
            moved["price_intervals"][3]["start_date"],
            if shift {
                "2026-05-03T00:00:00Z"
            } else {
                "2026-05-01T00:00:00Z"
            }
        );
        paths.push(p);
    }
    advance(&c, "2026-04-01T00:00:00Z");
    assert_eq!(get(t, &paths[0])["active_plan_phase_order"], 2);
    assert_eq!(get(t, &paths[1])["active_plan_phase_order"], 1);
    advance(&c, "2026-05-03T00:00:00Z");
    for p in paths {
        assert!(get(t, &p)["trial_info"]["end_date"].is_null());
    }
}

#[test]
fn removed_plan_price_reusable_and_failed_additions_do_not_leak() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let b = plan(t, &id, "B");
    let a = get(t, "/plans/external_plan_id/A");
    let original = &a["prices"][0]["id"];
    let r = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","external_plan_id":"A","remove_prices":[{"price_id":original}]}),
    );
    assert_eq!(r["price_intervals"], json!([]));
    let p = path(&r);
    let mut extra = unit(&id, "Addon");
    extra["currency"] = json!("USD");
    extra["external_price_id"] = json!("addon");
    bad(
        t,
        &p,
        "price_intervals",
        json!({"add":[{"start_date":"start_of_term","price":extra},{"start_date":"end_of_term","price_id":b["prices"][0]["id"]}]}),
    );
    assert_eq!(t.get("/prices/external_price_id/addon").status, 404);
    assert_eq!(get(t, &p), r);
    let addon = post(t, "/prices", extra);
    let edited = action(
        t,
        &p,
        "price_intervals",
        json!({"can_defer_billing":true,"add":[{"start_date":"start_of_term","price_id":original},
        {"start_date":"2026-03-06","external_price_id":"addon","end_date":"end_of_term"}]}),
    );
    assert_eq!(edited["price_intervals"][1]["price"]["id"], addon["id"]);
    assert_eq!(edited["price_intervals"][1]["can_defer_billing"], true);
    let aid = &edited["price_intervals"][1]["id"];
    bad(
        t,
        &p,
        "price_intervals",
        json!({"edit":[{"price_interval_id":aid,"billing_cycle_day":10}]}),
    );
    assert_eq!(get(t, &p), edited);
    action(
        t,
        &p,
        "cancel",
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-20"}),
    );
    let restored = action(t, &p, "unschedule_cancellation", Value::Null);
    assert!(restored["price_intervals"][1]["end_date"].is_null());
    let ended = action(
        t,
        &p,
        "price_intervals",
        json!({"edit":[{"price_interval_id":aid,"end_date":"2026-03-06"}]}),
    );
    assert_eq!(ended["price_intervals"].as_array().unwrap().len(), 1);
}

#[test]
fn july_cutover_unrounded_fractions_and_refund_guard() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("july.db");
    let c = client(
        Some(&db),
        json!({"clock":"2026-07-01T00:00:00Z","providers":{"subscriptions":{"billing":{"balance_eligible":false,"last_paid_at":"2026-07-02T00:00:00Z"}}}}),
    );
    let t = &c.twin;
    customer(t, "payer", "UTC");
    let id = item(t);
    for rate in ["100", "500"] {
        let mut fee = unit(&id, rate);
        fee["unit_config"]["unit_amount"] = json!(rate);
        post(
            t,
            "/plans",
            json!({"name":rate,"external_plan_id":rate,"currency":"USD","prices":[{"price":fee}]}),
        );
    }
    let s = subscribe(t, "100");
    let p = path(&s);
    advance(&c, "2026-07-04T00:00:00Z");
    bad(
        t,
        &p,
        "cancel",
        json!({"cancel_option":"requested_date","cancellation_date":"2026-07-01"}),
    );
    bad(t, &p, "cancel", json!({"cancel_option":"immediate"}));
    assert_eq!(get(t, &p), s);
    let next = action(
        t,
        &p,
        "schedule_plan_change",
        json!({"change_option":"immediate","external_plan_id":"500"}),
    );
    assert_eq!(next["plan"]["name"], "500");
    let state = snapshot(&db);
    let terms = subscriptions::load(&state, s["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    let deltas = subscriptions::billing::unit_deltas(&terms).unwrap();
    let amounts: Vec<_> = deltas
        .iter()
        .map(|d| {
            d["amount"]
                .as_str()
                .unwrap()
                .parse::<rust_decimal::Decimal>()
                .unwrap()
                .round_dp(2)
                .to_string()
        })
        .collect();
    assert_eq!(amounts, ["-90.32", "451.61"]);
    assert_eq!(deltas[0]["days"], 28);
    assert_eq!(deltas[1]["cycle_days"], 31);
}

#[test]
fn adjustment_invoice_edges_and_tied_schedule_actions() {
    use subscriptions::billing::applies_on_invoice;
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("timing.db");
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    let id = basic(t);
    let plan = post(
        t,
        "/plans",
        json!({"name":"Mixed","currency":"USD","prices":[{"price":unit(&id,"Advance")},{"price":usage(&id)}]}),
    );
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","plan_id":plan["id"],"billing_cycle_anchor_configuration":{"day":15,"month":2,"year":2024},
        "add_adjustments":[{"start_date":"2026-03-15T00:00:00Z","end_date":"2026-04-15T00:00:00Z","adjustment":{"adjustment_type":"percentage_discount","applies_to_all":true,"percentage_discount":0.2}}]}),
    );
    assert_eq!(s["current_billing_period_end_date"], "2026-03-15T00:00:00Z");
    let state = snapshot(&db);
    let terms = subscriptions::load(&state, s["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    let rows = &terms.intervals;
    let a = &rows[2];
    let end = a.end.unwrap();
    assert!(applies_on_invoice(a, &rows[..1], a.start));
    assert!(!applies_on_invoice(a, &rows[..1], end));
    assert!(!applies_on_invoice(a, &rows[1..2], a.start));
    assert!(applies_on_invoice(a, &rows[1..2], end));
    assert!(applies_on_invoice(a, rows, a.start) && applies_on_invoice(a, rows, end));
    let p = path(&s);
    let swapped = action(
        t,
        &p,
        "schedule_plan_change",
        json!({"external_plan_id":"A","change_option":"immediate"}),
    );
    assert_eq!(swapped["billing_cycle_day"], 15);
    assert_eq!(data(&get(t, &format!("{p}/schedule"))).len(), 1);
    for day in ["2026-05-01", "2026-06-01", "2026-05-01"] {
        action(
            t,
            &p,
            "schedule_plan_change",
            json!({"plan_id":plan["id"],"change_option":"requested_date","change_date":day}),
        );
    }
    assert_eq!(data(&get(t, &format!("{p}/schedule"))).len(), 2);
    action(
        t,
        &p,
        "schedule_plan_change",
        json!({"external_plan_id":"A","change_option":"requested_date","change_date":"2026-07-01"}),
    );
    action(
        t,
        &p,
        "cancel",
        json!({"cancel_option":"requested_date","cancellation_date":"2026-08-01"}),
    );
    let restored = action(t, &p, "unschedule_pending_plan_changes", Value::Null);
    assert_eq!(restored["end_date"], "2026-08-01T00:00:00Z");
    assert_eq!(data(&get(t, &format!("{p}/schedule"))).len(), 1);
}

#[path = "subscriptions/lifecycle.rs"]
mod lifecycle;
