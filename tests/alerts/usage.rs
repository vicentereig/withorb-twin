use super::*;

fn quantity(s: &Server, sub: &Value) -> Value {
    let response = s.get(&format!("/subscriptions/{}/usage", id(sub)));
    assert_eq!(response["data"].as_array().unwrap().len(), 1);
    response["data"][0]["usage"][0]["quantity"].clone()
}

fn shared_plan(s: &Server, item: &Value, metric: &str, dimensions: Value) -> Value {
    let price = |name: &str, rate: &str| {
        let mut p = json!({
            "name":name, "cadence":"monthly", "item_id":id(item),
            "model_type":"unit", "billable_metric_id":metric,
            "unit_config":{"unit_amount":rate}
        });
        if !dimensions.is_null() {
            p["dimensional_price_configuration"] = dimensions.clone();
        }
        json!({"price":p})
    };
    s.post(
        "/plans",
        json!({"name":"Two fees","currency":"USD","prices":[price("A","1"),price("B","2")]}),
    )
}

#[test]
fn shared_metric_counts_once_and_spend_counts_both_prices() {
    let s = preview();
    let item = s.post("/items", json!({"name":"Calls"}));
    let metric = s.post(
        "/metrics",
        json!({
            "name":"Calls", "item_id":id(&item), "description":null,
            "sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"
        }),
    );
    let plan = shared_plan(&s, &item, id(&metric), Value::Null);
    let sub = subscribe(&s, &plan, "a");
    assert_shared_crossing(&s, &sub, id(&metric));
}

fn assert_shared_crossing(s: &Server, sub: &Value, metric: &str) {
    s.post(
        &local(sub),
        json!({"type":"usage_exceeded","metric_id":metric,"thresholds":[{"value":10}]}),
    );
    s.post(
        &local(sub),
        json!({"type":"spend_exceeded","currency":"USD","thresholds":[{"value":18}]}),
    );
    ingest(s, json!([event("a", "one", 6, START)]));
    tick(s);
    assert_eq!(quantity(s, sub), 6);
    assert!(messages(s, "subscription.usage_exceeded").is_empty());
    let spend = messages(s, "subscription.spend_exceeded");
    assert_eq!(spend.len(), 1);
    assert_eq!(spend[0]["properties"]["evaluated_amount"], "18");

    ingest(s, json!([event("a", "two", 4, START)]));
    tick(s);
    assert_eq!(quantity(s, sub), 10);
    let usage = messages(s, "subscription.usage_exceeded");
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0]["properties"]["evaluated_quantity"], 10);
    assert_eq!(usage[0]["properties"]["quantity_threshold"], 10);
    assert_eq!(usage[0]["properties"]["billable_metric_id"], metric);
}

#[test]
fn distinct_usage_unions_overlapping_filters_after_attribution() {
    let s = Server::open(None);
    let item = s.post("/items", json!({"name":"Editors"}));
    let metric = s.post(
        "/metrics",
        json!({
            "name":"Editors", "item_id":id(&item), "description":null,
            "sql":"SELECT COUNT(DISTINCT editor) FROM events WHERE event_name='calls'"
        }),
    );
    let group = s.post(
        "/dimensional_price_groups",
        json!({
            "name":"Tenant", "dimensions":["tenant"], "billable_metric_id":id(&metric)
        }),
    );
    let plan = shared_plan(
        &s,
        &item,
        id(&metric),
        json!({
            "dimensional_price_group_id":id(&group), "dimension_values":["alpha"]
        }),
    );
    let sub = subscribe(&s, &plan, "a");
    s.customer("b");
    let intervals = &sub["price_intervals"];
    s.call(
        "POST",
        &format!("/subscriptions/{}/price_intervals", id(&sub)),
        json!({"edit":[
            {"price_interval_id":id(&intervals[0]),"filter":"units >= 1 AND units <= 2"},
            {"price_interval_id":id(&intervals[1]),"filter":"units >= 2 AND units <= 3"}
        ]}),
        &[],
        200,
    );
    s.post(
        &local(&sub),
        json!({"type":"usage_exceeded","metric_id":id(&metric),"thresholds":[{"value":3}]}),
    );
    let mut excluded = event("a", "excluded", 2, START);
    excluded["properties"]["tenant"] = json!("beta");
    let mut repeated = event("a", "repeat", 3, START);
    repeated["properties"]["editor"] = json!("left");
    ingest(
        &s,
        json!([
            event("a", "left", 1, START),
            event("a", "both", 2, START),
            repeated,
            excluded,
            event("a", "neither", 4, START),
            event("b", "other", 2, START)
        ]),
    );
    assert_eq!(quantity(&s, &sub), 2);
    assert!(messages(&s, "subscription.usage_exceeded").is_empty());
    let later = "2026-03-01T00:01:00Z";
    ingest(&s, json!([event("a", "right", 3, later)]));
    assert!(messages(&s, "subscription.usage_exceeded").is_empty());
    s.control(json!({"op":"advance","to":later}));
    assert_eq!(quantity(&s, &sub), 3);
    let usage = messages(&s, "subscription.usage_exceeded");
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0]["properties"]["evaluated_quantity"], 3);
}

fn scaled_subscription(s: &Server, overrides: Value) -> Value {
    let item = s.post("/items", json!({"name":"Calls"}));
    // The pinned create schema does not expose parameter definitions.
    s.runtime()
        .transaction(|state| {
            state.resources.insert(
                "metric.scaled".into(),
                json!({
                    "id":"scaled", "name":"Scaled", "status":"active", "item":item,
                    "sql":"SELECT SUM(units) * {{factor}} FROM events WHERE event_name = {{kind}}",
                    "parameter_definitions":[
                        {"name":"factor","default_value":1},
                        {"name":"kind","default_value":"calls"}
                    ]
                }),
            );
            Ok(())
        })
        .unwrap();
    let plan = shared_plan(s, &item, "scaled", Value::Null);
    let sub = subscribe(s, &plan, "a");
    s.call(
        "POST",
        &format!("/subscriptions/{}/price_intervals", id(&sub)),
        json!({"edit":[{
            "price_interval_id":id(&sub["price_intervals"][1]),
            "metric_parameter_overrides":overrides
        }]}),
        &[],
        200,
    );
    sub
}

#[test]
fn shared_metric_unions_equivalent_parameter_defaults() {
    for overrides in [
        Value::Null,
        json!({}),
        json!({"factor":1}),
        json!({"kind":"calls"}),
        json!({"factor":1.0, "kind":"calls"}),
    ] {
        let s = preview();
        let sub = scaled_subscription(&s, overrides);
        assert_shared_crossing(&s, &sub, "scaled");
    }
}

#[test]
fn shared_metric_keeps_separate_parameter_sets() {
    let s = Server::open(None);
    let sub = scaled_subscription(&s, json!({"factor":1.5}));
    s.post(
        &local(&sub),
        json!({"type":"usage_exceeded","metric_id":"scaled","thresholds":[{"value":7.5}]}),
    );
    ingest(&s, json!([event("a", "sample", 3, START)]));
    tick(&s);
    assert_eq!(quantity(&s, &sub), 7.5);
    let usage = messages(&s, "subscription.usage_exceeded");
    assert_eq!(usage.len(), 1);
    assert_eq!(usage[0]["properties"]["evaluated_quantity"], 7.5);
}

#[test]
fn trial_gross_thresholds_rearm_on_the_first_paid_day() {
    let s = preview();
    let (plan, metric) = catalog(&s, None);
    s.customer("a");
    let sub = s.post(
        "/subscriptions",
        json!({"external_customer_id":"a","plan_id":id(&plan),"trial_duration_days":3}),
    );
    for alert in [
        json!({"type":"usage_exceeded","metric_id":metric,"thresholds":[{"value":10}]}),
        json!({"type":"spend_exceeded","currency":"USD","thresholds":[{"value":10}]}),
        json!({"type":"cost_exceeded","thresholds":[{"value":10}]}),
        json!({"type":"cost_exceeded","currency":"USD","grouping_keys":["tenant"],"thresholds":[{"value":10}]}),
    ] {
        s.post(&local(&sub), alert);
    }
    let paid = "2026-03-04T00:00:00Z";
    let kinds = [
        "subscription.usage_exceeded",
        "subscription.spend_exceeded",
        "subscription.grouped_cost_exceeded",
        "subscription.cost_exceeded",
    ];
    let counts = || kinds.map(|kind| messages(&s, kind).len());
    ingest(&s, json!([event("a", "trial", 10, START)]));
    tick(&s);
    assert_eq!(quantity(&s, &sub), 10);
    assert_eq!(counts(), [1, 1, 1, 0]);
    for kind in &kinds[..3] {
        let m = messages(&s, kind);
        assert_eq!(m[0]["properties"]["timeframe_start"], START);
        assert_eq!(m[0]["properties"]["timeframe_end"], paid);
    }
    assert_eq!(
        messages(&s, kinds[0])[0]["properties"]["evaluated_quantity"],
        10
    );
    assert_eq!(
        messages(&s, kinds[1])[0]["properties"]["evaluated_amount"],
        "10"
    );
    assert_eq!(
        messages(&s, kinds[2])[0]["properties"]["groups"],
        json!([{"group_values":["alpha"],"amount_threshold":"10","evaluated_amount":"10"}])
    );

    s.control(json!({"op":"advance","to":paid}));
    let docs = s.invoices();
    let trial = docs.iter().find(|i| i["invoice_date"] == paid).unwrap();
    assert_eq!(trial["line_items"][0]["subtotal"], "10.00");
    assert_eq!(trial["total"], "0.00");
    ingest(&s, json!([event("a", "paid", 9, paid)]));
    assert_eq!(quantity(&s, &sub), 9);
    assert_eq!(counts(), [1, 1, 1, 0]);
    ingest(&s, json!([event("a", "crossing", 1, paid)]));
    tick(&s);
    assert_eq!(counts(), [2, 2, 2, 1]);
    for kind in kinds {
        let m = messages(&s, kind);
        assert_eq!(m.last().unwrap()["properties"]["timeframe_start"], paid);
    }
    assert_eq!(
        messages(&s, kinds[3])[0]["properties"]["evaluated_amount"],
        "10"
    );
}

// Twin-only probe. Separate evaluations at the same clock instant are distinct,
// while a correction never re-arms a reached level in the same invoice window.
#[test]
fn same_instant_writes_and_recrossing_after_correction() {
    let s = Server::open(None);
    let (plan, metric) = catalog(&s, None);
    let sub = subscribe(&s, &plan, "a");
    let rule = s.post(
        &local(&sub),
        json!({"type":"usage_exceeded","metric_id":metric,
        "thresholds":[{"value":10},{"value":20}]}),
    );
    let kind = "subscription.usage_exceeded";
    for (i, key) in ["one", "two"].into_iter().enumerate() {
        ingest(&s, json!([event("a", key, 10, START)]));
        let reached = messages(&s, kind);
        assert_eq!(quantity(&s, &sub), 10 * (i + 1));
        assert_eq!(reached.len(), i + 1);
        assert_eq!(reached[i]["properties"]["quantity_threshold"], 10 * (i + 1));
    }
    for n in [1, 10] {
        let mut amendment = event("a", "two", n, START);
        amendment.as_object_mut().unwrap().remove("idempotency_key");
        let reply = s.call("PUT", "/events/two", amendment, &[], 200);
        assert_eq!(reply.body, json!({"amended":"two"}));
        tick(&s);
        assert_eq!(quantity(&s, &sub), 10 + n);
        assert_eq!(messages(&s, kind).len(), 2);
    }
    assert_eq!(s.get(&config(&rule)), rule);
}

#[test]
fn deleted_subscription_rule_stays_silent_across_a_billing_boundary() {
    let s = Server::open(None);
    let (plan, metric) = catalog(&s, None);
    let sub = subscribe(&s, &plan, "a");
    let rule = s.post(
        &local(&sub),
        json!({"type":"usage_exceeded","metric_id":metric,
        "thresholds":[{"value":10},{"value":20}]}),
    );
    let path = config(&rule);
    assert_eq!(list(&s, &sub), json!([rule]));
    ingest(&s, json!([event("a", "first", 10, START)]));
    let kind = "subscription.usage_exceeded";
    let before = messages(&s, kind);
    assert_eq!(before.len(), 1);
    assert_eq!(
        before[0]["properties"]["alert_configuration"]["id"],
        id(&rule)
    );
    s.delete(&path);
    assert_eq!(list(&s, &sub), json!([]));
    let missing = s.call("GET", &path, Value::Null, &[], 404);
    assert_eq!(
        missing.body,
        json!({"status":404,"title":"Alert resource not found",
        "detail":"Alert resource not found",
        "type":"https://docs.withorb.com/reference/error-responses#404-resource-not-found"})
    );
    ingest(&s, json!([event("a", "next", 10, START)]));
    assert_eq!(quantity(&s, &sub), 20);
    s.control(json!({"op":"advance","to":END}));
    ingest(&s, json!([event("a", "later", 21, END)]));
    tick(&s);
    assert_eq!(quantity(&s, &sub), 21);
    assert_eq!(list(&s, &sub), json!([]));
    assert_eq!(messages(&s, kind), before);
}
