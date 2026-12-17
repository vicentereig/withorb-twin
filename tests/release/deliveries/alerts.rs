use super::*;

fn metered(s: &mut Run, license: Option<&Value>) -> (Value, Value) {
    s.customer();
    let item = s.item();
    let metric = s.create(
        "/metrics",
        json!({"name":"Calls","item_id":id(&item),"description":null,
        "sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
    );
    let mut prices = vec![
        json!({"price":{"name":"API","cadence":"monthly","item_id":id(&item),
        "model_type":"unit","billable_metric_id":id(&metric),"unit_config":{"unit_amount":"1"},
        "license_type_id":license.map(id)}}),
    ];
    if let Some(kind) = license {
        prices.push(json!({"license_allocation_price":{"name":"Seats","item_id":id(&item),"model_type":"unit",
            "unit_config":{"unit_amount":"15"},"cadence":"monthly","billed_in_advance":true,"fixed_price_quantity":2,
            "license_type_id":id(kind),"license_allocations":[{"currency":"USD","amount":"10"}]}}));
    }
    (s.plan("Team", json!(prices)), metric)
}

fn usage(key: &str, n: usize, at: &str) -> Value {
    json!({"event_name":"calls","timestamp":at,"external_customer_id":"buyer","idempotency_key":key,"properties":{"units":n,"editor":key}})
}

fn ingest(s: &mut Run, events: &[Value]) {
    assert_eq!(
        s.post("/ingest", json!({"events":events}))["validation_failed"],
        json!([])
    );
}

#[test]
fn deliveries_alerts() {
    let wires = [
        "subscription.usage_exceeded",
        "subscription.spend_exceeded",
        "subscription.cost_exceeded",
        "subscription.invoicing_threshold_exceeded",
    ];
    run(
        "deliveries_alerts",
        json!({"flags":{"spend_alerts":true}}),
        &wires,
        |s| {
            let (plan, metric) = metered(s, None);
            let sub = s.create("/subscriptions",
                json!({"external_customer_id":"buyer","plan_id":id(&plan),"invoicing_threshold":"10"}));
            let path = format!("/alerts/subscription_id/{}", id(&sub));
            let usage_rule = s.create(&path,
                json!({"type":"usage_exceeded","metric_id":id(&metric),"thresholds":[{"value":10}]}));
            let spend = s.create(
                &path,
                json!({"type":"spend_exceeded","currency":"USD","thresholds":[{"value":10}],
            "price_filters":[{"field":"price_type","operator":"includes","values":["usage"]}]}),
            );
            let cost = s.create(
                &path,
                json!({"type":"cost_exceeded","thresholds":[{"value":10}]}),
            );
            ingest(s, &[usage("below", 9, START)]);
            s.batch(&[]);
            for _ in 0..2 {
                ingest(s, &[usage("cross", 1, START)]);
            }
            let batch = s.batch(&wires);
            for (wire, rule) in [(wires[0], usage_rule), (wires[1], spend), (wires[2], cost)] {
                let event = &batch[wire];
                assert_eq!(event["subscription"]["id"], id(&sub));
                let p = &event["properties"];
                assert_eq!(p["alert_configuration"]["id"], id(&rule));
                assert_eq!(p["timeframe_start"], START);
                assert_eq!(p["timeframe_end"], APRIL);
                if wire == wires[0] {
                    assert_eq!(p["billable_metric_id"], id(&metric));
                    assert_eq!(p["quantity_threshold"], 10);
                    assert_eq!(p["evaluated_quantity"], 10);
                } else {
                    assert_eq!(p["amount_threshold"], "10");
                    assert_eq!(p["evaluated_amount"], "10");
                }
            }
            let crossing = &batch[wires[3]];
            assert_eq!(crossing["subscription"]["id"], id(&sub));
            let p = &crossing["properties"];
            assert_eq!(p["threshold_invoice_created"], true);
            assert_eq!(p["invoicing_threshold"], "10");
            assert_eq!(p["evaluated_amount"], "10");
            let bills = s.get("/invoices");
            assert_eq!(rows(&bills).len(), 1);
            let bill = &bills["data"][0];
            assert_eq!(bill["id"], p["invoice_id"]);
            assert_eq!(bill["invoice_source"], "partial");
            assert_eq!(bill["total"], "10.00");
            assert_eq!(bill["currency"], "USD");
        },
    );
}

#[test]
fn deliveries_groups() {
    run(
        "deliveries_groups",
        json!({"flags":{"grouped_cost_alerts":true}}),
        &[
            "subscription.grouped_cost_exceeded",
            "subscription.alert_disabled",
        ],
        |s| {
            let (plan, _) = metered(s, None);
            let sub = s.subscribe(&plan);
            let rule = s.create(&format!("/alerts/subscription_id/{}",id(&sub)),
                json!({"type":"cost_exceeded","currency":"USD","grouping_keys":["editor"],"thresholds":[{"value":5}]}));
            let path = format!("/alerts/{}", id(&rule));
            ingest(s, &[usage("lead", 8, START)]);
            let grouped = s.event("subscription.grouped_cost_exceeded");
            assert_eq!(grouped["subscription"]["id"], id(&sub));
            let p = &grouped["properties"];
            assert_eq!(p["grouping_keys"], json!(["editor"]));
            assert_eq!(p["alert_configuration"]["id"], id(&rule));
            assert_eq!(
                p["groups"],
                json!([{"group_values":["lead"],"amount_threshold":"5","evaluated_amount":"8"}])
            );
            let more: Vec<_> = (1..1000)
                .map(|i| usage(&format!("editor{i}"), 1, START))
                .collect();
            for chunk in more.chunks(500) {
                ingest(s, chunk);
            }
            s.batch(&[]);
            assert_eq!(s.get(&path)["enabled"], true);
            ingest(s, &[usage("last", 1, START)]);
            let disabled = s.event("subscription.alert_disabled");
            assert_eq!(disabled["subscription"]["id"], id(&sub));
            let p = &disabled["properties"];
            assert_eq!(p["reason"], "system_cardinality_limit");
            assert_eq!(p["cardinality"], 1001);
            assert_eq!(p["cardinality_limit"], 1000);
            assert_eq!(p["alert_configuration"]["id"], id(&rule));
            assert_eq!(s.get(&path)["enabled"], false);
            // Disabling an alert must not drop the underlying billable reports.
            let end = "2026-03-02T00:00:00Z";
            s.advance(end);
            let query = format!("timeframe_start={START}&timeframe_end={end}&view_mode=cumulative");
            let costs = s.get(&format!("/subscriptions/{}/costs?{query}", id(&sub)));
            assert_eq!(rows(&costs).len(), 1);
            assert_eq!(costs["data"][0]["total"], "1008.00");
            assert_eq!(costs["data"][0]["per_price_costs"][0]["quantity"], 1008);
        },
    );
}

#[test]
fn deliveries_licenses() {
    run(
        "deliveries_licenses",
        json!({}),
        &[
            "subscription.license_balance_threshold_reached",
            "subscription.license_allocation_reset",
        ],
        |s| {
            let kind = s.create(
                "/license_types",
                json!({"name":"Editor","grouping_key":"editor"}),
            );
            let (plan, _) = metered(s, Some(&kind));
            let sub = s.subscribe(&plan);
            let seat = s.create("/licenses",
                json!({"license_type_id":id(&kind),"subscription_id":id(&sub),"external_license_id":"user42"}));
            let path = format!("/licenses/{}/usage", id(&seat));
            let rule = s.control(json!({
                "op":"license_alert","subscription_id":id(&sub),"license_type_id":id(&kind),
                "currency":"USD","percentages":[50,75,100]
            }));
            let at = "2026-03-01T00:01:00Z";
            ingest(s, &[usage("user42", 8, at)]);
            s.batch(&[]);
            s.advance(at);
            let fired = s.event("subscription.license_balance_threshold_reached");
            assert_eq!(fired["subscription"]["id"], id(&sub));
            assert_eq!(fired["properties"]["alert_configuration"]["id"], id(&rule));
            assert_eq!(
                fired["properties"]["licenses"],
                json!([{"external_license_id":"user42","license_type_id":id(&kind),"threshold_percentage":"75"}])
            );
            assert_eq!(fired["properties"]["timeframe_start"], START);
            assert_eq!(fired["properties"]["timeframe_end"], APRIL);
            s.advance("2026-03-01T01:00:00Z");
            let used = s.get(&path);
            assert_eq!(used["data"][0]["consumed_credits"], 8);
            assert_eq!(used["data"][0]["remaining_credits"], 2);
            s.advance(APRIL);
            let reset = s.event("subscription.license_allocation_reset");
            assert_eq!(reset["subscription"]["id"], id(&sub));
            assert_eq!(reset["properties"]["timeframe_start"], APRIL);
            assert_eq!(reset["properties"]["timeframe_end"], MAY);
            assert_eq!(
                reset["properties"]["reset_allocations"],
                json!([{"license_type_id":id(&kind),"pricing_unit_id":"USD","allocation_amount":"10"}])
            );
            s.advance("2026-04-01T01:00:00Z");
            let fresh = s.get(&path);
            assert_eq!(fresh["data"][0]["consumed_credits"], 0);
            assert_eq!(fresh["data"][0]["remaining_credits"], 10);
        },
    );
}
