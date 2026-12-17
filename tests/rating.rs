//! Synthetic production HTTP + frozen SQLite integration scenarios.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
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
    let package = model(
        &base,
        "package",
        json!({"package_size":10,"package_amount":"0.80"}),
    );
    let bulk = model(
        &base,
        "bulk",
        json!({"tiers":[{"maximum_units":10,"unit_amount":"0.50"},{"maximum_units":null,"unit_amount":"0.10"}]}),
    );
    let mut body = scope(&id);
    body["price_evaluations"] =
        json!([{"external_price_id":"tier"},{"price":package},{"price":bulk}]);
    ingest(t, json!([report("10", "a", 10, LO)]));
    let ten = read(t, MULTI, body.clone());
    assert_eq!(amounts(&ten), ["5.00", "0.80", "5.00"]);
    assert_eq!(ten[0]["price_id"], stored["id"]);
    assert_eq!(ten[1]["inline_price_index"], 1);
    ingest(t, json!([report("1", "a", 1, LO)]));
    let eleven = read(t, MULTI, body);
    assert_eq!(amounts(&eleven), ["5.10", "1.60", "1.10"]);
    let line = Line::new(&stored, d("11"), d("5.10"));
    let adjusted=adjust(vec![line],&[
        json!({"adjustment_type":"percentage_discount","percentage_discount":0.25,"applies_to_all":true}),
        json!({"adjustment_type":"amount_discount","currency":"USD","amount_discount":"0.50"}),
        json!({"adjustment_type":"usage_discount","is_invoice_level":false,"usage_discount":2,"applies_to_price_ids":[stored["id"]]})
    ]).unwrap();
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
    ingest(t, json!([report("live", "a", 99, LO)]));
    let before = bytes(&db);
    let b = what_if(&id, std::slice::from_ref(&p), json!(vec![preview(1); 500]));
    let data = read(t, PREVIEW, b.clone());
    assert_eq!(
        data[0]["price_groups"],
        json!([{"grouping_values":[],"quantity":500,"amount":"1000.00"}])
    );
    let mut too_many = b;
    too_many["events"].as_array_mut().unwrap().push(preview(1));
    call(t, PREVIEW, too_many, 400);
    let mut many = what_if(&id, &vec![p.clone(); 100], json!([preview(1)]));
    assert_eq!(
        read(t, PREVIEW, many.clone()).as_array().unwrap().len(),
        100
    );
    many["price_evaluations"]
        .as_array_mut()
        .unwrap()
        .push(json!({"price":p}));
    call(t, PREVIEW, many, 400);
    let good = what_if(&id, &[p], json!([preview(1)]));
    for field in ["customer_id", "price_evaluations", "events"] {
        let mut b = good.clone();
        b.as_object_mut().unwrap().remove(field);
        call(t, PREVIEW, b, 400);
    }
    for bad in [json!({"nested":{}}), json!({"x":null}), json!({"x":[1]})] {
        let mut b = good.clone();
        b["events"][0]["properties"] = bad;
        call(t, PREVIEW, b, 400);
    }
    let mut b = good;
    b["events"][0]["timestamp"] = json!("2026-03-01T01:00:00+01:00");
    call(t, PREVIEW, b, 400);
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
    let log = t.get(&ledger).body;
    assert_eq!(log["data"][0]["amount"], 7);
    let counts = t.get(&volume).body;
    assert_eq!(
        counts["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["count"].as_i64().unwrap())
            .sum::<i64>(),
        2
    );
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
    for row in changes["customers"].as_array().unwrap() {
        assert_eq!(
            row["delta"],
            if row["customer_id"] == id {
                "4.00"
            } else {
                "6.00"
            }
        );
        assert_eq!(row["percent"], "50.00");
    }
    assert_eq!(result["results"][1]["totals"][0]["delta"], "0.00");
    assert_eq!(run(), result);
    assert_eq!(t.get(&ledger).body, log);
    assert_eq!(t.get(&volume).body, counts);
    assert_eq!(before, bytes(&db));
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
    let mut price = create(t, "/prices", p);
    price["currency"] = json!("tokens");
    price["conversion_rate"] = json!(0.5);
    let line = |n: &str| Line::new(&price, d(n), d(n));
    let lines=adjust(vec![line("5"),line("15")],&[
        json!({"adjustment_type":"minimum","minimum_amount":"18","currency":"tokens"}),
        json!({"adjustment_type":"amount_discount","amount_discount":"12","filters":[{"field":"currency","operator":"includes","values":["tokens"]}]}),
        json!({"adjustment_type":"maximum","maximum_amount":"12","currency":"USD"})
    ]).unwrap();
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
    c.ok(json!({"op":"initialize","revision":"synthetic-1","settings":{"clock":NOW,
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
    b["price_evaluations"][1]["metric_parameter_overrides"] = json!({"factor":"3"});
    call(t, PREVIEW, b, 400);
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
    assert_eq!(amounts(&read(&c.twin, PREVIEW, body)), ["11.00", "8.00"]);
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
    assert_eq!(amounts(&read(&c.twin, PREVIEW, body)), ["0.00"]);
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
    call(t, &path, b, 400);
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
