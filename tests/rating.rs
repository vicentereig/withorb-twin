//! Synthetic production HTTP + frozen SQLite integration scenarios.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "vcr/strict.rs"]
mod strict;
use common::{Options, Twin};
use control::Client;
use orb_twin::{rating::*, runtime::State};
use serde_json::{Value, json};
use std::path::Path;

const LO: &str = "2026-03-01T00:00:00Z";
const HI: &str = "2026-03-02T00:00:00Z";
const NOW: &str = "2026-03-05T00:00:00Z";
const PREVIEW: &str = "/prices/evaluate_preview_events";
const MULTI: &str = "/prices/evaluate";

fn call(t: &Twin, path: &str, body: Value, status: u16) -> Value {
    let response = t.call(
        path,
        Options {
            method: "POST",
            body: Some(body),
            ..Default::default()
        },
    );
    assert_eq!(response.status, status, "{path} {}", response.body);
    response.body
}
fn get(t: &Twin, path: &str) -> Value {
    let reply = t.get(path);
    assert_eq!(reply.status, 200, "{path} {}", reply.body);
    reply.body
}

// Pin the local problem envelope separately from the documented operation schema.
fn problem(status: u16, suffix: &str, title: &str) -> Value {
    json!({"status":status,"type":format!("https://docs.withorb.com/reference/error-responses#{status}-{suffix}"),
           "title":title,"detail":title})
}

fn invalid(field: &str) -> Value {
    let mut body = problem(400, "request-validation-errors", "Invalid request");
    body["validation_errors"] = json!([format!("Invalid or missing {field}")]);
    body
}

fn create(t: &Twin, path: &str, body: Value) -> Value {
    call(t, path, body, 201)
}
fn read(t: &Twin, path: &str, body: Value) -> Value {
    call(t, path, body, 200)["data"].clone()
}
fn launch(db: Option<&Path>) -> (Client, Value, Value) {
    launch_with_providers(db, json!({}))
}
fn launch_with_providers(db: Option<&Path>, providers: Value) -> (Client, Value, Value) {
    let c = Client::launch(
        db,
        json!({"run":"rating","mode":"test","account":"synthetic"}),
    );
    c.ok(
        json!({"op":"initialize","revision":"synthetic-1","settings":{
            "clock":NOW, "grace_seconds":{"reports":1209600}, "providers":providers
        }}),
    );
    let t = &c.twin;
    let item = create(t, "/items", json!({"name":"Calls"}));
    let metric = create(
        t,
        "/metrics",
        json!({"name":"Calls","item_id":item["id"],"description":null,"sql":"SELECT SUM(units) FROM events WHERE event_name = 'call'"}),
    );
    let customer = create(
        t,
        "/customers",
        json!({"name":"A","external_customer_id":"a","email":"a@example.invalid","timezone":"UTC"}),
    );
    let base = json!({"name":"Calls","item_id":item["id"],"billable_metric_id":metric["id"],"model_type":"unit","currency":"USD","cadence":"monthly","unit_config":{"unit_amount":"2"}});
    (c, base, customer["id"].clone())
}
fn model(base: &Value, name: &str, config: Value) -> Value {
    let mut p = base.clone();
    p.as_object_mut().unwrap().remove("unit_config");
    p["model_type"] = json!(name);
    p[format!("{name}_config")] = config;
    p
}
fn tiers() -> Value {
    json!({"tiers":[{"first_unit":0,"last_unit":10,"unit_amount":"0.50"},{"first_unit":10,"last_unit":null,"unit_amount":"0.10"}]})
}
fn package_and_bulk(base: &Value) -> [Value; 2] {
    let package = model(
        base,
        "package",
        json!({"package_size":10,"package_amount":"0.80"}),
    );
    let bulk = model(
        base,
        "bulk",
        json!({"tiers":[{"maximum_units":10,"unit_amount":"0.50"},{"maximum_units":null,"unit_amount":"0.10"}]}),
    );
    [package, bulk]
}
fn preview(n: i64) -> Value {
    json!({"event_name":"call","timestamp":LO,"properties":{"units":n,"paid":true,"cluster":"east","cloud":"AWS"}})
}
fn report(k: &str, alias: &str, n: i64, at: &str) -> Value {
    let mut e = preview(n);
    e["timestamp"] = json!(at);
    e["external_customer_id"] = json!(alias);
    e["idempotency_key"] = json!(k);
    e
}
fn ingest(t: &Twin, events: Value) {
    assert_eq!(
        call(t, "/ingest", json!({"events":events}), 200)["validation_failed"],
        json!([])
    );
}
fn scope(id: &Value) -> Value {
    json!({"customer_id":id,"timeframe_start":LO,"timeframe_end":HI})
}
fn what_if(id: &Value, prices: &[Value], events: Value) -> Value {
    let mut b = scope(id);
    b["price_evaluations"] = Value::Array(prices.iter().map(|p| json!({"price":p})).collect());
    b["events"] = events;
    b
}
fn bytes(db: &Path) -> Vec<u8> {
    rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap()
        .query_row("SELECT state FROM twin_v1 WHERE label=''", [], |r| r.get(0))
        .unwrap()
}
fn d(x: &str) -> Amount {
    decimal(&json!(x)).unwrap()
}
fn event_count(volume: &Value) -> i64 {
    volume["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["count"].as_i64().unwrap())
        .sum()
}
fn amounts(data: &Value) -> Vec<&str> {
    data.as_array()
        .unwrap()
        .iter()
        .map(|e| e["price_groups"][0]["amount"].as_str().unwrap())
        .collect()
}

#[test]
fn stored_inline_tiers_packages_bulk_and_ordered_adjustments() {
    let (c, base, id) = launch(None);
    let t = &c.twin;
    let mut tier = model(&base, "tiered", tiers());
    tier["external_price_id"] = json!("tier");
    let stored = create(t, "/prices", tier);
    let path = format!("/prices/{}/evaluate", stored["id"].as_str().unwrap());
    let [package, bulk] = package_and_bulk(&base);
    let mut body = scope(&id);
    body["price_evaluations"] = json!([
        {"external_price_id":"tier"},{"price":package},{"price":bulk},{"price_id":stored["id"]}
    ]);
    for (units, quantity, amounts) in [
        (10, 10, ["5.00", "0.80", "5.00", "5.00"]),
        (1, 11, ["5.10", "1.60", "1.10", "5.10"]),
    ] {
        ingest(t, json!([report(&units.to_string(), "a", units, LO)]));
        let expected: Vec<_> = amounts.iter().enumerate().map(|(i, amount)| {
            let inline = matches!(i, 1 | 2);
            json!({"currency":"USD","price_id":(!inline).then_some(&stored["id"]),
                "external_price_id":(!inline).then_some("tier"),"inline_price_index":inline.then_some(i),
                "price_groups":[{"grouping_values":[],"quantity":quantity,"amount":amount}]})
        }).collect();
        assert_eq!(call(t, MULTI, body.clone(), 200), json!({"data":expected}));
    }
    let mut batch = scope(&id);
    let selector = json!({"price_id":stored["id"]});
    for n in [0, 1, 100, 101] {
        batch["price_evaluations"] = json!(vec![selector.clone(); n]);
        if (1..=100).contains(&n) {
            let rows = read(t, MULTI, batch.clone());
            assert_eq!(rows.as_array().unwrap().len(), n);
            assert!(
                rows.as_array()
                    .unwrap()
                    .iter()
                    .all(|row| row["price_id"] == stored["id"]
                        && row["price_groups"][0]["amount"] == "5.10")
            );
        } else {
            assert_eq!(
                call(t, MULTI, batch.clone(), 400),
                invalid("body.price_evaluations")
            );
        }
    }
    batch["price_evaluations"] =
        json!([selector, {"price_id":stored["id"], "external_price_id":"tier"}]);
    assert_eq!(call(t, MULTI, batch, 400), invalid("price evaluation"));
    assert_eq!(get(t, "/prices")["data"], json!([stored]));
    let line = Line::new(&stored, d("11"), d("5.10"));
    let adjusted = adjust(
        vec![line],
        &[
            json!({"adjustment_type":"percentage_discount","percentage_discount":0.25,
            "is_invoice_level":false,"applies_to_price_ids":[stored["id"]]}),
            json!({"adjustment_type":"amount_discount","currency":"USD","amount_discount":"0.50",
            "is_invoice_level":false,"applies_to_price_ids":[stored["id"]]}),
            json!({"adjustment_type":"usage_discount","currency":"USD","usage_discount":2,
            "is_invoice_level":false,"applies_to_price_ids":[stored["id"]]}),
        ],
    )
    .unwrap();
    let mut running = adjusted[0].subtotal.clone();
    for ((kind, delta), (expected_kind, after)) in adjusted[0].effects.iter().zip([
        ("usage_discount", "4.50"),
        ("amount_discount", "4.00"),
        ("percentage_discount", "3.00"),
    ]) {
        running += delta;
        assert_eq!(kind, expected_kind);
        assert_eq!(display(&running), after);
    }
    assert_eq!(display(&adjusted[0].adjusted_subtotal), "3.00");
    assert_eq!(
        adjusted[0]
            .effects
            .iter()
            .map(|(_, a)| display(a))
            .collect::<Vec<_>>(),
        ["-0.60", "-0.50", "-1.00"]
    );
    assert_eq!(
        read(t, &path, scope(&id)),
        json!([{"grouping_values":[],"quantity":11,"amount":"5.10"}])
    );
}

#[test]
fn preview_limits_inheritance_and_no_writes() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("preview.db");
    let (c, p, id) = launch(Some(&db));
    let t = &c.twin;
    let plan = create(
        t,
        "/plans",
        json!({"name":"Live","currency":"USD","prices":[{"price":p}]}),
    );
    let sub = create(
        t,
        "/subscriptions",
        json!({"customer_id":id,"plan_id":plan["id"],"start_date":LO}),
    );
    ingest(t, json!([report("live", "a", 99, LO)]));
    let price = format!("/prices/{}", plan["prices"][0]["id"].as_str().unwrap());
    let costs = format!(
        "/subscriptions/{}/costs?timeframe_start={LO}&timeframe_end={HI}",
        sub["id"].as_str().unwrap()
    );
    let ledger = format!("/customers/{}/credits/ledger", id.as_str().unwrap());
    let volume = format!("/events/volume?timeframe_start={LO}&timeframe_end={HI}&limit=24");
    let snapshot = || {
        json!({
            "volume":get(t,&volume), "costs":get(t,&costs), "price":get(t,&price),
            "catalog":get(t,"/prices"), "ledger":get(t,&ledger), "invoices":get(t,"/invoices"),
            "evaluation":read(t,&format!("{price}/evaluate"),scope(&id))
        })
    };
    let baseline = snapshot();
    assert_eq!(
        baseline["evaluation"],
        json!([{"grouping_values":[],"quantity":99,"amount":"198.00"}])
    );
    assert_eq!(baseline["costs"]["data"][0]["total"], "198.00");
    assert_eq!(event_count(&baseline["volume"]), 1);
    let before = bytes(&db);
    let event = json!({"event_name":"call","timestamp":LO,"properties":{"units":1}});
    let [package, bulk] = package_and_bulk(&p);
    let mut b = what_if(
        &id,
        &[p.clone(), model(&p, "tiered", tiers()), package, bulk],
        json!(vec![event; 500]),
    );
    b["price_evaluations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"price_id":plan["prices"][0]["id"]}));
    let data = read(t, PREVIEW, b.clone());
    assert_eq!(
        amounts(&data),
        ["1000.00", "54.00", "40.00", "50.00", "1000.00"]
    );
    assert_eq!(data[4]["price_id"], plan["prices"][0]["id"]);
    assert_eq!(data[4]["price_groups"], data[0]["price_groups"]);
    assert_eq!(
        data[0]["price_groups"],
        json!([{"grouping_values":[],"quantity":500,"amount":"1000.00"}])
    );
    assert_eq!(read(t, PREVIEW, b.clone()), data);
    strict::compare("rating-preview", 1, NOW, &baseline, &snapshot()).unwrap();
    let mut too_many = b;
    too_many["events"].as_array_mut().unwrap().push(preview(1));
    assert_eq!(call(t, PREVIEW, too_many, 400), invalid("body.events"));
    let mut many = what_if(&id, &vec![p.clone(); 100], json!([preview(1)]));
    assert_eq!(
        read(t, PREVIEW, many.clone()).as_array().unwrap().len(),
        100
    );
    many["price_evaluations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"price":p}));
    assert_eq!(
        call(t, PREVIEW, many, 400),
        invalid("body.price_evaluations")
    );
    let good = what_if(&id, std::slice::from_ref(&p), json!([preview(1)]));
    for field in ["customer_id", "price_evaluations", "events"] {
        let mut b = good.clone();
        b.as_object_mut().unwrap().remove(field);
        assert_eq!(call(t, PREVIEW, b, 400), invalid("price evaluation"));
    }
    for bad in [json!({"nested":{}}), json!({"x":null}), json!({"x":[1]})] {
        let mut b = good.clone();
        b["events"][0]["properties"] = bad;
        assert_eq!(call(t, PREVIEW, b, 400), invalid("price evaluation"));
    }
    // The local preview rule has no 100-day cutoff. Identity ambiguity
    // remains a hosted probe even when both identifiers refer to A.
    let mut old = good.clone();
    old["timeframe_start"] = json!("2025-11-24T00:00:00Z");
    old["events"][0]["timestamp"] = old["timeframe_start"].clone();
    assert_eq!(amounts(&read(t, PREVIEW, old)), ["2.00"]);
    let mut dual = good.clone();
    dual["events"][0]["customer_id"] = id.clone();
    dual["events"][0]["external_customer_id"] = json!("a");
    assert_eq!(call(t, PREVIEW, dual, 400), invalid("price evaluation"));
    let mut b = good;
    b["events"][0]["timestamp"] = json!("2026-03-01T01:00:00+01:00");
    assert_eq!(call(t, PREVIEW, b, 400), invalid("price evaluation"));
    // At threshold equality the twin declines the entire batch, even when
    // the first stored selector would have returned a valid quote.
    let threshold = model(
        &p,
        "threshold_total_amount",
        json!({"consumption_table":[{"threshold":"0","total_amount":"2"},{"threshold":"10","total_amount":"10"}]}),
    );
    let mut mixed = scope(&id);
    mixed["price_evaluations"] = json!([{"price_id":plan["prices"][0]["id"]},{"price":threshold}]);
    mixed["events"] = json!([preview(10)]);
    for _ in 0..2 {
        assert_eq!(
            call(t, PREVIEW, mixed.clone(), 400),
            problem(400, "constraint-violation", "Unsupported rating rule")
        );
    }
    strict::compare("rating-preview", 2, NOW, &baseline, &snapshot()).unwrap();
    assert_eq!(bytes(&db), before);
}

#[test]
fn scoped_computed_groups_alias_and_nanosecond_edges() {
    let (c, p, id) = launch(None);
    let t = &c.twin;
    create(
        t,
        "/customers",
        json!({"name":"B","external_customer_id":"b","email":"b@example.invalid"}),
    );
    let stored = create(t, "/prices", p);
    let mut free = report("free", "a", 300, LO);
    free["properties"]["paid"] = json!(false);
    let mut noise = report("other", "a", 777, LO);
    noise["event_name"] = json!("other");
    ingest(
        t,
        json!([
            report("before", "a", 20, "2026-02-28T23:59:59.999999999Z"),
            report("at", "a", 3, LO),
            report("end", "a", 100, HI),
            report("late", "a", 5, "2026-03-01T00:59:59.999999999Z"),
            report("b", "b", 900, LO),
            free,
            noise
        ]),
    );
    let req = json!({"price_id":stored["id"],"filter":"paid = true AND units >= 3","grouping_keys":["hour_floor_timestamp_millis(timestamp_millis)","cluster","paid"]});
    let body = json!({"external_customer_id":"a","timeframe_start":LO,"timeframe_end":HI,"price_evaluations":[req]});
    let groups = read(t, MULTI, body.clone());
    assert_eq!(
        groups[0]["price_groups"],
        json!([{"grouping_values":[1772323200000_i64,"east",true],"quantity":8,"amount":"16.00"}])
    );
    let mut b = body.clone();
    b["customer_id"] = id;
    call(t, MULTI, b, 400);
    for bad in [
        json!({"price_id":"not-there","external_price_id":"also"}),
        json!({}),
        json!({"price_id":stored["id"],"filter":"units + 1"}),
        json!({"price_id":stored["id"],"grouping_keys":["sum(units)"]}),
    ] {
        let mut b = body.clone();
        b["price_evaluations"][0] = bad;
        call(t, MULTI, b, 400);
    }
    let mut b = body;
    b["timeframe_start"] = json!("2025-11-25T00:00:00Z");
    read(t, MULTI, b.clone());
    b["timeframe_start"] = json!("2025-11-24T23:59:59.999999999Z");
    call(t, MULTI, b, 400);
}

#[test]
fn frozen_plan_cohort_preserves_funded_ledger_invoice_volume_and_deliveries() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("simulation.db");
    let (c, p, id) = launch(Some(&db));
    let t = &c.twin;
    let plan = create(
        t,
        "/plans",
        json!({"name":"Original","currency":"USD","prices":[{"price":p}]}),
    );
    let key = plan["prices"][0]["id"].as_str().unwrap();
    create(
        t,
        "/customers",
        json!({"external_customer_id":"b","name":"B","email":"b@example.invalid"}),
    );
    let subs = ["a", "b"].map(|alias| {
        create(
            t,
            "/subscriptions",
            json!({"external_customer_id":alias,"plan_id":plan["id"],"start_date":LO}),
        )
    });
    let ids = subs.each_ref().map(|s| s["id"].as_str().unwrap());
    ingest(
        t,
        json!([
            report("a1", "a", 4, LO),
            report("b1", "b", 6, LO),
            report("outside", "a", 90, HI)
        ]),
    );
    let ledger = format!("/customers/{}/credits/ledger", id.as_str().unwrap());
    create(
        t,
        &format!("{ledger}_entry"),
        json!({"entry_type":"increment","amount":7,
        "per_unit_cost_basis":"0.25","invoice_settings":{"auto_collection":false,"net_terms":30}}),
    );
    let volume = format!("/events/volume?timeframe_start={LO}&timeframe_end={HI}&limit=24");
    let invoices = get(t, "/invoices");
    assert!(!invoices["data"].as_array().unwrap().is_empty());
    let deliveries = c.inspect();
    assert!(!deliveries["outbox"].as_array().unwrap().is_empty());
    let log = get(t, &ledger);
    assert_eq!(log["data"][0]["amount"], 7);
    let counts = get(t, &volume);
    assert_eq!(event_count(&counts), 2);
    let before = bytes(&db);
    let state: State = serde_json::from_slice(&before).unwrap();
    assert!(
        state
            .resources
            .keys()
            .any(|k| k.starts_with("customer.invoice."))
    );
    let proposals = [
        Scenario {
            name: "new rate".into(),
            prices: [(
                key.to_owned(),
                json!({"model_type":"unit","unit_config":{"unit_amount":"3"}}),
            )]
            .into(),
            ..Default::default()
        },
        Scenario::default(),
    ];
    let run = || {
        simulate(
            &state,
            "March",
            LO.parse().unwrap(),
            HI.parse().unwrap(),
            &ids,
            &proposals,
        )
        .unwrap()
    };
    let result = run();
    let changes = &result["results"][0];
    assert_eq!(
        changes["totals"],
        json!([{"currency":"USD","baseline":"20.00","scenario":"30.00","delta":"10.00"}])
    );
    let rows = changes["customers"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    for (sub, original, proposed, delta) in [
        (&subs[0], "8.00", "12.00", "4.00"),
        (&subs[1], "12.00", "18.00", "6.00"),
    ] {
        assert!(rows.contains(
            &json!({"customer_id":sub["customer"]["id"],"currency":"USD",
            "baseline":original,"scenario":proposed,"delta":delta,"percent":"50.00"})
        ));
    }
    assert_eq!(result["results"][1]["totals"][0]["delta"], "0.00");
    assert_eq!(run(), result);
    // No activity for B on March 2. A zero denominator has no local percentage.
    let quiet = simulate(
        &state,
        "quiet",
        HI.parse().unwrap(),
        NOW.parse().unwrap(),
        &ids[1..],
        &proposals,
    )
    .unwrap();
    assert_eq!(
        quiet["results"][0]["customers"],
        json!([{
            "customer_id":subs[1]["customer"]["id"],"currency":"USD","baseline":"0.00",
            "scenario":"0.00","delta":"0.00","percent":null
        }])
    );
    assert!(
        simulate(
            &state,
            "duplicate",
            LO.parse().unwrap(),
            HI.parse().unwrap(),
            &[ids[0], ids[0]],
            &proposals
        )
        .is_err()
    );
    assert_eq!(get(t, &ledger), log);
    assert_eq!(get(t, &volume), counts);
    strict::compare("rating-simulation", 1, NOW, &invoices, &get(t, "/invoices")).unwrap();
    strict::compare("rating-simulation", 2, NOW, &deliveries, &c.inspect()).unwrap();
    assert_eq!(before, bytes(&db));
}

#[test]
fn orb42_pooled_discount_and_minimum_reconcile_distinct_prices_to_costs() {
    let (c, mut first, id) = launch(None);
    let t = &c.twin;
    first["unit_config"]["unit_amount"] = json!("1");
    let mut second = first.clone();
    second["name"] = json!("Premium calls");
    second["unit_config"]["unit_amount"] = json!("3");
    // Submit the floor first. The discount must still run before the floor.
    let plan = create(
        t,
        "/plans",
        json!({"name":"Pooled","currency":"USD","prices":[{"price":first},{"price":second}],
        "adjustments":[
            {"adjustment":{"adjustment_type":"minimum","minimum_amount":"18","currency":"USD",
                "item_id":first["item_id"],"applies_to_all":true}},
            {"adjustment":{"adjustment_type":"amount_discount","amount_discount":"12",
                "currency":"USD","applies_to_all":true}}
        ]}),
    );
    let sub = create(
        t,
        "/subscriptions",
        json!({"plan_id":plan["id"],"customer_id":id,"start_date":LO}),
    );
    ingest(t, json!([report("pooled", "a", 5, LO)]));
    let prices = plan["prices"].as_array().unwrap();
    assert_eq!(prices.len(), 2);
    assert_ne!(prices[0]["id"], prices[1]["id"]);
    let mut batch = scope(&id);
    batch["price_evaluations"] = json!([{"price_id":prices[0]["id"]},{"price_id":prices[1]["id"]}]);
    let gross = read(t, MULTI, batch.clone());
    let path = format!(
        "/subscriptions/{}/costs?timeframe_start={LO}&timeframe_end={HI}",
        sub["id"].as_str().unwrap()
    );
    let costs = get(t, &path);
    let day = &costs["data"][0];
    assert_eq!(day["subtotal"], "20.00");
    assert_eq!(day["total"], "18.00");
    let lines = day["per_price_costs"].as_array().unwrap();
    assert_eq!(lines.len(), 2);
    // Proportional shares 3/9 leave 2/6. Split the 10 shortfall equally.
    for (name, subtotal, total) in [
        ("Calls", "5.00", "7.00"),
        ("Premium calls", "15.00", "11.00"),
    ] {
        let price = prices.iter().find(|p| p["name"] == name).unwrap();
        let line = lines.iter().find(|l| l["price_id"] == price["id"]).unwrap();
        assert_eq!(line["quantity"], 5);
        assert_eq!(line["subtotal"], subtotal);
        assert_eq!(line["total"], total);
        let evaluation = gross
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["price_id"] == price["id"])
            .unwrap();
        assert_eq!(evaluation["currency"], "USD");
        assert_eq!(
            evaluation["price_groups"],
            json!([{"grouping_values":[],"quantity":5,"amount":subtotal}])
        );
    }
    assert_eq!(read(t, MULTI, batch), gross);
    assert_eq!(get(t, &path), costs);
}

#[test]
fn real_plan_adjustments_apply_only_to_the_subscription() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("adjustments.db");
    let (c, p, id) = launch(Some(&db));
    let t = &c.twin;
    let mut tier = model(&p, "tiered", tiers());
    tier["reference_id"] = json!("my-tier");
    let plan = create(
        t,
        "/plans",
        json!({"name":"Discounts","currency":"USD","prices":[{"price":tier}],
        "adjustments":[{"adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.25,"applies_to_all":true}},
        {"adjustment":{"adjustment_type":"amount_discount","currency":"USD","amount_discount":"0.50","applies_to_all":true}},
        {"adjustment":{"adjustment_type":"usage_discount","currency":"USD","usage_discount":2,"is_invoice_level":false,"applies_to_price_ids":["my-tier"]}}]}),
    );
    let sub = create(
        t,
        "/subscriptions",
        json!({"customer_id":id,"plan_id":plan["id"],"start_date":LO}),
    );
    ingest(t, json!([report("calls", "a", 11, LO)]));
    let costs = get(
        t,
        &format!(
            "/subscriptions/{}/costs?timeframe_start={LO}&timeframe_end={HI}",
            sub["id"].as_str().unwrap()
        ),
    );
    assert_eq!(costs["data"][0]["subtotal"], "5.10");
    assert_eq!(costs["data"][0]["total"], "3.00");
    let state: State = serde_json::from_slice(&bytes(&db)).unwrap();
    let sim = simulate(
        &state,
        "remove discounts",
        LO.parse().unwrap(),
        HI.parse().unwrap(),
        &[sub["id"].as_str().unwrap()],
        &[Scenario {
            adjustments: Some(vec![]),
            ..Default::default()
        }],
    )
    .unwrap();
    assert_eq!(
        sim["results"][0]["totals"][0],
        json!({"currency":"USD","baseline":"3.00","scenario":"5.10","delta":"2.10"})
    );
    let path = format!(
        "/prices/{}/evaluate",
        plan["prices"][0]["id"].as_str().unwrap()
    );
    assert_eq!(read(t, &path, scope(&id))[0]["amount"], "5.10");
}

#[test]
fn matrix_grouped_daily_cadence_and_dimensional_prices() {
    let (c, p, id) = launch(None);
    let t = &c.twin;
    let group = create(
        t,
        "/dimensional_price_groups",
        json!({"name":"Route","external_dimensional_price_group_id":"route","dimensions":["cluster","cloud"],"billable_metric_id":p["billable_metric_id"]}),
    );
    let mut scoped = p.clone();
    scoped["dimensional_price_configuration"] =
        json!({"external_dimensional_price_group_id":"route","dimension_values":["east","AWS"]});
    let stored = create(t, "/prices", scoped.clone());
    assert_eq!(
        stored["dimensional_price_configuration"]["dimensional_price_group_id"],
        group["id"]
    );
    let mut west = preview(7);
    west["properties"]["cluster"] = json!("west");
    let mut next = preview(2);
    next["timestamp"] = json!(HI);
    let mut daily = model(&p, "tiered", tiers());
    daily["cadence"] = json!("custom");
    daily["billing_cycle_configuration"] = json!({"duration_unit":"day","duration":1});
    let prices = [
        model(
            &p,
            "matrix",
            json!({"dimensions":["cluster","cloud"],"default_unit_amount":"1","scaling_factor":2,
            "matrix_values":[{"dimension_values":["east","AWS"],"unit_amount":"3","scaling_factor":0.5}]}),
        ),
        model(
            &p,
            "grouped_tiered",
            json!({"grouping_key":"cluster","tiers":[{"tier_lower_bound":"0","unit_amount":"0.50"},{"tier_lower_bound":"10","unit_amount":"0.10"}]}),
        ),
        model(&p, "tiered", tiers()),
        daily,
        scoped,
        model(
            &p,
            "bulk_with_filters",
            json!({"tiers":[{"tier_lower_bound":"0","unit_amount":"1"},{"tier_lower_bound":"18","unit_amount":"0.5"}],"filters":[{"property_key":"cluster","property_value":"east"}]}),
        ),
    ];
    let mut b = what_if(&id, &prices, json!([preview(9), west, next]));
    b["price_evaluations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"price_id":stored["id"]}));
    b["timeframe_end"] = json!(NOW);
    let data = read(t, PREVIEW, b);
    assert_eq!(
        amounts(&data),
        ["30.50", "8.60", "5.80", "6.60", "22.00", "5.50", "22.00"]
    );
    assert_eq!(data[5]["price_groups"][0]["quantity"], 11);
}

#[test]
fn exact_shares_prorated_limits_conversion_and_capped_tier_fixtures() {
    let (c, p, _) = launch(None);
    let t = &c.twin;
    let token_price = |unit: &str| {
        let mut input = p.clone();
        input["unit_config"]["unit_amount"] = json!(unit);
        let mut price = create(t, "/prices", input);
        price["currency"] = json!("tokens");
        price["conversion_rate"] = json!(0.5);
        price
    };
    let mut price = token_price("1");
    let other = token_price("3");
    let line = |n: &str| Line::new(&price, d(n), rate(&price, &d(n)).unwrap());
    let premium = Line::new(&other, d("5"), rate(&other, &d("5")).unwrap());
    let lines = adjust(
        vec![line("5"), premium],
        &[
            json!({"adjustment_type":"minimum","minimum_amount":"18","currency":"tokens"}),
            json!({"adjustment_type":"amount_discount","amount_discount":"12",
                "filters":[{"field":"currency","operator":"includes","values":["tokens"]}]}),
            json!({"adjustment_type":"maximum","maximum_amount":"12","currency":"USD"}),
        ],
    )
    .unwrap();
    for (line, share) in lines.iter().zip(["3", "9"]) {
        assert_eq!(
            line.effects,
            vec![
                ("amount_discount".into(), -d(share)),
                ("minimum".into(), d("5"))
            ]
        );
    }
    assert_eq!(lines[0].adjusted_subtotal, d("7"));
    assert_eq!(lines[1].adjusted_subtotal, d("11"));
    let mut half = line("5");
    half.served_fraction = d("0.5");
    let half = adjust(
        vec![half],
        &[
            json!({"adjustment_type":"maximum","maximum_amount":"14"}),
            json!({"adjustment_type":"minimum","minimum_amount":"24"}),
        ],
    )
    .unwrap();
    assert_eq!(half[0].adjusted_subtotal, d("7"));
    let net = adjust(
        vec![line("100")],
        &[json!({"adjustment_type":"percentage_discount","percentage_discount":0.1})],
    )
    .unwrap();
    assert_eq!(convert(&net[0], &d("60"), &[]).unwrap(), d("15"));
    assert_eq!(
        convert(&line("1600"), &d("0"), &[d("650"), d("520")]).unwrap(),
        d("150")
    );
    let tiny = adjust(
        vec![line("1")],
        &[json!({"adjustment_type":"amount_discount","amount_discount":"0.004"})],
    )
    .unwrap();
    assert_eq!(display(&tiny[0].adjusted_subtotal), "0.996");
    let tie = adjust(
        vec![line("1")],
        &[json!({"adjustment_type":"amount_discount","amount_discount":"0.005"})],
    )
    .unwrap();
    // Rating keeps both signs exact. Posting to cents belongs to invoices.
    assert_eq!(display(&tie[0].effects[0].1), "-0.005");
    assert_eq!(display(&tie[0].adjusted_subtotal), "0.995");
    let mut fixed = price.clone();
    fixed["price_type"] = json!("fixed_price");
    let no_floor = adjust(
        vec![Line::new(&fixed, d("1"), d("2"))],
        &[json!({"adjustment_type":"minimum","minimum_amount":"50"})],
    )
    .unwrap();
    assert_eq!(no_floor[0].adjusted_subtotal, d("2"));
    price["conversion_rate"] = Value::Null;
    price["conversion_rate_config"] =
        json!({"conversion_rate_type":"tiered","tiered_config":tiers()});
    assert_eq!(
        convert(&Line::new(&price, d("11"), d("11")), &d("0"), &[]).unwrap(),
        d("5.1")
    );
    let fixture = json!([{"min":"10","max_total":"15","unit_price":"1"},{"min":"1","max_total":"8","unit_price":"2"}]);
    for (q, n) in [
        ("0", "0"),
        ("1", "2"),
        ("9", "8"),
        ("10", "10"),
        ("16", "15"),
    ] {
        assert_eq!(capped_tiers(&fixture, &d(q)).unwrap(), d(n));
    }
}

#[test]
fn computed_parameters_preview_scope_and_unsupported_rules() {
    let c = Client::launch(
        None,
        json!({"run":"seeded","mode":"test","account":"synthetic"}),
    );
    c.ok(json!({"op":"initialize","revision":"synthetic-1","settings":{"clock":NOW,"grace_seconds":{"reports":1209600},
        "providers":{"metrics":{"definitions":{"m":{"id":"m","item":{"id":"i"},"status":"active",
        "sql":"SELECT SUM(units) * {{factor}} FROM events","parameter_definitions":[{"name":"factor","default_value":2}]}}}}}}));
    let t = &c.twin;
    let a = create(
        t,
        "/customers",
        json!({"name":"A","external_customer_id":"a","email":"a@example.invalid"}),
    );
    let other = create(
        t,
        "/customers",
        json!({"name":"B","email":"b@example.invalid"}),
    );
    let p = json!({"name":"Tiny","billable_metric_id":"m","item_id":"i","model_type":"unit","currency":"USD","cadence":"monthly","unit_config":{"unit_amount":"0.000000000000000000000000000001"}});
    let mut alias = preview(1);
    alias["external_customer_id"] = json!("a");
    let mut wrong = preview(700);
    wrong["customer_id"] = other["id"].clone();
    let mut b = what_if(
        &a["id"],
        &[p.clone(), p.clone()],
        json!([preview(2), alias, wrong]),
    );
    b["price_evaluations"][1]["metric_parameter_overrides"] = json!({"factor":3});
    let groups = read(t, PREVIEW, b.clone());
    assert_eq!(
        amounts(&groups),
        [
            "0.000000000000000000000000000006",
            "0.000000000000000000000000000009"
        ]
    );
    ingest(t, json!([report("factor", "a", 3, LO)]));
    let mut live = b.clone();
    live.as_object_mut().unwrap().remove("events");
    assert_eq!(read(t, MULTI, live.clone()), groups);
    for (path, mut body) in [(MULTI, live), (PREVIEW, b)] {
        body["price_evaluations"][1]["metric_parameter_overrides"] = json!({"factor":"3"});
        assert_eq!(call(t, path, body, 400), invalid("price evaluation"));
    }
    let unknown = model(
        &p,
        "threshold_total_amount",
        json!({"consumption_table":[{"threshold":"0","total_amount":"2"},{"threshold":"10","total_amount":"10"}]}),
    );
    let mut b = what_if(&a["id"], &[unknown], json!([preview(10)]));
    b["price_evaluations"][0]["grouping_keys"] = json!(["absent"]);
    assert_eq!(call(t, PREVIEW, b, 400)["title"], "Unsupported rating rule");
    let invalid = model(
        &p,
        "package",
        json!({"package_size":0,"package_amount":"1"}),
    );
    call(
        t,
        PREVIEW,
        what_if(&a["id"], &[invalid], json!([preview(3)])),
        400,
    );
}

#[test]
fn individual_rates_allocations_and_model_partitions() {
    let (c, p, id) = launch(None);
    let t = &c.twin;
    let mut a = preview(10);
    a["properties"]["rate"] = json!(0.8);
    a["properties"]["day"] = json!("Monday");
    let mut b = preview(3);
    b["properties"]["cluster"] = json!("west");
    b["properties"]["day"] = json!("Tuesday");
    let mut x = preview(2);
    x["properties"]["day"] = json!("Monday");
    x["properties"]["rate"] = json!(1001);
    let prices = [
        model(
            &p,
            "unit_with_multiplier",
            json!({"unit_amount":"2","multiplier_key":"rate","display_name_key":"label","default_display_name":"List"}),
        ),
        model(
            &p,
            "event_output",
            json!({"unit_rating_key":"rate","default_unit_rate":"0.5"}),
        ),
        model(&p, "event_output", json!({"unit_rating_key":"rate"})),
        model(
            &p,
            "metered_allowance",
            json!({"grouping_key":"cluster","consumption_grouping_value":"east","allowance_grouping_value":"west","unit_amount":"2"}),
        ),
        model(
            &p,
            "daily_credit_allowance",
            json!({"event_day_property":"day","daily_allowance":"5","dimensions":["cluster"],"default_unit_amount":"1","matrix_values":[{"dimension_values":["east"],"unit_amount":"2"}]}),
        ),
        model(
            &p,
            "unit_with_percent",
            json!({"unit_amount":"4","percent":"25"}),
        ),
        model(
            &p,
            "package_with_allocation",
            json!({"package_size":"10","allocation":"5","package_amount":"0.8"}),
        ),
        model(
            &p,
            "tiered_package",
            json!({"package_size":"10","tiers":[{"tier_lower_bound":"0","per_unit":"5"},{"tier_lower_bound":"10","per_unit":"3"}]}),
        ),
        model(
            &p,
            "grouped_tiered_package",
            json!({"grouping_key":"cluster","package_size":"10","tiers":[{"tier_lower_bound":"0","per_unit":"5"},{"tier_lower_bound":"10","per_unit":"3"}]}),
        ),
        model(
            &p,
            "grouped_allocation",
            json!({"grouping_key":"cluster","allocation":"5","overage_unit_rate":"2"}),
        ),
        model(
            &p,
            "cumulative_grouped_allocation",
            json!({"grouping_key":"cluster","group_allocation":"5","cumulative_allocation":"12","unit_amount":"2"}),
        ),
        model(
            &p,
            "grouped_with_min_max_thresholds",
            json!({"grouping_key":"cluster","minimum_charge":"5","maximum_charge":"10","per_unit_rate":"1"}),
        ),
        model(
            &p,
            "grouped_with_prorated_minimum",
            json!({"grouping_key":"cluster","unit_rate":"1","minimum":"5"}),
        ),
        model(
            &p,
            "matrix_with_display_name",
            json!({"dimension":"cluster","unit_amounts":[{"dimension_value":"east","unit_amount":"2","display_name":"East"},{"dimension_value":"west","unit_amount":"1","display_name":"West"}]}),
        ),
        model(
            &p,
            "grouped_tiered_matrix",
            json!({"dimension":"cluster","default_unit_amount":"1","tiers":[{"dimension_value":"east","tier_lower_bound":"0","unit_amount":"2"},{"dimension_value":"east","tier_lower_bound":"10","unit_amount":"1"}]}),
        ),
        model(
            &p,
            "scalable_matrix_with_unit_pricing",
            json!({"first_dimension":"cluster","grouping_key":"day","unit_price":"2","matrix_scaling_factors":[{"first_dimension_value":"east","scaling_factor":"0.5"},{"first_dimension_value":"west","scaling_factor":"2"}]}),
        ),
    ];
    let groups = read(t, PREVIEW, what_if(&id, &prices, json!([a, b, x])));
    assert_eq!(
        amounts(&groups),
        [
            "26.00", "2011.50", "2010.00", "18.00", "19.00", "15.00", "0.80", "8.00", "13.00",
            "14.00", "20.00", "15.00", "17.00", "27.00", "25.00", "24.00"
        ]
    );
    assert_eq!(groups[2]["price_groups"][0]["quantity"], 12);
}

#[test]
fn daily_allowance_uses_one_typed_day_across_cells_in_any_order() {
    let (c, base, id) = launch(None);
    let price = model(
        &base,
        "daily_credit_allowance",
        json!({
            "event_day_property":"day", "daily_allowance":"5", "dimensions":["cluster"],
            "matrix_values":[{"dimension_values":["east"], "unit_amount":"1"}],
            "default_unit_amount":"1"
        }),
    );
    let mut east = preview(4);
    east["properties"]["day"] = json!(1);
    let mut west = east.clone();
    west["properties"]["cluster"] = json!("west");
    let mut body = what_if(&id, &[price], json!([]));
    for (day, expected) in [
        (json!("1"), "0.00"),
        (json!(2), "0.00"),
        (json!(1.0), "3.00"),
    ] {
        west["properties"]["day"] = day;
        body["events"] = json!([east, west]);
        assert_eq!(amounts(&read(&c.twin, PREVIEW, body.clone())), [expected]);
    }

    let mut other_east = east.clone();
    other_east["properties"]["day"] = json!(1.0);
    west["properties"]["day"] = json!(1);
    body["price_evaluations"][0]["grouping_keys"] = json!(["day"]);
    for events in [
        json!([east, other_east, west]),
        json!([west, other_east, east]),
    ] {
        body["events"] = events;
        assert_eq!(
            read(&c.twin, PREVIEW, body.clone())[0]["price_groups"],
            json!([{"grouping_values":[1],"quantity":12,"amount":"7.00"}])
        );
    }
}

#[test]
fn inline_licensed_usage_requires_unit_pricing_on_both_batch_routes() {
    let (c, mut unit, id) = launch_with_providers(
        None,
        json!({"catalog":{"licenses":{"seat":{"name":"Seats","grouping_key":"seat_id"}}}}),
    );
    let tiered = model(&unit, "tiered", tiers());
    unit["license_type_id"] = json!("seat");
    let mut invalid = tiered.clone();
    invalid["license_type_id"] = json!("seat");
    create(&c.twin, "/prices", unit.clone());
    call(&c.twin, "/prices", invalid.clone(), 400);
    let mut event = report("licensed", "a", 4, LO);
    event["properties"]["seat_id"] = json!("s1");
    ingest(&c.twin, json!([event]));
    event.as_object_mut().unwrap().remove("idempotency_key");
    for path in [PREVIEW, MULTI] {
        let mut body = scope(&id);
        if path == PREVIEW {
            body["events"] = json!([event]);
        }
        body["price_evaluations"] = json!([{"price":unit}, {"price":tiered}]);
        assert_eq!(
            amounts(&read(&c.twin, path, body.clone())),
            ["8.00", "2.00"]
        );
        body["price_evaluations"][1]["price"] = invalid.clone();
        call(&c.twin, path, body, 400);
    }
}

#[test]
fn event_output_excludes_unrated_events_before_grouping_and_quantity_checks() {
    let (c, base, id) = launch(None);
    let price = model(&base, "event_output", json!({"unit_rating_key":"rate"}));
    let mut rated = preview(4);
    rated["properties"]["rate"] = json!(2);
    let mut missing = preview(-1);
    missing["properties"]["cluster"] = json!("west");
    let mut body = what_if(&id, &[price], json!([rated, missing]));
    let mut grouped = body["price_evaluations"][0].clone();
    grouped["grouping_keys"] = json!(["cluster"]);
    grouped["price"]["event_output_config"]["default_unit_rate"] = Value::Null;
    body["price_evaluations"]
        .as_array_mut()
        .unwrap()
        .push(grouped);
    let data = read(&c.twin, PREVIEW, body.clone());
    assert_eq!(
        data[0]["price_groups"],
        json!([{"grouping_values":[],"quantity":4,"amount":"8.00"}])
    );
    assert_eq!(
        data[1]["price_groups"],
        json!([{"grouping_values":["east"],"quantity":4,"amount":"8.00"}])
    );

    // Either an explicit rate or a default makes the negative group billable.
    let mut explicit = body.clone();
    explicit["events"][1]["properties"]["rate"] = json!(3);
    call(&c.twin, PREVIEW, explicit, 400);
    body["price_evaluations"][0]["price"]["event_output_config"]["default_unit_rate"] = json!("3");
    call(&c.twin, PREVIEW, body.clone(), 400);
    body["events"][1]["properties"]["units"] = json!(1);
    let mut without_default = body.clone();
    without_default["price_evaluations"][0]["price"]["event_output_config"]
        .as_object_mut()
        .unwrap()
        .remove("default_unit_rate");
    assert_eq!(read(&c.twin, PREVIEW, without_default), data);
    let output = read(&c.twin, PREVIEW, body);
    assert_eq!(amounts(&output), ["11.00", "8.00"]);
    assert_eq!(
        output[0]["price_groups"],
        json!([{"grouping_values":[],"quantity":5,"amount":"11.00"}])
    );
    assert_eq!(output[1], data[1]);
}

#[test]
fn event_output_groups_by_exact_effective_rate_without_changing_query_keys() {
    let (c, base, id) = launch(None);
    let t = &c.twin;
    let peak = create(
        t,
        "/metrics",
        json!({"name":"Peak","item_id":base["item_id"],"description":null,
            "sql":"SELECT MAX(units) FROM events WHERE event_name = 'call'"}),
    );
    let mut price = model(
        &base,
        "event_output",
        json!({"unit_rating_key":"rate","default_unit_rate":"2e0"}),
    );
    price["billable_metric_id"] = peak["id"].clone();
    let stored = create(t, "/prices", price.clone());
    let mut by_cluster = price.clone();
    by_cluster["event_output_config"]["grouping_key"] = json!("cluster");
    let mut numeric = report("numeric", "a", 4, LO);
    numeric["properties"]["rate"] = json!(2);
    let mut text = report("text", "a", 5, LO);
    text["properties"]["rate"] = json!("2.00");
    let mut inherited = report("default", "a", 6, LO);
    inherited["properties"]["cluster"] = json!("west");
    ingest(t, json!([inherited, text, numeric]));
    let mut body = scope(&id);
    body["price_evaluations"] = json!([
        {"price_id":stored["id"]}, {"price":price}, {"price":by_cluster},
        {"price":price,"grouping_keys":["rate"]}
    ]);
    let data = read(t, MULTI, body);
    let merged = json!([{"grouping_values":[],"quantity":6,"amount":"12.00"}]);
    assert_eq!(data[0]["price_groups"], merged);
    assert_eq!(data[1]["price_groups"], merged);
    assert_eq!(
        data[2]["price_groups"],
        json!([{"grouping_values":[],"quantity":11,"amount":"22.00"}])
    );
    assert_eq!(
        data[3]["price_groups"],
        json!([{"grouping_values":[2],"quantity":4,"amount":"8.00"},
               {"grouping_values":["2.00"],"quantity":5,"amount":"10.00"}])
    );

    // Keep distinct decimal rates even beyond the metric engine's precision.
    let mut precise = preview(1);
    precise["properties"]["rate"] = json!("2.00000000000000000000000000001");
    let body = what_if(&id, &[price], json!([preview(6), precise]));
    let data = read(t, PREVIEW, body);
    assert_eq!(data[0]["price_groups"][0]["quantity"], 7);
    assert_eq!(amounts(&data), ["14.00000000000000000000000000001"]);
}

#[test]
fn metered_allowance_measures_only_consumption_and_credit_partitions() {
    let (c, base, id) = launch(None);
    let price = model(
        &base,
        "metered_allowance",
        json!({"grouping_key":"cluster","consumption_grouping_value":"east",
            "allowance_grouping_value":"west","unit_amount":"2"}),
    );
    let mut credit = preview(1);
    credit["properties"]["cluster"] = json!("west");
    let mut unrelated = preview(-1);
    unrelated["properties"]["cluster"] = json!("north");
    let mut body = what_if(&id, &[price], json!([preview(4), credit, unrelated]));
    for units in [json!(-1), json!("unused")] {
        body["events"][2]["properties"]["units"] = units;
        assert_eq!(
            read(&c.twin, PREVIEW, body.clone())[0]["price_groups"],
            json!([{"grouping_values":[],"quantity":4,"amount":"6.00"}])
        );
    }
    for index in [0, 1] {
        let mut invalid = body.clone();
        invalid["events"][index]["properties"]["units"] = json!(-1);
        call(&c.twin, PREVIEW, invalid, 400);
    }
    body["events"][1]["properties"]["units"] = json!(7);
    assert_eq!(
        read(&c.twin, PREVIEW, body)[0]["price_groups"],
        json!([{"grouping_values":[],"quantity":4,"amount":"0.00"}])
    );
}

#[test]
fn quarterly_cumulative_invoices_and_percentage_floor() {
    use orb_twin::{
        metrics::query::Row,
        subscriptions::{self, Calendar},
    };
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("quarter.db");
    let (c, p, id) = launch(Some(&db));
    let t = &c.twin;
    let mut price = model(
        &p,
        "tiered",
        json!({"tiers":[{"first_unit":0,"last_unit":10,"unit_amount":"1"},{"first_unit":10,"last_unit":null,"unit_amount":"2"}]}),
    );
    price["cadence"] = json!("quarterly");
    price["invoicing_cycle_configuration"] = json!({"duration_unit":"month","duration":1});
    let plan = create(
        t,
        "/plans",
        json!({"name":"Quarter","currency":"USD","prices":[{"price":price}]}),
    );
    let sub = create(
        t,
        "/subscriptions",
        json!({"customer_id":id,"plan_id":plan["id"],"start_date":LO}),
    );
    let state: State = serde_json::from_slice(&bytes(&db)).unwrap();
    let terms = subscriptions::load(&state, sub["id"].as_str().unwrap())
        .unwrap()
        .unwrap();
    let metric = &state.resources[&format!("metric.{}", p["billable_metric_id"].as_str().unwrap())];
    let reports = [
        LO,
        "2026-04-01T00:00:00Z",
        "2026-05-01T00:00:00Z",
        "2026-06-01T00:00:00Z",
    ]
    .map(|at| report(at, "a", 10, at));
    let rows: Vec<_> = reports
        .iter()
        .map(|r| Row::new(r, id.as_str().unwrap().into()).unwrap())
        .collect();
    let cuts = installments(
        &state,
        &terms.intervals[0],
        metric,
        &Calendar::new("UTC").unwrap(),
        &rows.iter().collect::<Vec<_>>(),
        "2026-07-01T00:00:00Z".parse().unwrap(),
    )
    .unwrap();
    assert_eq!(
        cuts.iter().map(|i| display(&i.amount)).collect::<Vec<_>>(),
        ["10.00", "20.00", "20.00", "10.00"]
    );
    let config = json!({"percent":0.1,"minimum_amount":"4","maximum_amount":"6","prorated":true});
    for (n, result) in [("10", "2"), ("50", "5"), ("100", "6")] {
        assert_eq!(
            percent_composite(&config, &[d(n)], &d("0.5")).unwrap(),
            d(result)
        );
    }
}

#[test]
fn result_limit_and_effective_usage_after_amendment() {
    let (c, p, id) = launch(None);
    let t = &c.twin;
    let plan = create(
        t,
        "/plans",
        json!({"name":"Corrections","currency":"USD","prices":[{"price":p}]}),
    );
    create(
        t,
        "/subscriptions",
        json!({"customer_id":id,"plan_id":plan["id"],"start_date":LO}),
    );
    let stored = &plan["prices"][0];
    let path = format!("/prices/{}/evaluate", stored["id"].as_str().unwrap());
    for first in [0, 500] {
        ingest(
            t,
            Value::Array(
                (first..first + 500)
                    .map(|i| report(&i.to_string(), "a", 1, LO))
                    .collect(),
            ),
        );
    }
    let mut b = scope(&id);
    b["grouping_keys"] = json!(["idempotency_key"]);
    assert_eq!(read(t, &path, b.clone()).as_array().unwrap().len(), 1000);
    ingest(t, json!([report("1000", "a", 1, LO)]));
    assert_eq!(call(t, &path, b, 400), invalid("price evaluation"));
    let mut amendment = report("0", "a", 3, LO);
    amendment.as_object_mut().unwrap().remove("idempotency_key");
    assert_eq!(
        t.call(
            "/events/0",
            Options {
                method: "PUT",
                body: Some(amendment),
                ..Default::default()
            }
        )
        .status,
        200
    );
    assert_eq!(read(t, &path, scope(&id))[0]["amount"], "2006.00");
}

#[test]
fn numeric_group_order_and_rerating_fractional_service() {
    let (c, p, id) = launch(None);
    let price = model(
        &p,
        "cumulative_grouped_allocation",
        json!({"grouping_key":"sequence","group_allocation":"5","cumulative_allocation":"10","unit_amount":"1"}),
    );
    let mut first = preview(10);
    first["properties"]["sequence"] = json!(2);
    let mut second = preview(2);
    second["properties"]["sequence"] = json!(10);
    // Group 2 has 5 excess. Group 10 then adds 2 over the shared allowance.
    assert_eq!(
        amounts(&read(
            &c.twin,
            PREVIEW,
            what_if(&id, &[price], json!([second, first]))
        )),
        ["7.00"]
    );
    let mut unit = p;
    unit["unit_config"]["prorated"] = json!(true);
    let price = create(&c.twin, "/prices", unit);
    let half = Line::new(&price, d("11"), rate(&price, &d("11")).unwrap())
        .prorate(d("0.5"))
        .unwrap();
    let result=adjust(vec![half],&[
        json!({"adjustment_type":"tiered_percentage_discount","tiers":[{"lower_bound":0,"upper_bound":5,"percentage":0.2},{"lower_bound":5,"upper_bound":null,"percentage":0.5}]}),
        json!({"adjustment_type":"usage_discount","is_invoice_level":false,"usage_discount":2}),
    ]).unwrap();
    assert_eq!(result[0].subtotal, d("11"));
    assert_eq!(result[0].adjusted_subtotal, d("6"));
    let third = d("1") / d("3");
    assert_eq!(display(&third), "0.3333333333333333333333333333");
    assert_eq!(display(&(third * d("3"))), "1.00");
}

#[test]
fn adjustment_filters_require_metric_and_matching_unit() {
    let (client, definition, _) = launch(None);
    let mut usage = create(&client.twin, "/prices", definition);
    usage["pricing_unit_id"] = json!("unit_a");
    let mut composite = usage.clone();
    composite["price_type"] = json!("composite_price");
    composite["billable_metric"] = Value::Null;
    let mut other = usage.clone();
    other["pricing_unit_id"] = json!("unit_b");
    let mut missing = usage.clone();
    missing["pricing_unit_id"] = Value::Null;
    for (operator, expected) in [
        ("includes", ["15", "30", "30", "30"]),
        ("excludes", ["30", "15", "30", "30"]),
    ] {
        let lines = [&usage, &composite, &other, &missing]
            .into_iter()
            .map(|price| Line::new(price, d("1"), d("30")))
            .collect();
        let adjusted = adjust(
            lines,
            &[json!({
                "adjustment_type":"percentage_discount", "percentage_discount":0.5,
                "filters":[
                    {"field":"price_type","operator":operator,"values":["usage"]},
                    {"field":"pricing_unit_id","operator":"includes","values":["unit_a"]}
                ]
            })],
        )
        .unwrap();
        for (line, amount) in adjusted.iter().zip(expected) {
            assert_eq!(line.adjusted_subtotal, d(amount));
        }
    }
}

#[test]
fn orb42_unresolved_model_economics_are_distinct_from_invalid_schemas() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("unresolved.db");
    let (c, base, id) = launch(Some(&db));
    let before = bytes(&db);
    let configs: Value = serde_json::from_str(include_str!("parity/42/models.json")).unwrap();
    let configs = configs.as_object().unwrap();
    assert_eq!(configs.len(), 15); // Fourteen unresolved rules plus public percent.
    assert!(configs.contains_key("percent") && configs.contains_key("threshold_total_amount"));
    let mut east = preview(5);
    east["properties"]["size"] = json!("large");
    let mut west = east.clone();
    west["properties"]["cluster"] = json!("west");
    let unsupported = problem(400, "constraint-violation", "Unsupported rating rule");
    for (name, config) in configs {
        let mut p = model(&base, name, config.clone());
        if matches!(name.as_str(), "minimum_composite" | "percent") {
            p.as_object_mut().unwrap().remove("billable_metric_id");
        }
        let mut body = what_if(&id, &[p], json!([east, west]));
        // Include q=10 exactly on the threshold, and the below-first and above cases.
        for units in if name == "threshold_total_amount" {
            &[0, 4, 9, 10, 11][..]
        } else {
            &[10][..]
        } {
            if name == "threshold_total_amount" {
                body["events"] = json!([preview(*units)]);
            }
            assert_eq!(
                call(&c.twin, PREVIEW, body.clone(), 400),
                unsupported,
                "{name} q={units}"
            );
        }
        body["price_evaluations"][0]["price"][format!("{name}_config")] = json!({});
        assert_eq!(
            call(&c.twin, PREVIEW, body, 400),
            invalid("body.price_evaluations"),
            "{name}"
        );
    }
    assert_eq!(get(&c.twin, "/prices")["data"], json!([]));
    assert_eq!(bytes(&db), before);
}

#[test]
fn orb42_single_price_amendment_preserves_keyed_response_and_refreshes_usage() {
    let (c, p, id) = launch(None);
    let t = &c.twin;
    create(
        t,
        "/customers",
        json!({"name":"B","external_customer_id":"b","email":"b@example.invalid"}),
    );
    let plan = create(
        t,
        "/plans",
        json!({"name":"Correction","currency":"USD","prices":[{"price":p}]}),
    );
    create(
        t,
        "/subscriptions",
        json!({"plan_id":plan["id"],"customer_id":id,"start_date":LO}),
    );
    let path = format!(
        "/prices/{}/evaluate",
        plan["prices"][0]["id"].as_str().unwrap()
    );
    let mut free = report("free", "a", 50, LO);
    free["properties"]["paid"] = json!(false);
    ingest(
        t,
        json!([
            report("first", "a", 3, LO),
            report("last", "a", 5, "2026-03-01T23:59:59.999999999Z"),
            report("end", "a", 100, HI),
            report("other", "b", 90, LO),
            free
        ]),
    );
    let mut body = scope(&id);
    body["filter"] = json!("paid = true");
    body["grouping_keys"] = json!(["cluster", "paid"]);
    let result = |quantity, amount: &str| json!({"data":[{"grouping_values":["east",true],"quantity":quantity,"amount":amount}]});
    let original = result(8, "16.00");
    let keyed = || {
        t.call(
            &path,
            Options {
                method: "POST",
                body: Some(body.clone()),
                headers: &[("idempotency-key", "pre-amend")],
                ..Default::default()
            },
        )
    };
    let first = keyed();
    assert_eq!(first.status, 200);
    assert_eq!(first.headers["idempotency-key"], "pre-amend");
    assert!(!first.headers.contains_key("idempotent-replayed"));
    assert_eq!(first.body, original);
    let mut alias = body.clone();
    alias.as_object_mut().unwrap().remove("customer_id");
    alias["external_customer_id"] = json!("a");
    assert_eq!(call(t, &path, alias.clone(), 200), original);
    let mut edge = body.clone();
    edge["timeframe_start"] = json!("2025-11-25T00:00:00Z");
    assert_eq!(call(t, &path, edge.clone(), 200), original);
    edge["timeframe_start"] = json!("2025-11-24T23:59:59.999999999Z");
    assert_eq!(call(t, &path, edge, 400), invalid("price evaluation"));
    assert_eq!(
        call(t, "/prices/missing/evaluate", body.clone(), 404),
        problem(404, "resource-not-found", "Price or customer not found")
    );

    let amend = |alias: &str| {
        let mut event = report("first", alias, 4, LO);
        event.as_object_mut().unwrap().remove("idempotency_key");
        t.call(
            "/events/first",
            Options {
                method: "PUT",
                body: Some(event),
                ..Default::default()
            },
        )
    };
    let rejected = amend("b");
    assert_eq!(rejected.status, 400);
    assert_eq!(
        rejected.body,
        problem(
            400,
            "constraint-violation",
            "Event customer and timestamp cannot change"
        )
    );
    assert_eq!(call(t, &path, body.clone(), 200), original);
    for _ in 0..2 {
        let reply = amend("a");
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, json!({"amended":"first"}));
        assert_eq!(call(t, &path, alias.clone(), 200), result(9, "18.00"));
    }
    let retry = keyed();
    assert_eq!(retry.status, 200);
    assert_eq!(retry.headers["idempotent-replayed"], "true");
    assert_eq!(retry.body, original);
    assert_eq!(call(t, &path, body, 200), result(9, "18.00"));
}

#[test]
fn orb42_quote_vcr_keeps_preview_groups_and_retries_out_of_stored_usage() {
    let tape: Value = serde_json::from_str(include_str!("parity/42/quote.json")).unwrap();
    let post = |target: &str, body: Value| json!({"method":"POST","account":"synthetic","target":target,"headers":{},"body":body});
    let customer = post(
        "/customers",
        json!({"name":"Synthetic","email":"a@example.invalid","currency":"USD","external_customer_id":"shared"}),
    );
    let item = post("/items", json!({"name":"Calls"}));
    let metric = post(
        "/metrics",
        json!({"name":"Calls","description":null,"item_id":"{{item}}","sql":"SELECT SUM(units) FROM events WHERE event_name = 'call'"}),
    );
    let price = json!({"name":"Calls","item_id":"{{item}}","billable_metric_id":"{{metric}}",
        "model_type":"tiered","tiered_config":tiers(),"currency":"USD","cadence":"monthly"});
    let base = scope(&json!("{{customer}}"));
    let mut batch = base.clone();
    batch["price_evaluations"] =
        json!([{"price":price},{"price":price,"grouping_keys":["cluster"]}]);
    let stored = post(MULTI, batch.clone());
    batch["events"] = json!([
        {"event_name":"call","timestamp":LO,"properties":{"units":6,"cluster":"west"}},
        {"event_name":"call","timestamp":LO,"properties":{"units":5,"cluster":"east"}}
    ]);
    let mut quote = post(PREVIEW, batch);
    quote["headers"] = json!({"idempotency-key":"quote"});
    let mut conflict = quote.clone();
    conflict["body"]["events"].as_array_mut().unwrap().pop();
    let requests = [
        customer,
        item,
        metric,
        stored.clone(),
        quote.clone(),
        conflict,
        quote,
        stored.clone(),
        post("/prices/missing/evaluate", base),
        stored,
    ]
    .into_iter()
    .enumerate()
    .map(|(i, request)| (i as i64, request))
    .collect::<Vec<_>>();
    let replies = strict::replay("rating-quote", &tape, &requests).unwrap();
    let rows = &replies[4]["body"]["data"];
    assert_eq!(rows[0]["price_groups"][0]["amount"], "5.10");
    // Twin-only: typed group ordering and a fresh graduated ladder for each group.
    assert_eq!(
        rows[1]["price_groups"],
        json!([
            {"grouping_values":["east"],"quantity":5,"amount":"2.50"},
            {"grouping_values":["west"],"quantity":6,"amount":"3.00"}
        ])
    );
    assert_eq!(replies[5]["status"], 409);
    assert_eq!(replies[6]["headers"]["idempotent-replayed"], "true");
    assert_eq!(replies[6]["body"], replies[4]["body"]);
    assert_eq!(
        replies[3]["body"]["data"][0]["price_groups"][0]["quantity"],
        0
    );
    assert_eq!(replies[3], replies[7]);
    assert_eq!(replies[3], replies[9]);
}

#[test]
fn orb42_line_discount_precedes_pool_and_advance_fees_reject_shared_credits() {
    let (c, mut base, _) = launch(None);
    let first = create(&c.twin, "/prices", base.clone());
    let second = create(&c.twin, "/prices", base.clone());
    let pool = json!({"adjustment_type":"amount_discount","amount_discount":"3","currency":"USD","applies_to_all":true});
    // Pool 3 over 5/10 after halving only the first line. Running amount
    // discounts first would produce a different total and different shares.
    let adjusted = adjust(
        vec![
            Line::new(&first, d("5"), d("10")),
            Line::new(&second, d("5"), d("10")),
        ],
        &[
            pool.clone(),
            json!({"adjustment_type":"percentage_discount","percentage_discount":0.5,
            "applies_to_price_ids":[first["id"]],"is_invoice_level":false}),
        ],
    )
    .unwrap();
    assert_eq!(adjusted[0].adjusted_subtotal, d("4"));
    assert_eq!(adjusted[1].adjusted_subtotal, d("8"));
    assert_eq!(convert(&adjusted[0], &d("3"), &[]).unwrap(), d("1"));
    assert!(convert(&adjusted[0], &d("5"), &[]).is_err());

    base.as_object_mut().unwrap().remove("billable_metric_id");
    base["fixed_price_quantity"] = json!(1);
    base["billed_in_advance"] = json!(true);
    let advance = create(&c.twin, "/prices", base);
    let fee = Line::new(&advance, d("1"), d("2"));
    assert!(convert(&fee, &d("1"), &[]).is_err());
    // Local guard only. The guides disagree on mixed billing modes.
    let err = adjust(vec![Line::new(&first, d("5"), d("10")), fee], &[pool]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "Unsupported rating rule: mixed adjustment scope"
    );
}
