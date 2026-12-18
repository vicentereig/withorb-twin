//! Synthetic HTTP scenarios. The implementation and fixtures both use the
//! service's SQLite transaction and the same effective event projection.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "vcr/strict.rs"]
mod strict;
use common::{Options, Twin};
use control::Client;
use orb_twin::runtime::Instant;
use serde_json::{Value, json};
use std::path::Path;

const NOW: &str = "2026-03-10T12:00:00Z";
const START: &str = "2026-03-07T08:00:00Z";
const END: &str = "2026-03-10T07:00:00Z";
const FIRST: &str = "2026-03-07T09:00:00Z";
const SECOND: &str = "2026-03-08T08:00:00Z";

fn launch(db: Option<&Path>, metrics: Value) -> Client {
    let c = Client::launch(
        db,
        json!({"run":"metrics","account":"synthetic","mode":"test"}),
    );
    c.ok(
        json!({"op":"initialize","revision":"synthetic-1","settings":{
        "clock":NOW,"flags":{"customer_hierarchy":true},"grace_seconds":{"reports":1209600},"providers":{"metrics":metrics}}}),
    );
    c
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
fn get(t: &Twin, path: &str) -> Value {
    call(t, "GET", path, Value::Null, 200)
}
fn post(t: &Twin, path: &str, body: Value) -> Value {
    call(t, "POST", path, body, 201)
}
// Error kinds follow spec/http.md. The exact strings are twin-only.
fn invalid(error: Value, field: &str) {
    assert_eq!(
        error,
        json!({
            "status":400,"title":"Invalid request","detail":"Invalid request",
            "type":"https://docs.withorb.com/reference/error-responses#400-request-validation-errors",
            "validation_errors":[format!("Invalid or missing {field}")]
        })
    );
}
fn reject_transition(t: &Twin, path: &str, op: &str, expected: &Value) {
    assert_eq!(&get(t, path), expected);
    let error = call(t, "POST", &format!("{path}/{op}"), Value::Null, 400);
    assert_eq!(
        error,
        json!({
            "status":400,"title":"Invalid metric status transition","detail":"Invalid metric status transition",
            "type":"https://docs.withorb.com/reference/error-responses#400-constraint-violation"
        })
    );
    assert_eq!(&get(t, path), expected);
}
fn customer(t: &Twin, alias: &str) -> Value {
    post(
        t,
        "/customers",
        json!({"external_customer_id":alias,"name":"Meter test","email":"metrics@example.invalid","timezone":"America/Los_Angeles"}),
    )
}
fn event(id: &str, at: &str, n: i64) -> Value {
    json!({"event_name":"calls","timestamp":at,"external_customer_id":"a","idempotency_key":id,
        "properties":{"units":n,"user":"one","cluster":"east","provider":"aws","paid":true}})
}
fn ingest(t: &Twin, events: Value) {
    assert_eq!(
        call(t, "POST", "/ingest", json!({"events":events}), 200)["validation_failed"],
        json!([])
    );
}
fn series(body: &Value) -> Value {
    assert_eq!(body["data"].as_array().unwrap().len(), 1, "{body}");
    Value::Array(
        body["data"][0]["usage"]
            .as_array()
            .unwrap()
            .iter()
            .map(|u| u["quantity"].clone())
            .collect(),
    )
}
fn definition(sql: &str) -> Value {
    json!({"id":"m","status":"active","name":"Calls","description":null,"metadata":{},"sql":sql,
        "created_at":START,"item":{"id":"fixture","name":"Item","created_at":START,"metadata":{},"external_connections":[]}})
}
fn timeline(p: Value) -> Value {
    json!({"external_customer_id":"a","start":START,"end":"2026-03-11T07:00:00Z","prices":[p]})
}
fn seed(sql: &str) -> Value {
    json!({"definitions":{"m":definition(sql)},"timelines":{"s":timeline(json!({"billable_metric_id":"m"}))}})
}
fn price(item: &Value, metric: &Value) -> Value {
    json!({"name":"Calls","currency":"USD","cadence":"monthly","item_id":item,"billable_metric_id":metric,"model_type":"unit","unit_config":{"unit_amount":"1"}})
}
fn reject_price(t: &Twin, body: &Value, field: &str) {
    let before = get(t, "/prices");
    invalid(call(t, "POST", "/prices", body.clone(), 400), field);
    assert_eq!(get(t, "/prices"), before);
}

#[test]
fn keyed_draft_create_conflict_and_replay() {
    let tape = serde_json::from_str(include_str!("parity/39/create.json")).unwrap();
    let create = json!({"account":"synthetic","method":"POST","target":"/metrics",
        "headers":{"idempotency-key":"calls-create"},
        "body":{"name":"Calls","description":null,"item_id":"{{item}}",
            "sql":"SELECT COUNT(*) FROM events","status":"draft"}});
    let mut conflicting = create.clone();
    conflicting["body"]["status"] = json!("active");
    let read =
        |target: &str| json!({"account":"synthetic","method":"GET","target":target,"headers":{}});
    let requests = [
        (
            0,
            json!({"account":"synthetic","method":"POST","target":"/items","headers":{},"body":{"name":"Requests"}}),
        ),
        (1, create.clone()),
        (1, read("/metrics/{{metric}}")),
        (2, conflicting),
        (2, read("/metrics/{{metric}}")),
        (3, create),
        (3, read("/metrics")),
    ];
    let replies = strict::replay("METRICS-01", &tape, &requests).unwrap();
    assert_eq!(replies[1]["body"], replies[5]["body"]);
    assert_eq!(replies[6]["body"]["data"], json!([replies[1]["body"]]));
}

#[test]
fn draft_to_catalog_to_live_schedule_archive_restart_and_correct() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("metrics.db");
    let c = launch(Some(&db), json!({}));
    let t = &c.twin;
    let item = post(t, "/items", json!({"name":"Requests"}))["id"].clone();
    let draft = post(
        t,
        "/metrics",
        json!({"name":"Calls","item_id":item,"status":"draft","description":null,
        "sql":"select count(*) from events","metadata":{"key":"1","remove":"me"}}),
    );
    assert_eq!(draft["status"], "draft");
    let path = format!("/metrics/{}", draft["id"].as_str().unwrap());
    let mut p = price(&item, &draft["id"]);
    p["unit_config"]["unit_amount"] = json!("0.125");
    reject_price(t, &p, "billable_metric_id");
    reject_transition(t, &path, "archive", &draft);
    let partial = call(
        t,
        "PUT",
        &path,
        json!({"metadata":{"remove":null},"description":"Test"}),
        200,
    );
    assert_eq!(partial["metadata"], json!({"key":"1"}));
    assert_eq!(get(t, &path), partial);
    let sql = "SELECT SUM(units) FROM events WHERE event_name='calls'";
    let edit = call(t, "PUT", &path, json!({"sql":sql,"metadata":null}), 200);
    assert_eq!(edit["metadata"], json!({}));
    assert_eq!(edit["name"], "Calls");
    assert_eq!(edit["description"], "Test");
    assert_eq!(edit["sql"], sql);
    assert_eq!(get(t, &path), edit);
    let active = call(t, "POST", &format!("{path}/publish"), Value::Null, 200);
    assert_eq!(active["status"], "active");
    reject_transition(t, &path, "publish", &active);
    // Isolate publication from the separate guard on a linked price.
    for (field, body) in [
        ("name", json!({"name":" "})),
        (
            "sql",
            json!({"sql":"SELECT COUNT(*) FROM events","name":"wrong"}),
        ),
    ] {
        assert_eq!(get(t, &path), active);
        invalid(call(t, "PUT", &path, body, 400), field);
        assert_eq!(get(t, &path), active);
    }
    let old_price = post(t, "/prices", p.clone());
    ingest(t, json!([event("original", FIRST, 6)]));
    customer(t, "a");
    let plan = post(
        t,
        "/plans",
        json!({"name":"Metered","currency":"USD","prices":[{"price":p}]}),
    );
    let sub = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"a","plan_id":plan["id"],"start_date":START}),
    );
    let usage = format!("/subscriptions/{}/usage", sub["id"].as_str().unwrap());
    let before = get(t, &usage);
    assert_eq!(series(&before), json!([6]));
    assert_eq!(before["data"][0]["view_mode"], "cumulative");
    assert_eq!(get(t, "/metrics?status=active")["data"], json!([active]));
    let upcoming = format!(
        "/invoices/upcoming?subscription_id={}",
        sub["id"].as_str().unwrap()
    );
    let check_bill = |t: &Twin| {
        let bill = get(t, &upcoming);
        assert_eq!(bill["currency"], "USD");
        assert_eq!(bill["line_items"][0]["quantity"], 6);
        assert_eq!(bill["total"], "0.75");
    };
    check_bill(t);
    let archived = call(t, "POST", &format!("{path}/archive"), Value::Null, 200);
    assert_eq!(archived["status"], "archived");
    reject_transition(t, &path, "archive", &archived);
    reject_price(t, &p, "billable_metric_id");
    assert_eq!(get(t, "/metrics?status=active")["data"], json!([]));
    assert_eq!(
        get(t, "/metrics?status=archived")["data"],
        json!([archived])
    );
    assert_eq!(get(t, "/metrics")["data"][0]["status"], "archived");
    assert_eq!(get(t, &usage), before);
    check_bill(t);
    drop(c);
    let c = launch(Some(&db), json!({}));
    let t = &c.twin;
    assert_eq!(get(t, &usage), before);
    check_bill(t);
    assert_eq!(get(t, &path), archived);
    assert_eq!(
        call(t, "POST", &format!("{path}/unarchive"), Value::Null, 200),
        active
    );
    reject_transition(t, &path, "unarchive", &active);
    assert_eq!(get(t, "/metrics?status=active")["data"], json!([active]));
    let second = post(t, "/items", json!({"name":"Second"}))["id"].clone();
    let changed = call(
        t,
        "PUT",
        &path,
        json!({"item_id":second,"metadata":null,"description":null}),
        200,
    );
    assert_eq!(changed["metadata"], json!({}));
    assert!(changed["description"].is_null());
    assert_eq!(changed["item"]["id"], second);
    assert_eq!(get(t, &path), changed);
    reject_price(t, &p, "item_id");
    let new_price = post(t, "/prices", price(&second, &draft["id"]));
    assert_eq!(new_price["item"]["id"], second);
    assert_eq!(get(t, &usage), before);
    check_bill(t);
    assert_eq!(
        get(t, &format!("/prices/{}", old_price["id"].as_str().unwrap()))["item"]["id"],
        item
    );
    let mut amendment = event("original", FIRST, 7);
    amendment.as_object_mut().unwrap().remove("idempotency_key");
    call(t, "PUT", "/events/original", amendment, 200);
    check_cached(t, &usage, NOW, 7);
    call(t, "PUT", "/events/original/deprecate", Value::Null, 200);
    assert_eq!(series(&get(t, &usage)), json!([0]));
}

fn check_cached(t: &Twin, usage: &str, at: &str, quantity: i64) {
    let cached = t.call(
        usage,
        Options {
            headers: &[
                ("Orb-Cache-Control", "cache"),
                ("Orb-Cache-Max-Age-Seconds", "0"),
            ],
            ..Default::default()
        },
    );
    assert_eq!(cached.status, 200);
    assert_eq!(
        cached.headers["orb-cache-updated-at"]
            .to_str()
            .unwrap()
            .parse::<Instant>()
            .unwrap(),
        at.parse::<Instant>().unwrap()
    );
    assert_eq!(series(&cached.body), json!([quantity]));
    assert_eq!(get(t, usage), cached.body);
}

fn invalid_usage(t: &Twin, path: &str) {
    invalid(
        call(t, "GET", path, Value::Null, 400),
        "usage parameters or metric expression",
    );
}

fn hourly_peaks() -> Value {
    let sql = "SELECT SUM(peak) * {{multiplier}} FROM (
      SELECT MAX(properties.units) AS peak FROM events
      WHERE event_name = {{kind}} GROUP BY cluster,HOUR_FLOOR_TIMESTAMP_MILLIS(timestamp_millis)
    ) hourly";
    let mut m = seed(sql);
    m["definitions"]["m"]["parameter_definitions"] =
        json!([{"name":"multiplier","default_value":1},{"name":"kind","default_value":"calls"}]);
    m
}

#[test]
fn scoped_hourly_maxima_reverse_arrival_and_typed_binding() {
    let mut m = hourly_peaks();
    for (name, params) in [
        ("double", json!({"multiplier":2})),
        ("bad", json!({"multiplier":"2"})),
        ("unknown", json!({"rate":2})),
        ("literal", json!({"kind":"x' OR 1 = 1 --"})),
    ] {
        m["timelines"][name] =
            timeline(json!({"billable_metric_id":"m","metric_parameter_overrides":params}));
    }
    m["timelines"]["part"] = timeline(
        json!({"billable_metric_id":"m","start":"2026-03-07T09:30:00Z","end":"2026-03-07T10:00:00Z"}),
    );
    let c = launch(None, m);
    let t = &c.twin;
    customer(t, "a");
    customer(t, "b");
    let mut other = event("other", FIRST, 100);
    other["external_customer_id"] = json!("b");
    ingest(
        t,
        json!([
            other,
            event("four", "2026-03-07T10:00:00Z", 4),
            event("five", "2026-03-07T09:30:00Z", 5),
            event("two", FIRST, 2),
            event("earlier", "2026-03-07T07:59:59Z", 500)
        ]),
    );
    for (id, qty) in [("s", 9), ("double", 18), ("part", 5), ("literal", 0)] {
        assert_eq!(
            series(&get(t, &format!("/subscriptions/{id}/usage"))),
            json!([qty])
        );
    }
    for id in ["bad", "unknown"] {
        invalid_usage(t, &format!("/subscriptions/{id}/usage"));
    }
    let end = "2026-03-07T10:00:00Z";
    assert_eq!(
        series(&get(
            t,
            &format!("/subscriptions/s/usage?timeframe_start={FIRST}&timeframe_end={end}")
        )),
        json!([5])
    );
    assert_eq!(series(&get(t, "/subscriptions/s/usage")), json!([9]));
}

#[test]
fn live_cluster_peaks_preserve_the_last_valid_interval_override() {
    // Seed only the definition missing from the public create schema.
    let c = launch(None, json!({"definitions":hourly_peaks()["definitions"]}));
    let t = &c.twin;
    customer(t, "a");
    let item = post(t, "/items", json!({"name":"Requests"}));
    let metric = call(t, "PUT", "/metrics/m", json!({"item_id":item["id"]}), 200);
    let plan = post(
        t,
        "/plans",
        json!({"name":"Peaks","currency":"USD","prices":[{"price":price(&item["id"],&metric["id"])}]}),
    );
    let sub = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"a","plan_id":plan["id"],"start_date":START}),
    );
    let path = format!("/subscriptions/{}", sub["id"].as_str().unwrap());
    let usage = format!("{path}/usage");
    let mut west = event("west", FIRST, 3);
    west["properties"]["cluster"] = json!("west");
    // Within a single hour, add the two cluster peaks max(2, 5) + 3.
    ingest(
        t,
        json!([event("high", FIRST, 5), west, event("low", FIRST, 2)]),
    );
    check_cached(t, &usage, NOW, 8);
    let edit = |params: Value, status| {
        call(
            t,
            "POST",
            &format!("{path}/price_intervals"),
            json!({"edit":[{"price_interval_id":sub["price_intervals"][0]["id"],
                "metric_parameter_overrides":params}]}),
            status,
        )
    };
    edit(json!({"multiplier":2}), 200);
    let saved = get(t, &path);
    assert_eq!(
        saved["price_intervals"][0]["metric_parameter_overrides"],
        json!({"multiplier":2})
    );
    check_cached(t, &usage, NOW, 16);
    for bad in [json!({"multiplier":"2"}), json!({"rate":2})] {
        invalid(edit(bad, 400), "billing");
        assert_eq!(get(t, &path), saved);
        assert_eq!(get(t, "/metrics/m"), metric);
        check_cached(t, &usage, NOW, 16);
    }
    edit(Value::Null, 200);
    assert!(get(t, &path)["price_intervals"][0]["metric_parameter_overrides"].is_null());
    check_cached(t, &usage, NOW, 8);
}

#[test]
fn los_angeles_prefix_distinct_local_midnight_empty_and_clipped_windows() {
    let mut m = seed("SELECT count(DISTINCT user) FROM events");
    m["timelines"]["s"]["prices"][0]["invoice_grouping_key"] = json!("cluster");
    let c = launch(None, m);
    let t = &c.twin;
    customer(t, "a");
    let mut after = event("end", END, 1);
    after["properties"]["user"] = json!("two");
    ingest(
        t,
        json!([after, event("first", START, 1), event("second", SECOND, 1)]),
    );
    let base = format!("/subscriptions/s/usage?timeframe_start={START}&timeframe_end={END}");
    let default = get(t, &base);
    assert_eq!(default["data"][0]["view_mode"], "cumulative");
    assert_eq!(
        default["data"][0]["usage"],
        json!([{"timeframe_start":START,"timeframe_end":END,"quantity":1}])
    );
    let daily = format!("{base}&granularity=day");
    let periodic = get(t, &format!("{daily}&view_mode=periodic"));
    assert_eq!(periodic["data"][0]["view_mode"], "periodic");
    assert_eq!(series(&periodic), json!([1, 1, 0]));
    let windows = &periodic["data"][0]["usage"];
    let instant = |v: &Value| v.as_str().unwrap().parse::<Instant>().unwrap();
    assert_eq!(
        instant(&windows[1]["timeframe_start"]),
        SECOND.parse::<Instant>().unwrap()
    );
    assert_eq!(
        (instant(&windows[1]["timeframe_end"]) - instant(&windows[1]["timeframe_start"]))
            .num_hours(),
        23
    );
    let cumulative = get(t, &format!("{daily}&view_mode=cumulative"));
    assert_eq!(cumulative["data"][0]["view_mode"], "cumulative");
    assert_eq!(series(&cumulative), json!([1, 1, 1]));
    assert_eq!(get(t, &daily), cumulative);
    assert_eq!(
        series(&get(
            t,
            &format!("{daily}&view_mode=cumulative&billable_metric_id=m&group_by=cluster")
        )),
        json!([1, 1, 1])
    );
    invalid_usage(t, &format!("{daily}&billable_metric_id=m&group_by=user"));
    let clipped = get(
        t,
        &format!(
            "/subscriptions/s/usage?timeframe_start={FIRST}&timeframe_end=2026-03-09T08:30:00Z&granularity=day&view_mode=periodic"
        ),
    );
    assert_eq!(series(&clipped), json!([0, 1, 0]));
    let u = &clipped["data"][0]["usage"];
    assert_eq!(u[0]["timeframe_start"], FIRST);
    assert_eq!(u[2]["timeframe_end"], "2026-03-09T08:30:00Z");
}

#[test]
fn matrix_grouping_service_filter_and_empty_group() {
    let mut m = seed("SELECT SUM(units) FROM events WHERE event_name='calls'");
    m["timelines"]["s"]["prices"][0] = json!({"billable_metric_id":"m","filter":"paid AND units > 0",
        "model_type":"matrix","matrix_config":{"dimensions":["cluster","provider"]}});
    let c = launch(None, m);
    let t = &c.twin;
    customer(t, "a");
    let base = "/subscriptions/s/usage?billable_metric_id=m";
    let grouped = format!("{base}&group_by=cluster");
    assert_eq!(get(t, &grouped)["data"], json!([]));
    let mut missing = event("missing", FIRST, 3);
    missing["properties"]
        .as_object_mut()
        .unwrap()
        .remove("cluster");
    let mut west = event("west", FIRST, 4);
    west["properties"]["cluster"] = json!("west");
    let mut azure = event("azure", FIRST, 5);
    azure["properties"]["provider"] = json!("azure");
    let mut skipped = event("skip", FIRST, 50);
    skipped["properties"]["paid"] = json!(false);
    let mut noise = event("wrong", FIRST, 77);
    noise["event_name"] = json!("noise");
    noise["properties"]["cluster"] = json!("ignored");
    ingest(
        t,
        json!([
            missing,
            west,
            azure,
            skipped,
            noise,
            event("east", FIRST, 2)
        ]),
    );
    assert_eq!(series(&get(t, "/subscriptions/s/usage")), json!([14]));
    let data = get(t, &grouped)["data"].clone();
    assert_eq!(data.as_array().unwrap().len(), 2);
    assert_eq!(
        data[0]["metric_group"],
        json!({"property_key":"cluster","property_value":"east"})
    );
    assert_eq!(data[0]["usage"][0]["quantity"], 7);
    assert_eq!(
        data[1]["metric_group"],
        json!({"property_key":"cluster","property_value":"west"})
    );
    for row in data.as_array().unwrap() {
        assert_eq!(row["billable_metric"], json!({"id":"m","name":"Calls"}));
    }
    assert_eq!(data[1]["usage"][0]["quantity"], 4);
    let first = format!("{base}&first_dimension_key=cluster&first_dimension_value=east");
    assert_eq!(series(&get(t, &first)), json!([7]));
    assert_eq!(
        series(&get(
            t,
            &format!("{first}&second_dimension_key=provider&second_dimension_value=aws")
        )),
        json!([2])
    );
    for query in [
        "billable_metric_id=m",
        "group_by=cluster",
        "billable_metric_id=m&first_dimension_key=cluster",
        "billable_metric_id=m&first_dimension_value=east",
        "billable_metric_id=m&first_dimension_key=cluster&first_dimension_value=east&second_dimension_value=aws",
        "billable_metric_id=m&second_dimension_key=provider&second_dimension_value=aws",
        "billable_metric_id=m&first_dimension_key=wrong&first_dimension_value=east",
        "timeframe_start=2026-03-10T00:00:00Z",
        "timeframe_end=2026-03-10T00:00:00Z",
        "timeframe_start=2026-03-10T00:00:00Z&timeframe_end=2026-03-10T00:00:00Z",
        "timeframe_start=2026-03-10T00:00:00-07:00&timeframe_end=2026-03-10T09:00:00Z",
    ] {
        invalid_usage(t, &format!("/subscriptions/s/usage?{query}"));
    }
    invalid(
        call(
            t,
            "GET",
            &format!("{grouped}&group_by=user"),
            Value::Null,
            400,
        ),
        "group_by",
    );
    assert_eq!(series(&get(t, "/subscriptions/s/usage")), json!([14]));
}

#[test]
fn usage_filters_follow_the_prices_ordered_matrix_keys() {
    let mut m = seed("SELECT SUM(units) FROM events");
    let models = [
        ("matrix", json!({"dimensions":["cluster",null]}), false),
        (
            "matrix_with_allocation",
            json!({"dimensions":["cluster","provider"]}),
            true,
        ),
        (
            "tiered_matrix_with_allocation",
            json!({"dimensions":["cluster","provider"]}),
            true,
        ),
        (
            "matrix_with_display_name",
            json!({"dimension":"cluster"}),
            false,
        ),
        (
            "grouped_tiered_matrix",
            json!({"dimension":"cluster"}),
            false,
        ),
        (
            "matrix_with_threshold_discounts",
            json!({"first_dimension":"cluster","second_dimension":"provider"}),
            true,
        ),
        (
            "scalable_matrix_with_unit_pricing",
            json!({"first_dimension":"cluster"}),
            false,
        ),
        (
            "scalable_matrix_with_tiered_pricing",
            json!({"first_dimension":"cluster","second_dimension":null}),
            false,
        ),
    ];
    for (model, config, _) in &models {
        let mut p = json!({"billable_metric_id":"m","model_type":model});
        p[format!("{model}_config")] = config.clone();
        m["timelines"][*model] = timeline(p);
    }
    let c = launch(None, m);
    let t = &c.twin;
    customer(t, "a");
    let mut west = event("west", FIRST, 9);
    west["properties"]["cluster"] = json!("west");
    let mut azure = event("azure", FIRST, 5);
    azure["properties"]["provider"] = json!("azure");
    ingest(t, json!([west, azure, event("east", FIRST, 3)]));
    for (model, _, two_keys) in models {
        let url = format!("/subscriptions/{model}/usage");
        assert_eq!(series(&get(t, &url)), json!([17]), "{model}");
        let base = format!("{url}?billable_metric_id=m");
        let first = format!("{base}&first_dimension_key=cluster&first_dimension_value=east");
        assert_eq!(series(&get(t, &first)), json!([8]), "{model}");
        let pair = format!("{first}&second_dimension_key=provider&second_dimension_value=aws");
        if two_keys {
            assert_eq!(series(&get(t, &pair)), json!([3]), "{model}");
        } else {
            assert_eq!(t.get(&pair).status, 400, "{model}");
        }
        for invalid in [
            format!("{base}&first_dimension_key=provider&first_dimension_value=aws"),
            format!("{first}&second_dimension_key=provider"),
            format!("{first}&second_dimension_key=user&second_dimension_value=one"),
        ] {
            assert_eq!(t.get(&invalid).status, 400, "{invalid}");
        }
    }
}

#[test]
fn usage_group_by_reads_literal_properties_even_when_they_resemble_sql() {
    let c = launch(None, seed("SELECT SUM(units) FROM events"));
    let t = &c.twin;
    customer(t, "a");
    let mut first = event("first", FIRST, 3);
    first["properties"]["size(bytes)"] = json!("small");
    first["properties"]["ceil(units)"] = json!("small");
    let mut second = event("second", FIRST, 5);
    second["properties"]["ceil(units)"] = json!("small");
    ingest(t, json!([first, second, event("missing", FIRST, 9)]));
    let base = "/subscriptions/s/usage?billable_metric_id=m&group_by=";
    for (encoded, key, total) in [
        ("size%28bytes%29", "size(bytes)", 3),
        ("ceil%28units%29", "ceil(units)", 8),
    ] {
        let body = get(t, &format!("{base}{encoded}"));
        assert_eq!(series(&body), json!([total]));
        assert_eq!(
            body["data"][0]["metric_group"],
            json!({"property_key":key,"property_value":"small"})
        );
    }
    assert_eq!(
        get(t, &format!("{base}floor%28units%29"))["data"],
        json!([])
    );
    assert_eq!(series(&get(t, "/subscriptions/s/usage")), json!([17]));
}

#[test]
fn expressions_subqueries_and_decimal_results() {
    let mut m = json!({"definitions":{},"timelines":{}});
    let cases = [
        (
            "SELECT SUM(units * 0.00000000000000000001) FROM events",
            serde_json::from_str("0.00000000000000000007").unwrap(),
        ),
        (
            "SELECT MAX(units) - EARLIEST_BY(units, timestamp_millis) FROM events",
            json!(3),
        ),
        (
            "SELECT LATEST_BY(units,timestamp_millis) - MIN(units) FROM events",
            json!(3),
        ),
        (
            "SELECT AVG(total) FROM (SELECT SUM(units) AS total FROM events GROUP BY cluster)",
            json!(3.5),
        ),
        ("SELECT ROUND(AVG(units) / 3, 2) FROM events", json!(1.17)),
        (
            "SELECT SUM(CASE WHEN cluster IN ('east','north') AND missing IS NULL THEN units * 0.1 ELSE 0 END) FROM events",
            json!(0.2),
        ),
        (
            "SELECT SUM(least(ceil(units/2), greatest(2,floor(units/2)))) FROM events",
            json!(3),
        ),
        (
            "SELECT COUNT(*) FROM (SELECT DISTINCT user FROM events WHERE CONCAT(cluster,'!') LIKE 'e_st%' OR cluster NOT LIKE 'w%' LIMIT 2) t",
            json!(1),
        ),
        (
            "SELECT SUM(COALESCE(missing, units)) FROM events WHERE user IS NOT NULL",
            json!(7),
        ),
        (
            "SELECT SUM(units) FROM events WHERE missing NOT IN ('east')",
            json!(0),
        ),
    ];
    for (i, (sql, _)) in cases.iter().enumerate() {
        let id = i.to_string();
        m["definitions"][&id] = definition(sql);
        m["definitions"][&id]["id"] = json!(id);
        m["timelines"][&id] = timeline(json!({"billable_metric_id":id}));
    }
    let c = launch(None, m);
    let t = &c.twin;
    customer(t, "a");
    let mut west = event("late", SECOND, 5);
    west["properties"]["cluster"] = json!("west");
    ingest(t, json!([west, event("early", FIRST, 2)]));
    for (i, (sql, v)) in cases.iter().enumerate() {
        assert_eq!(
            series(&get(t, &format!("/subscriptions/{i}/usage"))),
            json!([v]),
            "{sql}"
        );
    }
}

#[test]
fn rejects_unsupported_queries_and_preserves_draft_parameters() {
    let mut m = seed("SELECT SUM(units * {{scale}}) FROM events");
    m["definitions"]["m"]["status"] = json!("draft");
    m["definitions"]["m"]["parameter_definitions"] = json!([{"name":"scale","default_value":1}]);
    m["definitions"]["free"] = m["definitions"]["m"].clone();
    m["definitions"]["free"]["id"] = json!("free");
    let c = launch(None, m);
    let t = &c.twin;
    let original = get(t, "/metrics/free");
    for sql in [
        "UPDATE events SET units=1",
        "WITH x AS (SELECT count(*) FROM events) SELECT COUNT(*) FROM x",
        "SELECT SUM(units) FROM events WHERE COUNT(*)>1",
        "SELECT SUM(units * {{other}}) FROM events",
        "SELECT SUM(units) FROM events WHERE event_name='{{scale}}'",
        "SELECT SUM(units) FROM events WHERE event_name = {{scale}} ORDER BY units",
        "SELECT SUM(units * {{scale}}) FROM events JOIN events b ON 1=1",
        "SELECT SUM(units * {{scale}}) FROM events; SELECT COUNT(*) FROM events",
        "SELECT SUM(units * {{scale}}) FROM sqlite_master",
        "SELECT SUM(units * {{scale}}) FROM (SELECT * FROM events)",
        "SELECT SUM(units * {{scale}}) FROM (SELECT user, MAX(units) AS units FROM events GROUP BY cluster)",
        "SELECT SUM(AVG(units) * {{scale}}) FROM events",
        "SELECT SUM(units * {{scale}}) FROM events WHERE COUNT(*) > 0",
        "SELECT SUM(units * {{scale}}) FROM events WHERE unknown_func(units)",
        "SELECT COUNT(*), SUM(units * {{scale}}) FROM events",
        "SELECT SUM(units * {{scale}}) + cluster FROM events",
    ] {
        let error = call(
            t,
            "PUT",
            "/metrics/free",
            json!({"sql":sql,"name":"rejected"}),
            400,
        );
        invalid(error, "sql");
        assert_eq!(get(t, "/metrics/free"), original);
    }
    let valid = json!({"sql":"SELECT SUM(units) * {{scale}} FROM events"});
    let linked = get(t, "/metrics/m");
    invalid(call(t, "PUT", "/metrics/m", valid.clone(), 400), "sql");
    assert_eq!(get(t, "/metrics/m"), linked);
    let updated = call(t, "PUT", "/metrics/free", valid, 200);
    assert_eq!(
        updated["parameter_definitions"],
        original["parameter_definitions"]
    );
    assert_eq!(get(t, "/metrics/free"), updated);
    let item = post(t, "/items", json!({"name":"Requests"}))["id"].clone();
    // The pinned parameter guide (11054ff) and closed NewBillableMetric disagree.
    let mut body = json!({"name":"Calls","item_id":item,"description":null,
        "sql":"SELECT SUM(units * {{scale}}) FROM events","parameter_definitions":[{"name":"scale","default_value":1}]});
    let before = get(t, "/metrics");
    invalid(call(t, "POST", "/metrics", body.clone(), 400), "body");
    assert_eq!(get(t, "/metrics"), before);
    body.as_object_mut()
        .unwrap()
        .remove("parameter_definitions");
    for sql in [
        "SELECT count(*) FROM events ORDER BY event_name",
        "SELECT SUM(units) FROM events WHERE 1=1; DELETE FROM events",
        "SELECT COUNT(*) FROM events WHERE MAX(units)>0",
        "SELECT SUM(units) FROM events WHERE event_name={{missing}}",
        &format!(
            "select count(*) from events where {}true{}",
            "(".repeat(250),
            ")".repeat(250)
        ),
    ] {
        body["sql"] = json!(sql);
        invalid(call(t, "POST", "/metrics", body.clone(), 400), "sql");
        assert_eq!(get(t, "/metrics"), before);
    }
    assert_eq!(get(t, "/metrics")["data"].as_array().unwrap().len(), 2);
}

#[test]
fn list_boundaries_cursor_and_dry_run_rollback() {
    let c = launch(None, json!({}));
    let t = &c.twin;
    let item = post(t, "/items", json!({"name":"Requests"}))["id"].clone();
    let body = json!({"name":"Count","item_id":item,"description":null,"sql":"SELECT COUNT(*) FROM events"});
    let preview = t.call(
        "/metrics",
        Options {
            method: "POST",
            body: Some(body.clone()),
            headers: &[("Dry-Run", "True")],
            ..Default::default()
        },
    );
    assert_eq!(preview.status, 201);
    assert_eq!(preview.headers["orb-dry-run"], "true");
    assert_eq!(get(t, "/metrics")["data"], json!([]));
    let one = post(t, "/metrics", body.clone());
    assert_eq!(get(t, "/metrics")["data"], json!([one]));
    let two = post(t, "/metrics", body.clone());
    assert_eq!(one["status"], "active");
    // Include a nonmatching row in the same timestamp bucket.
    let mut draft = body;
    draft["status"] = json!("draft");
    let third = post(t, "/metrics", draft);
    assert_eq!(get(t, "/metrics?status=draft")["data"], json!([third]));
    let all = get(t, "/metrics");
    assert_eq!(all["data"].as_array().unwrap().len(), 3);
    let first = get(t, "/metrics?limit=1&status=active");
    assert_eq!(first["pagination_metadata"]["has_more"], true);
    let cursor = first["pagination_metadata"]["next_cursor"]
        .as_str()
        .unwrap();
    let last = get(t, &format!("/metrics?cursor={cursor}&status=active"));
    assert_eq!(last["pagination_metadata"]["has_more"], false);
    assert_eq!(last["pagination_metadata"]["next_cursor"], Value::Null);
    let pages = [&first["data"][0], &last["data"][0]];
    assert!(pages == [&one, &two] || pages == [&two, &one]);
    invalid(
        call(
            t,
            "GET",
            &format!("/metrics?cursor={cursor}&status=draft"),
            Value::Null,
            400,
        ),
        "cursor",
    );
    for (op, n) in [("gt", 0), ("gte", 3), ("lt", 0), ("lte", 3)] {
        let list = get(t, &format!("/metrics?created_at%5B{op}%5D={NOW}"));
        assert_eq!(list["data"].as_array().unwrap().len(), n);
    }
    let path = format!("/metrics/{}", two["id"].as_str().unwrap());
    invalid(
        call(t, "PUT", &path, json!({"item_id":"absent"}), 400),
        "item_id",
    );
    assert_eq!(get(t, &path), two);
    for (method, path, title) in [
        ("POST", "/metrics/absent/archive", "Metric not found"),
        ("GET", "/metrics/absent", "Metric not found"),
        (
            "GET",
            "/subscriptions/absent/usage",
            "Subscription not found",
        ),
    ] {
        let err = call(t, method, path, Value::Null, 404);
        assert_eq!(
            err,
            json!({"status":404,"title":title,"detail":title,
            "type":"https://docs.withorb.com/reference/error-responses#404-resource-not-found"})
        );
    }
    assert_eq!(get(t, "/metrics"), all);
}

#[test]
fn local_sql_byte_limit_rolls_back_oversized_edit() {
    let c = launch(None, json!({}));
    let t = &c.twin;
    let item = post(t, "/items", json!({"name":"Requests"}));
    let sql = format!("{:8192}", "SELECT COUNT(*) FROM events");
    let draft = post(
        t,
        "/metrics",
        json!({"item_id":item["id"],"name":"Calls","status":"draft",
        "description":null,"sql":sql}),
    );
    let path = format!("/metrics/{}", draft["id"].as_str().unwrap());
    assert_eq!(get(t, &path), draft);
    invalid(
        call(
            t,
            "PUT",
            &path,
            json!({"sql":format!("{sql} "),"name":"Oversize"}),
            400,
        ),
        "sql",
    );
    assert_eq!(get(t, &path), draft);
}

#[test]
fn same_key_replacement_changes_public_reads_only_at_atomic_switches() {
    let c = launch(None, seed("SELECT SUM(units) FROM events"));
    let t = &c.twin;
    customer(t, "a");
    ingest(t, json!([event("original", FIRST, 8)]));
    let bf = call(
        t,
        "POST",
        "/events/backfills",
        json!({"external_customer_id":"a","timeframe_start":START,
        "timeframe_end":END,"deprecation_filter":"event_name = 'calls'"}),
        200,
    );
    let id = bf["id"].as_str().unwrap();
    call(
        t,
        "POST",
        &format!("/ingest?backfill_id={id}"),
        json!({"events":[event("original",FIRST,3)]}),
        200,
    );
    let read = || series(&get(t, "/subscriptions/s/usage"));
    assert_eq!(read(), json!([8]));
    for (op, prior, after) in [("close", 8, 3), ("revert", 3, 8)] {
        call(
            t,
            "POST",
            &format!("/events/backfills/{id}/{op}"),
            Value::Null,
            200,
        );
        assert_eq!(read(), json!([prior]));
        c.ok(json!({"op":"drain","limit":1000}));
        assert_eq!(read(), json!([after]));
    }
}

#[test]
fn live_child_selection_and_interval_edits_apply_before_aggregation() {
    let c = launch(None, json!({}));
    let t = &c.twin;
    let owner = customer(t, "a");
    let child = post(
        t,
        "/customers",
        json!({"name":"Child","external_customer_id":"b","email":"child@example.invalid","hierarchy":{"parent_customer_id":owner["id"]}}),
    );
    let item = post(t, "/items", json!({"name":"Requests"}))["id"].clone();
    let metric = post(
        t,
        "/metrics",
        json!({"name":"Total","description":null,"item_id":item,"sql":"SELECT SUM(units) FROM events"}),
    );
    let plan = post(
        t,
        "/plans",
        json!({"name":"Plan","currency":"USD","prices":[{"price":price(&item,&metric["id"])}]}),
    );
    let sub = post(
        t,
        "/subscriptions",
        json!({"plan_id":plan["id"],"external_customer_id":"a","start_date":START,"usage_customer_ids":[child["id"]]}),
    );
    let path = format!("/subscriptions/{}", sub["id"].as_str().unwrap());
    let mut b = event("child", SECOND, 3);
    b["external_customer_id"] = json!("b");
    let mut before = event("early", "2026-03-07T07:59:59Z", 20);
    before["external_customer_id"] = json!("b");
    let mut unpaid = event("unpaid", FIRST, 10);
    unpaid["properties"]["paid"] = json!(false);
    ingest(
        t,
        json!([
            b,
            before,
            event("parent", FIRST, 6),
            unpaid,
            event("small", FIRST, 5)
        ]),
    );
    let usage = format!("{path}/usage");
    let schedule = get(t, &path);
    assert_eq!(
        schedule["price_intervals"][0]["usage_customer_ids"],
        json!([child["id"]])
    );
    check_cached(t, &usage, NOW, 3);
    // Include the early event in the requested range to isolate service eligibility.
    let wider = format!("{usage}?timeframe_start=2026-03-07T07:00:00Z&timeframe_end={END}");
    assert_eq!(series(&get(t, &wider)), json!([3]));
    let intervals = format!("{path}/price_intervals");
    let bad = json!({"edit":[{"price_interval_id":sub["price_intervals"][0]["id"],"usage_customer_ids":["absent"]}]});
    invalid(call(t, "POST", &intervals, bad, 400), "usage_customer_ids");
    assert_eq!(get(t, &path), schedule);
    check_cached(t, &usage, NOW, 3);
    call(
        t,
        "POST",
        &intervals,
        json!({"edit":[{
        "price_interval_id":sub["price_intervals"][0]["id"],"usage_customer_ids":[owner["id"]],"filter":"paid AND units >= 6"}]}),
        200,
    );
    let changed = get(t, &path);
    assert_eq!(
        changed["price_intervals"][0]["usage_customer_ids"],
        json!([owner["id"]])
    );
    assert_eq!(
        changed["price_intervals"][0]["filter"],
        "paid AND units >= 6"
    );
    check_cached(t, &usage, NOW, 6);
    let mut amendment = event("parent", FIRST, 7);
    amendment.as_object_mut().unwrap().remove("idempotency_key");
    let later = "2026-03-10T12:00:01Z";
    c.ok(json!({"op":"advance","to":later}));
    for _ in 0..2 {
        assert_eq!(
            call(t, "PUT", "/events/parent", amendment.clone(), 200),
            json!({"amended":"parent"})
        );
        check_cached(t, &usage, later, 7);
    }
    assert_eq!(
        call(t, "PUT", "/events/parent/deprecate", Value::Null, 200),
        json!({"deprecated":"parent"})
    );
    check_cached(t, &usage, later, 0);
    let override_edit = json!({"edit":[{
        "price_interval_id":sub["price_intervals"][0]["id"],
        "metric_parameter_overrides":{"unknown":2}
    }]});
    invalid(call(t, "POST", &intervals, override_edit, 400), "billing");
    assert_eq!(get(t, &path), changed);
    check_cached(t, &usage, later, 0);
}

#[test]
fn evaluation_errors_are_isolated_and_empty_windows_are_zero() {
    let mut m = seed("SELECT SUM(units) FROM events");
    for (name, sql) in [
        ("bad", "SELECT SUM(cluster) FROM events"),
        ("divide", "SELECT SUM(units)/0 FROM events"),
        (
            "overflow",
            "SELECT SUM(units)*79228162514264337593543950335 FROM events",
        ),
        ("invalid", "SELECT SUM(units) FROM events WHERE units"),
    ] {
        m["definitions"][name] = definition(sql);
        m["definitions"][name]["id"] = json!(name);
        m["timelines"][name] = timeline(json!({"billable_metric_id":name}));
    }
    m["timelines"]["wrong"] =
        timeline(json!({"billable_metric_id":"m","metric_parameter_overrides":{"x":2}}));
    let c = launch(None, m);
    let t = &c.twin;
    customer(t, "a");
    assert_eq!(series(&get(t, "/subscriptions/s/usage")), json!([0]));
    ingest(t, json!([event("good", FIRST, 6)]));
    for id in ["bad", "divide", "overflow", "invalid", "wrong"] {
        invalid_usage(t, &format!("/subscriptions/{id}/usage"));
    }
    assert_eq!(series(&get(t, "/subscriptions/s/usage")), json!([6]));
}
