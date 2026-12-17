//! Synthetic loopback HTTP, actual service routes and scoped SQLite.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[allow(dead_code)]
#[path = "ledger/server.rs"]
mod server;
use orb_twin::{http, runtime};
use serde_json::{Value, json};
use server::Server;
include!(concat!(env!("OUT_DIR"), "/routes.rs"));

const START: &str = "2026-03-01T00:00:00Z";
const END: &str = "2026-03-05T00:00:00Z";
const ALIAS: &str = "/customers/external_customer_id/a%2Fb%2B%25";
const NAME: &str = "a/b+%";
const CACHE: &[(&str, &str)] = &[("Orb-Cache-Control", "cache")];
const BOTH: &str = "minified_costs,nonzero_price_costs";

fn price(s: &Server, name: &str) -> Value {
    let item = s.post("/items", json!({"name":name}));
    let metric = s.post(
        "/metrics",
        json!({"name":name,"item_id":item["id"],"description":null,
        "sql":format!("SELECT SUM(units) FROM events WHERE event_name='{name}'")}),
    );
    json!({"price":{"name":name,"item_id":item["id"],"billable_metric_id":metric["id"],"model_type":"unit",
        "unit_config":{"unit_amount":"2.50"},"cadence":"monthly"}})
}
fn subscribe(s: &Server, prices: Value, adj: Value, mut body: Value) -> String {
    let plan = s.post(
        "/plans",
        json!({"name":"Usage","currency":"USD","prices":prices,"adjustments":adj}),
    );
    body["plan_id"] = plan["id"].clone();
    body["external_customer_id"] = json!(NAME);
    let sub = s.post("/subscriptions", body);
    format!("/subscriptions/{}", sub["id"].as_str().unwrap())
}
fn basic(s: &Server) -> String {
    s.customer(NAME);
    subscribe(s, json!([price(s, "calls")]), json!([]), json!({}))
}
fn advance(s: &Server, to: &str) {
    s.control(json!({"op":"advance","to":to}));
}
fn event(key: &str, at: &str, n: u64) -> Value {
    json!({"event_name":"calls","timestamp":at,"external_customer_id":NAME,"idempotency_key":key,"properties":{"units":n,"workspace":key}})
}
fn ingest(s: &Server, events: Value) {
    let r = s.call("POST", "/ingest", json!({"events":events}), &[], 200);
    assert_eq!(r.body, json!({"validation_failed":[]}));
}
fn amend(s: &Server, n: u64) {
    let mut body = event("one", START, n);
    body.as_object_mut().unwrap().remove("idempotency_key");
    s.call("PUT", "/events/one", body, &[], 200);
}
fn path(id: &str, start: &str, end: &str) -> String {
    format!("{id}/costs?timeframe_start={start}&timeframe_end={end}")
}
fn values(v: &Value, key: &str) -> Vec<String> {
    v["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d[key].as_str().unwrap().to_owned())
        .collect()
}
fn get(s: &Server, url: &str, headers: &[(&str, &str)]) -> common::Reply {
    s.call("GET", url, Value::Null, headers, 200)
}
fn state(s: &Server) -> Vec<u8> {
    s.runtime().read(|st| Ok(serde_json::to_vec(st)?)).unwrap()
}

#[test]
fn minimum_uses_prefix_outside_query_and_resets() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let p = price(&s, "calls");
    let adj = json!([{"adjustment":{"adjustment_type":"minimum","currency":"USD","minimum_amount":"50","item_id":p["price"]["item_id"],"applies_to_all":true}}]);
    let sub = subscribe(&s, json!([p]), adj, json!({}));
    for (i, n) in [9, 10, 1, 8].into_iter().enumerate() {
        let t = format!("2026-03-0{}T00:00:00Z", i + 1);
        advance(&s, &t);
        ingest(&s, json!([event(&format!("e{i}"), &t, n)]));
    }
    advance(&s, END);
    ingest(&s, json!([event("excluded", END, 100)]));
    let before = state(&s);
    let data = s.get(&path(&sub, START, END));
    assert_eq!(
        values(&data, "subtotal"),
        ["22.50", "47.50", "50.00", "70.00"]
    );
    assert_eq!(values(&data, "total"), ["50.00", "50.00", "50.00", "70.00"]);
    assert_eq!(values(&data, "timeframe_start"), [START; 4]);
    for resource in [&sub, &c, ALIAS] {
        assert_eq!(s.get(&path(resource, START, END)), data);
        let daily = s.get(&format!(
            "{}&view_mode=periodic",
            path(resource, START, END)
        ));
        assert_eq!(values(&daily, "total"), ["50.00", "0.00", "0.00", "20.00"]);
        assert_eq!(
            values(&daily, "subtotal"),
            ["22.50", "25.00", "2.50", "20.00"]
        );
        let mid = s.get(&format!(
            "{}&view_mode=periodic",
            path(resource, "2026-03-02T00:00:00Z", END)
        ));
        assert_eq!(values(&mid, "total"), ["0.00", "0.00", "20.00"]);
        assert_eq!(mid["data"][0]["per_price_costs"][0]["quantity"], 10);
    }
    assert_eq!(state(&s), before);
    advance(&s, "2026-04-02T00:00:00Z");
    let url = path(&sub, "2026-03-31T00:00:00Z", "2026-04-02T00:00:00Z");
    let reset = get(
        &s,
        &format!("{url}&view_mode=periodic"),
        &[("Orb-Enable", BOTH)],
    );
    assert_eq!(values(&reset.body, "total"), ["0.00", "50.00"]);
    assert_eq!(reset.body["data"][0]["per_price_costs"], json!([]));
    assert_eq!(reset.body["data"][1]["per_price_costs"][0]["quantity"], 0);
}

#[test]
fn monthly_windows_preserve_annual_advance_fee_and_renewal() {
    let s = Server::open(None);
    let customer = s.customer(NAME);
    let calls = price(&s, "calls");
    let annual = json!({"price":{"name":"Platform","item_id":calls["price"]["item_id"],
        "cadence":"annual","billed_in_advance":true,"fixed_price_quantity":1,
        "model_type":"unit","unit_config":{"unit_amount":"120"}}});
    // At the last monthly boundary both prices renew. Put the annual fee first.
    let sub = subscribe(&s, json!([annual, calls]), json!([]), json!({}));
    ingest(&s, json!([event("march", START, 4)]));
    let april = "2026-04-01T00:00:00Z";
    let end = "2026-04-02T00:00:00Z";
    advance(&s, april);
    ingest(&s, json!([event("april", april, 2)]));
    advance(&s, end);
    let renewal = "2027-03-01T00:00:00Z";
    let next = s.get(&path(&sub, renewal, "2027-03-02T00:00:00Z"));
    assert_eq!(values(&next, "total"), ["120.00"]);
    let cancel = s.call(
        "POST",
        &format!("{sub}/cancel"),
        json!({"cancel_option":"end_of_subscription_term"}),
        &[],
        200,
    );
    assert_eq!(cancel.body["end_date"], renewal);
    for id in [&sub, &customer, ALIAS] {
        let url = path(id, "2026-03-31T00:00:00Z", end);
        let costs = get(&s, &url, &[("Orb-Enable", BOTH)]).body;
        assert_eq!(values(&costs, "timeframe_start"), [START, april]);
        assert_eq!(values(&costs, "total"), ["130.00", "5.00"]);
        let lines = costs["data"][1]["per_price_costs"].as_array().unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["quantity"], 2);
        let daily = s.get(&format!("{url}&view_mode=periodic"));
        assert_eq!(values(&daily, "total"), ["0.00", "5.00"]);
        let default = get(&s, &format!("{id}/costs"), CACHE).body;
        assert_eq!(values(&default, "timeframe_start"), [april; 30]);
        assert_eq!(values(&default, "total"), ["5.00"; 30]);
    }
    advance(&s, renewal);
    for id in [&sub, &customer, ALIAS] {
        let last = get(&s, &format!("{id}/costs"), CACHE).body;
        assert_eq!(
            values(&last, "timeframe_start"),
            ["2027-02-01T00:00:00Z"; 28]
        );
        assert_eq!(values(&last, "total"), ["0.00"; 28]);
    }
}

#[test]
fn monthly_invoice_windows_keep_quarterly_tiers_until_renewal() {
    let s = Server::open(None);
    s.customer(NAME);
    let mut calls = price(&s, "calls");
    let p = &mut calls["price"];
    p.as_object_mut().unwrap().remove("unit_config");
    p["cadence"] = json!("quarterly");
    p["invoicing_cycle_configuration"] = json!({"duration_unit":"month","duration":1});
    p["model_type"] = json!("tiered");
    p["tiered_config"] = json!({"tiers":[{"first_unit":0,"last_unit":10,"unit_amount":"1"},
        {"first_unit":10,"last_unit":null,"unit_amount":"2"}]});
    let sub = subscribe(&s, json!([calls]), json!([]), json!({}));
    for (month, total) in [(3, "10.00"), (4, "20.00"), (5, "20.00"), (6, "10.00")] {
        let day = |d| format!("2026-{month:02}-{d:02}T00:00:00Z");
        for (d, n) in [(1, 4), (2, 6)] {
            advance(&s, &day(d));
            ingest(&s, json!([event(&day(d), &day(d), n)]));
        }
        let url = path(&sub, &day(2), &day(3));
        let costs = s.get(&url);
        assert_eq!(values(&costs, "timeframe_start"), [day(1)]);
        assert_eq!(values(&costs, "total"), [total]);
        assert_eq!(costs["data"][0]["per_price_costs"][0]["quantity"], 10);
        let daily = s.get(&format!("{url}&view_mode=periodic"));
        assert_eq!(
            values(&daily, "total"),
            [if total == "10.00" { "6.00" } else { "12.00" }]
        );
        assert_eq!(daily["data"][0]["per_price_costs"][0]["quantity"], 6);
    }
}

#[test]
fn discount_flags_preserve_windows_and_aliases() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let sub = subscribe(
        &s,
        json!([price(&s, "calls"), price(&s, "unused")]),
        json!([{"adjustment":{
        "adjustment_type":"percentage_discount","percentage_discount":1,"applies_to_all":true}}]),
        json!({}),
    );
    ingest(&s, json!([event("one", START, 4)]));
    for id in [&sub, &c, ALIAS] {
        let url = format!("{}&view_mode=periodic", path(id, START, END));
        let full = get(&s, &url, &[]);
        assert_eq!(
            full.headers["orb-change"],
            "name=minified_costs,name=nonzero_price_costs"
        );
        assert!(!full.headers.contains_key("orb-cache-updated-at"));
        let lines = full.body["data"][0]["per_price_costs"].as_array().unwrap();
        assert_eq!(lines.len(), 2);
        let active = lines.iter().find(|p| p["quantity"] == 4).unwrap();
        assert_eq!(active["price"]["id"], active["price_id"]);
        assert_eq!(active["subtotal"], "10.00");
        assert_eq!(active["total"], "0.00");
        for (flags, count, minify, change) in [
            (
                "minified_costs, nonzero_price_costs",
                2,
                true,
                Some("name=nonzero_price_costs"),
            ),
            (
                "unknown,nonzero_price_costs",
                1,
                false,
                Some("name=minified_costs"),
            ),
            (BOTH, 1, true, None),
        ] {
            let r = get(
                &s,
                &url,
                &[("Orb-Enable", flags), ("Orb-Cache-Control", "cache")],
            );
            assert_eq!(
                r.headers.get("orb-change").map(|v| v.to_str().unwrap()),
                change
            );
            let d = &r.body["data"];
            assert_eq!(d.as_array().unwrap().len(), 4);
            for k in ["timeframe_start", "timeframe_end", "subtotal", "total"] {
                assert_eq!(values(&r.body, k), values(&full.body, k));
            }
            assert_eq!(d[0]["per_price_costs"].as_array().unwrap().len(), count);
            let entry = d[0]["per_price_costs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["price_id"] == active["price_id"])
                .unwrap();
            assert_eq!(entry.get("price").unwrap().is_null(), minify);
            if count == 1 {
                assert_eq!(d[1]["per_price_costs"], json!([]));
            }
        }
        let cumulative = get(&s, &path(id, START, END), &[("Orb-Enable", BOTH)]);
        assert_eq!(
            cumulative.body["data"][1]["per_price_costs"][0]["quantity"],
            4
        );
    }
}

fn timestamp(r: &common::Reply) -> runtime::Instant {
    r.headers["orb-cache-updated-at"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn held_refresh_amendment_age_terms_and_balance_invalidation() {
    let s = Server::configured(None, json!({"flags":{"hold_cost_refresh":true}}));
    let sub = basic(&s);
    ingest(&s, json!([event("one", START, 4)]));
    let url = path(&sub, START, END);
    let alias = path(ALIAS, START, END);
    let before = state(&s);
    let initial = get(&s, &url, CACHE);
    assert_eq!(initial.body["data"][0]["total"], "10.00");
    assert_eq!(get(&s, &alias, CACHE).body, initial.body);
    assert_eq!(before, state(&s));
    amend(&s, 7);
    advance(&s, "2026-03-01T00:00:11Z");
    let stale = get(&s, &url, CACHE);
    assert_eq!(timestamp(&stale), timestamp(&initial));
    assert_eq!(stale.body, initial.body);
    let fresh = s.get(&url);
    assert_eq!(fresh["data"][0]["total"], "17.50");
    let bounded = get(
        &s,
        &url,
        &[
            ("Orb-Cache-Control", "cache"),
            ("Orb-Cache-Max-Age-Seconds", "10"),
        ],
    );
    assert_eq!(bounded.body, fresh);
    assert!(timestamp(&bounded) > timestamp(&initial));
    assert_eq!(get(&s, &alias, CACHE).body, initial.body);
    s.control(json!({"op":"drain","limit":1000}));
    let refreshed = get(&s, &alias, CACHE);
    assert_eq!(refreshed.body, fresh);
    assert_eq!(timestamp(&refreshed), timestamp(&bounded));
    s.call("POST",&format!("{sub}/price_intervals"),json!({"add_adjustments":[{"start_date":"start_of_term",
        "adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.5,"applies_to_all":true}}]}),&[],200);
    assert_eq!(get(&s, &alias, CACHE).body, fresh);
    assert_eq!(
        get(
            &s,
            &alias,
            &[
                ("Orb-Cache-Control", "cache"),
                ("Orb-Cache-Max-Age-Seconds", "0")
            ]
        )
        .body["data"][0]["total"],
        "8.75"
    );
    s.entry(
        ALIAS,
        json!({"entry_type":"increment","currency":"USD","amount":7}),
    );
    advance(&s, "2026-03-01T00:00:12Z");
    assert_eq!(timestamp(&get(&s, &alias, CACHE)), timestamp(&bounded));
    s.control(json!({"op":"drain","limit":1000}));
    let st = state(&s);
    let new = get(&s, &alias, CACHE);
    assert!(timestamp(&new) > timestamp(&bounded));
    assert_eq!(new.body["data"][0]["total"], "8.75");
    assert_eq!(state(&s), st);
    s.call(
        "GET",
        &url,
        Value::Null,
        &[("Orb-Cache-Max-Age-Seconds", "-1")],
        400,
    );
}

#[test]
fn overlap_same_price_different_anchors_partial_days_and_last_active_fallback() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    assert_eq!(s.get(&format!("{c}/costs")), json!({"data":[]}));
    let sub = subscribe(&s, json!([price(&s, "calls")]), json!([]), json!({}));
    let plan = s.get(&sub)["plan"]["id"].clone();
    assert_eq!(
        s.get(&format!("{sub}/costs"))["data"]
            .as_array()
            .unwrap()
            .len(),
        31
    );
    for url in [
        format!("{c}/costs"),
        format!("{ALIAS}/costs?timeframe_start={START}"),
        path(&sub, END, START),
    ] {
        s.call("GET", &url, Value::Null, &[], 400);
    }
    s.call("GET", "/subscriptions/missing/costs", Value::Null, &[], 404);
    s.call("GET", "/customers/missing/costs", Value::Null, &[], 404);
    ingest(&s, json!([event("initial", START, 1)]));
    let second = "2026-03-02T12:00:00Z";
    advance(&s, second);
    let other = s.post(
        "/subscriptions",
        json!({"plan_id":plan,"external_customer_id":NAME,
        "start_date":second,"align_billing_with_subscription_start_date":true}),
    );
    let other = format!("/subscriptions/{}", other["id"].as_str().unwrap());
    ingest(
        &s,
        json!([
            event("before", "2026-03-02T11:59:59Z", 2),
            event("shared", second, 3)
        ]),
    );
    let end = "2026-03-02T18:00:00Z";
    advance(&s, end);
    for id in [&sub, &other] {
        s.call(
            "POST",
            &format!("{id}/cancel"),
            json!({"cancel_option":"immediate"}),
            &[],
            200,
        );
    }
    let all = s.get(&path(&c, START, END));
    assert_eq!(values(&all, "total"), ["2.50", "22.50"]);
    let lines = all["data"][1]["per_price_costs"].as_array().unwrap();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["price_id"], lines[1]["price_id"]);
    assert_eq!(all["data"][1]["timeframe_end"], end);
    assert_eq!(all["data"][1]["timeframe_start"], START);
    let one = s.get(&format!("{other}/costs"));
    assert_eq!(values(&one, "total"), ["7.50"]);
    assert_eq!(one["data"][0]["timeframe_start"], second);
    assert_eq!(s.get(&path(&other, START, END)), one);
    let part = s.get(&format!("{}&view_mode=periodic", path(ALIAS, second, END)));
    assert_eq!(values(&part, "total"), ["15.00"]);
    assert_eq!(s.get(&path(&sub, end, END)), json!({"data":[]}));
}

#[test]
fn local_clock_change_custom_credits_and_trial() {
    let s = Server::configured(
        None,
        json!({"clock":"2026-03-07T08:00:00Z","timezone":"America/Los_Angeles",
        "flags":{"minified_costs":true}}),
    );
    s.customer(NAME);
    let mut p = price(&s, "calls");
    p["price"]["currency"] = json!("tokens");
    p["price"]["conversion_rate"] = json!(0.1);
    let sub = subscribe(&s, json!([p]), json!([]), json!({"trial_duration_days":2}));
    for (i, t) in [
        "2026-03-07T08:00:00Z",
        "2026-03-08T08:00:00Z",
        "2026-03-09T07:00:00Z",
    ]
    .into_iter()
    .enumerate()
    {
        advance(&s, t);
        ingest(&s, json!([event(&format!("day{i}"), t, 4)]));
    }
    let base = path(&sub, "2026-03-07T00:00:00Z", "2026-03-10T07:00:00Z");
    let r = get(
        &s,
        &format!("{base}&currency=tokens&view_mode=periodic"),
        &[],
    );
    assert_eq!(r.headers["orb-change"], "name=nonzero_price_costs");
    assert_eq!(values(&r.body, "subtotal"), ["10.00", "10.00", "10.00"]);
    assert_eq!(values(&r.body, "total"), ["0.00", "0.00", "10.00"]);
    let d = &r.body["data"][1];
    assert_eq!(d["timeframe_start"], "2026-03-08T08:00:00Z");
    assert_eq!(d["timeframe_end"], "2026-03-09T07:00:00Z");
    assert!(d["per_price_costs"][0]["price"].is_null());
    let usd = s.get(&format!("{base}&currency=USD"));
    assert_eq!(values(&usd, "total"), ["0.00"; 3]);
    assert_eq!(usd["data"][0]["per_price_costs"], json!([]));
}

#[test]
fn preview_requires_flag_and_allowed_keys_sorts_numerically_and_pages() {
    let path = "/subscriptions/missing/grouped_costs";
    Server::open(None).call("POST", path, json!({}), &[], 404);
    let s = Server::configured(
        None,
        json!({"flags":{"grouped_costs":true},"providers":{"costs":{"grouping_keys":["workspace","units"]}}}),
    );
    let sub = basic(&s);
    ingest(
        &s,
        json!([event("small", START, 2), event("large", START, 11)]),
    );
    let path = format!("{sub}/grouped_costs");
    let mut query = json!({"timeframe_start":START,"timeframe_end":END,"currency":"usd","grouping_keys":["workspace"],"limit":1});
    let before = state(&s);
    let r = s.call("POST", &path, query.clone(), CACHE, 200);
    assert!(!r.headers.contains_key("orb-cache-updated-at"));
    assert_eq!(r.body["full_subtotal"], "32.50");
    assert_eq!(
        r.body["groups"],
        json!([{"grouping_value":["large"],"subtotal":"27.50"}])
    );
    assert_eq!(r.body["has_more"], true);
    query["cursor"] = r.body["next_cursor"].clone();
    let next = s.call("POST", &path, query.clone(), &[], 200).body;
    assert_eq!(next["full_subtotal"], "32.50");
    assert_eq!(next["groups"][0]["grouping_value"], json!(["small"]));
    assert_eq!(next["has_more"], false);
    assert_eq!(next["next_cursor"], Value::Null);
    query["cursor"] = Value::Null;
    for keys in [
        json!(["unregistered"]),
        json!(["workspace", "units"]),
        json!([]),
    ] {
        query["grouping_keys"] = keys;
        s.call("POST", &path, query.clone(), &[], 400);
    }
    query["grouping_keys"] = json!(["workspace"]);
    query["timeframe_end"] = json!("2026-04-03T00:00:00Z");
    s.call("POST", &path, query, &[], 400);
    assert_eq!(before, state(&s));
}

#[test]
fn preview_cursors_round_trip_empty_values_but_require_valid_keys_and_tuples() {
    let s = Server::configured(
        None,
        json!({"flags":{"grouped_costs":true,"composite_grouped_costs":true},
            "providers":{"costs":{"grouping_keys":["workspace","units",""]}}}),
    );
    let sub = basic(&s);
    let mut large = event("large", START, 10);
    large["properties"]["workspace"] = json!("");
    ingest(&s, json!([large, event("small", START, 1)]));
    let path = format!("{sub}/grouped_costs");
    let mut query = json!({"timeframe_start":START,"timeframe_end":END,"currency":"USD","limit":1});
    for (keys, first, last) in [
        (json!(["workspace"]), json!([""]), json!(["small"])),
        (
            json!(["units", "workspace"]),
            json!(["10", ""]),
            json!(["1", "small"]),
        ),
    ] {
        query["grouping_keys"] = keys;
        query["cursor"] = Value::Null;
        let page = s.call("POST", &path, query.clone(), &[], 200).body;
        assert_eq!(page["full_subtotal"], "27.50");
        assert_eq!(page["has_more"], true);
        assert_eq!(page["next_cursor"], first);
        query["cursor"] = page["next_cursor"].clone();
        let next = s.call("POST", &path, query.clone(), &[], 200).body;
        assert_eq!(next["groups"][0]["grouping_value"], last);
        assert_eq!(next["has_more"], false);
        assert_eq!(next["next_cursor"], Value::Null);
    }
    for cursor in [json!([]), json!([""]), json!([10, ""]), json!(["11", ""])] {
        query["cursor"] = cursor;
        s.call("POST", &path, query.clone(), &[], 400);
    }
    query["cursor"] = Value::Null;
    for keys in [json!([""]), json!(["workspace", "workspace"])] {
        query["grouping_keys"] = keys;
        s.call("POST", &path, query.clone(), &[], 400);
    }
}

#[test]
fn negative_bulk_increment_and_matrix_cells_use_the_predecessor() {
    let s = Server::open(None);
    s.customer(NAME);
    let mut bulk = price(&s, "calls");
    bulk["price"].as_object_mut().unwrap().remove("unit_config");
    bulk["price"]["model_type"] = json!("bulk");
    bulk["price"]["bulk_config"] = json!({"tiers":[{"maximum_units":10,"unit_amount":"0.50"},{"maximum_units":null,"unit_amount":"0.10"}]});
    let mut matrix = bulk.clone();
    matrix["price"]
        .as_object_mut()
        .unwrap()
        .remove("bulk_config");
    matrix["price"]["model_type"] = json!("matrix");
    matrix["price"]["matrix_config"] = json!({"dimensions":["workspace","region"],"default_unit_amount":"1",
        "matrix_values":[{"dimension_values":["one","east"],"unit_amount":"3"}]});
    let sub = subscribe(&s, json!([bulk, matrix]), json!([]), json!({}));
    let second = "2026-03-02T00:00:00Z";
    for (at, key, n) in [(START, "one", 10), (second, "two", 1)] {
        advance(&s, at);
        let mut row = event(key, at, n);
        row["properties"]["region"] = json!("east");
        ingest(&s, json!([row]));
    }
    let daily = s.get(&format!("{}&view_mode=periodic", path(&sub, second, END)));
    let lines = daily["data"][0]["per_price_costs"].as_array().unwrap();
    let bulk = lines
        .iter()
        .find(|p| p["price"]["model_type"] == "bulk")
        .unwrap();
    assert_eq!(bulk["quantity"], 1);
    assert_eq!(bulk["total"], "-3.90");
    let matrix = lines
        .iter()
        .find(|p| p["price"]["model_type"] == "matrix")
        .unwrap();
    assert_eq!(matrix["subtotal"], "1.00");
    assert_eq!(matrix["price_groups"][0]["quantity"], 0);
    assert_eq!(matrix["price_groups"][1]["grouping_key"], "workspace");
    assert_eq!(matrix["price_groups"][1]["grouping_value"], "two");
    assert_eq!(
        matrix["price_groups"][1]["secondary_grouping_key"],
        "region"
    );
    assert_eq!(
        matrix["price_groups"][1]["secondary_grouping_value"],
        "east"
    );
    assert_eq!(values(&daily, "total"), ["-2.90", "0.00", "0.00"]);
}

#[test]
fn capped_trial_does_not_discount_paid_period_or_charge_fixed_early() {
    let s = Server::configured(None, json!({"providers":{"costs":{"trial_maximum":"4"}}}));
    s.customer(NAME);
    let p = price(&s, "calls");
    let fee = json!({"price":{"name":"Platform fee","model_type":"unit","item_id":p["price"]["item_id"],
        "fixed_price_quantity":1,"billed_in_advance":true,"cadence":"monthly","unit_config":{"unit_amount":"31"}}});
    let sub = subscribe(
        &s,
        json!([p, fee]),
        json!([]),
        json!({"trial_duration_days":2}),
    );
    ingest(&s, json!([event("one", START, 3)]));
    let after = "2026-03-03T00:00:00Z";
    advance(&s, after);
    ingest(&s, json!([event("paid", after, 4)]));
    let d = s.get(&path(&sub, START, END));
    assert_eq!(values(&d, "subtotal"), ["7.50", "7.50", "39.00", "39.00"]);
    assert_eq!(values(&d, "total"), ["3.50", "3.50", "39.00", "39.00"]);
    assert_eq!(d["data"][0]["per_price_costs"].as_array().unwrap().len(), 1);
    assert_eq!(d["data"][2]["timeframe_start"], after);
}

#[test]
fn held_cache_isolates_keys_views_and_checkpoint_branches_and_reopens_cold() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("costs.db");
    let settings = json!({"keys":[common::KEY,"twin-reader","twin-other"],
        "permissions":{"twin-reader":{"resources":{"subscriptions":"read"}},"twin-other":{"resources":{"customers":"read"}}},
        "flags":{"hold_cost_refresh":true}});
    let s = Server::configured(Some(&db), settings.clone());
    let sub = basic(&s);
    ingest(&s, json!([event("one", START, 3)]));
    let url = path(&sub, START, END);
    s.control(json!({"op":"checkpoint","label":"base"}));
    amend(&s, 5);
    let initial = get(&s, &url, CACHE);
    amend(&s, 6);
    let call = |key| {
        common::request(
            &s.base,
            &url,
            common::Options {
                key: Some(key),
                headers: CACHE,
                ..Default::default()
            },
        )
        .unwrap()
    };
    assert_eq!(call("twin-other").status, 403);
    assert_eq!(call("twin-reader").body["data"][0]["total"], "15.00");
    assert_eq!(get(&s, &url, CACHE).body, initial.body);
    let other = get(
        &s,
        &url,
        &[("Orb-Cache-Control", "cache"), ("Orb-Enable", BOTH)],
    );
    assert_eq!(other.body["data"][0]["total"], "15.00");
    assert_eq!(
        get(&s, &format!("{url}&view_mode=periodic"), CACHE).body["data"][0]["total"],
        "15.00"
    );
    s.control(json!({"op":"restore","label":"base"}));
    amend(&s, 8);
    assert_eq!(get(&s, &url, CACHE).body["data"][0]["total"], "20.00");
    amend(&s, 9);
    drop(s);
    let s = Server::configured(Some(&db), settings);
    assert_eq!(get(&s, &url, CACHE).body["data"][0]["total"], "22.50");
}

#[test]
fn license_coverage_precedes_minimum_but_preview_reports_gross_by_seat() {
    let s = Server::configured(
        None,
        json!({"flags":{"grouped_costs":true,"composite_grouped_costs":true},
        "providers":{"costs":{"grouping_keys":["workspace","editor"]}}}),
    );
    s.customer(NAME);
    let kind = s.post(
        "/license_types",
        json!({"name":"Editor","grouping_key":"editor"}),
    );
    let mut p = price(&s, "calls");
    p["price"]["license_type_id"] = kind["id"].clone();
    let item = &p["price"]["item_id"];
    let fee = json!({"name":"Seat","item_id":item,"model_type":"unit","unit_config":{"unit_amount":"5"},
        "cadence":"monthly","billed_in_advance":true,"fixed_price_quantity":1,"license_type_id":kind["id"],
        "license_allocations":[{"currency":"USD","amount":"10","write_off_overage":false}]});
    let minimum = json!({"adjustment":{"adjustment_type":"minimum","minimum_amount":"8","price_type":"usage",
        "applies_to_all":true,"item_id":item,"currency":"USD"}});
    let sub = subscribe(
        &s,
        json!([p,{"license_allocation_price":fee}]),
        json!([minimum]),
        json!({}),
    );
    s.post("/licenses",json!({"subscription_id":sub.trim_start_matches("/subscriptions/"),"license_type_id":kind["id"],"external_license_id":"first"}));
    for (key, t, n) in [("day1", START, 4), ("day2", "2026-03-02T00:00:00Z", 2)] {
        advance(&s, t);
        let mut row = event(key, t, n);
        row["properties"]["editor"] = json!("first");
        ingest(&s, json!([row]));
    }
    let daily = s.get(&path(&sub, START, END));
    assert_eq!(
        values(&daily, "subtotal"),
        ["5.00", "10.00", "10.00", "10.00"]
    );
    assert_eq!(values(&daily, "total"), ["5.00", "13.00", "13.00", "13.00"]);
    let grouped = s.call(
        "POST",
        &format!("{sub}/grouped_costs"),
        json!({"grouping_keys":["editor","workspace"],
        "currency":"USD","timeframe_start":START,"timeframe_end":END}),
        CACHE,
        200,
    );
    assert_eq!(grouped.body["full_subtotal"], "15.00");
    assert_eq!(
        grouped.body["groups"][0]["grouping_value"],
        json!(["first", "day1"])
    );
}

#[test]
fn cached_history_switches_at_reflection_and_revert() {
    let s = Server::open(None);
    let sub = basic(&s);
    ingest(&s, json!([event("original", START, 8)]));
    advance(&s, "2026-03-06T00:00:00Z");
    let url = path(&sub, START, END);
    let initial = get(&s, &url, CACHE).body;
    let bf = s
        .call(
            "POST",
            "/events/backfills",
            json!({"external_customer_id":NAME,"timeframe_start":START,"timeframe_end":END}),
            &[],
            200,
        )
        .body;
    let id = bf["id"].as_str().unwrap();
    s.call(
        "POST",
        &format!("/ingest?backfill_id={id}"),
        json!({"events":[event("original",START,3)]}),
        &[],
        200,
    );
    assert_eq!(get(&s, &url, CACHE).body, initial);
    for (action, amount) in [("close", "7.50"), ("revert", "20.00")] {
        s.call(
            "POST",
            &format!("/events/backfills/{id}/{action}"),
            Value::Null,
            &[],
            200,
        );
        s.control(json!({"op":"drain","limit":1000}));
        assert_eq!(get(&s, &url, CACHE).body["data"][0]["total"], amount);
    }
}
