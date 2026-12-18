//! Offline loopback with production HTTP routes and real scoped SQLite.

#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "alerts/parity_50.rs"]
mod parity_50;
#[allow(dead_code)]
#[path = "ledger/server.rs"]
mod server;
#[path = "vcr/strict.rs"]
mod strict;
#[path = "alerts/usage.rs"]
mod usage;
#[path = "alerts/versions.rs"]
mod versions;

use orb_twin::{http, runtime};
use serde_json::{Value, json};
use server::Server;
include!(concat!(env!("OUT_DIR"), "/routes.rs"));

const START: &str = "2026-03-01T00:00:00Z";
const END: &str = "2026-04-01T00:00:00Z";
fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap()
}
fn tick(s: &Server) {
    s.control(json!({"op":"drain","limit":10000}));
}
fn outbox(s: &Server) -> Vec<Value> {
    s.runtime()
        .read(|state| {
            Ok(serde_json::to_value(state)?["outbox"]
                .as_array()
                .unwrap()
                .clone())
        })
        .unwrap()
}
fn messages(s: &Server, kind: &str) -> Vec<Value> {
    outbox(s)
        .iter()
        .filter_map(|row| row["payload"]["expanded"].as_str())
        .map(|x| serde_json::from_str::<Value>(x).unwrap())
        .filter(|v| v["type"] == kind)
        .collect()
}
fn catalog(s: &Server, license: Option<&str>) -> (Value, String) {
    let item = s.post("/items", json!({"name":"API"}));
    let metric=s.post("/metrics",json!({"name":"Calls","item_id":id(&item),"description":null,"sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}));
    let price = json!({"name":"API","cadence":"monthly","item_id":id(&item),"model_type":"unit","billable_metric_id":id(&metric),"unit_config":{"unit_amount":"1"},"license_type_id":license});
    let mut prices = vec![json!({"price":price})];
    if let Some(kind) = license {
        prices.push(json!({"license_allocation_price":{"name":"Seats","item_id":id(&item),"model_type":"unit","unit_config":{"unit_amount":"15"},"cadence":"monthly","billed_in_advance":true,"fixed_price_quantity":2,"license_type_id":kind,"license_allocations":[{"currency":"USD","amount":"10"}]}}));
    }
    (
        s.post(
            "/plans",
            json!({"name":"Team","currency":"USD","prices":prices}),
        ),
        id(&metric).to_owned(),
    )
}
fn subscribe(s: &Server, p: &Value, alias: &str) -> Value {
    s.customer(alias);
    s.post(
        "/subscriptions",
        json!({"external_customer_id":alias,"plan_id":id(p)}),
    )
}
fn event(alias: &str, key: &str, n: usize, at: &str) -> Value {
    json!({"event_name":"calls","timestamp":at,"external_customer_id":alias,"idempotency_key":key,"properties":{"units":n,"editor":key,"tenant":"alpha"}})
}
fn ingest(s: &Server, events: Value) {
    let r = s.call("POST", "/ingest", json!({"events":events}), &[], 200);
    assert_eq!(r.body["validation_failed"], json!([]));
}
fn invalid_alert() -> Value {
    json!({"status":400,"title":"Invalid request","detail":"Invalid request",
        "type":"https://docs.withorb.com/reference/error-responses#400-request-validation-errors",
        "validation_errors":["Invalid or missing alert configuration"]})
}
fn config(a: &Value) -> String {
    format!("/alerts/{}", id(a))
}
fn local(sub: &Value) -> String {
    format!("/alerts/subscription_id/{}", id(sub))
}
fn list(s: &Server, sub: &Value) -> Value {
    s.get(&format!("/alerts?subscription_id={}", id(sub)))["data"].clone()
}
fn preview() -> Server {
    Server::configured(
        None,
        json!({"flags":{"spend_alerts":true,"grouped_cost_alerts":true}}),
    )
}

#[test]
fn usage_before_and_after_inheritance_disable_instance_restart_and_grace() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("alerts.sqlite");
    let s = Server::open(Some(&db));
    let (plan, m) = catalog(&s, None);
    let a = subscribe(&s, &plan, "a");
    let path = format!("/alerts/plan_id/{}", id(&plan));
    let rule =
        json!({"type":"usage_exceeded","metric_id":m,"thresholds":[{"value":20},{"value":10}]});
    let alert = s.post(&path, rule.clone());
    assert_eq!(alert["plan"]["plan_version"], "1");
    assert_eq!(list(&s, &a), json!([alert]));
    assert_eq!(s.call("POST", &path, rule, &[], 400).body, invalid_alert());
    assert_eq!(list(&s, &a), json!([alert]));
    let b = subscribe(&s, &plan, "b");
    let url = config(&alert);
    assert_eq!(list(&s, &b), json!([alert]));
    assert_eq!(
        s.call("DELETE", &url, Value::Null, &[], 400).body,
        invalid_alert()
    );
    assert_eq!(s.get(&url), alert);
    let toggle = |action: &str| format!("{url}/{action}?subscription_id={}", id(&a));
    s.call("POST", &toggle("disable"), Value::Null, &[], 200);
    assert_eq!(list(&s, &a)[0]["enabled"], false);
    assert_eq!(list(&s, &b)[0]["enabled"], true);
    assert_eq!(s.get(&url)["enabled"], true);
    ingest(
        &s,
        json!([event("a", "ka", 21, START), event("b", "kb", 20, START)]),
    );
    tick(&s);
    let kind = "subscription.usage_exceeded";
    let ms = messages(&s, kind);
    assert_eq!(ms.len(), 1);
    assert_eq!(ms[0]["subscription"]["id"], b["id"]);
    assert_eq!(ms[0]["properties"]["quantity_threshold"], 20);
    assert_eq!(
        ms[0]["properties"]["alert_configuration"]["thresholds"][1]["value"],
        "10"
    );
    drop(s);
    let s = Server::open(Some(&db));
    tick(&s);
    assert_eq!(messages(&s, kind).len(), 1);
    assert_eq!(
        s.call("POST", &toggle("enable"), Value::Null, &[], 200)
            .body,
        alert
    );
    assert_eq!(list(&s, &a), json!([alert]));
    assert_eq!(list(&s, &b), json!([alert]));
    assert_eq!(s.get(&url), alert);
    assert_eq!(messages(&s, kind).len(), 2);
    s.call(
        "PUT",
        &url,
        json!({"thresholds":[{"value":20},{"value":30}]}),
        &[],
        200,
    );
    assert_eq!(
        s.get(&url)["thresholds"],
        json!([{"value":20},{"value":30}])
    );
    assert_eq!(messages(&s, kind).len(), 2);
    s.control(json!({"op":"advance","to":END}));
    ingest(
        &s,
        json!([
            event("a", "late", 9, "2026-03-31T23:59:59Z"),
            event("a", "new", 20, END)
        ]),
    );
    tick(&s);
    let ms = messages(&s, kind);
    assert_eq!(ms.len(), 4);
    assert!(
        ms.iter()
            .any(|e| e["properties"]["quantity_threshold"] == 30
                && e["properties"]["evaluated_quantity"] == 30
                && e["properties"]["timeframe_start"] == START
                && e["properties"]["timeframe_end"] == END)
    );
    assert!(
        ms.iter()
            .any(|e| e["properties"]["quantity_threshold"] == 20
                && e["properties"]["evaluated_quantity"] == 20
                && e["properties"]["timeframe_start"] == END
                && e["properties"]["timeframe_end"] == "2026-05-01T00:00:00Z")
    );
}

#[test]
fn strict_balance_and_real_gated_topup() {
    let s = Server::open(None);
    let c = s.customer("payer");
    s.entry(&c, json!({"entry_type":"increment","amount":11}));
    let path = "/alerts/external_customer_id/payer";
    let alert = s.post(
        path,
        json!({"currency":"credits","type":"credit_balance_dropped","thresholds":[{"value":10}]}),
    );
    let direct = format!(
        "/alerts/customer_id/{}",
        c.trim_start_matches("/customers/")
    );
    s.call(
        "POST",
        &direct,
        json!({"currency":"credits","type":"credit_balance_dropped","thresholds":[{"value":1}]}),
        &[],
        400,
    );
    for kind in ["credit_balance_recovered", "credit_balance_depleted"] {
        s.post(&direct, json!({"type":kind,"currency":"credits"}));
    }
    let page = s.get("/alerts?external_customer_id=payer&limit=1");
    assert_eq!(page["pagination_metadata"]["has_more"], true);
    let cursor = page["pagination_metadata"]["next_cursor"].as_str().unwrap();
    assert_eq!(
        s.get(&format!(
            "/alerts?external_customer_id=payer&cursor={cursor}"
        ))["data"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    s.post(&format!("{c}/credits/top_ups"),json!({"currency":"credits","amount":"25","threshold":"10","per_unit_cost_basis":"0.2",
        "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":true}}));
    let kind = "customer.credit_balance_dropped";
    for n in [11, 10, 9] {
        if n != 11 {
            s.entry(&c, json!({"entry_type":"decrement","amount":1}));
        }
        tick(&s);
        let b = s.balance(&c);
        assert_eq!(b["balance"], n);
        assert_eq!(b["pending_payment_balance"], if n == 11 { 0 } else { 25 });
        assert_eq!(s.invoices().len(), usize::from(n <= 10));
        assert_eq!(messages(&s, kind).len(), usize::from(n < 10));
        assert_eq!(
            s.get(&config(&alert))["balance_alert_status"][0]["in_alert"],
            n < 10
        );
    }
    assert_eq!(
        messages(&s, kind)[0]["properties"]["balance_threshold"],
        "10"
    );
    s.entry(&c, json!({"entry_type":"decrement","amount":9}));
    tick(&s);
    assert_eq!(s.balance(&c)["balance"], 0);
    assert_eq!(
        s.get(&config(&alert))["balance_alert_status"],
        json!([{"threshold_value":10,"in_alert":true}])
    );
    assert_eq!(messages(&s, "customer.credit_balance_depleted").len(), 1);
    assert!(messages(&s, "customer.credit_balance_recovered").is_empty());
    s.entry(&c, json!({"entry_type":"increment","amount":11}));
    tick(&s);
    assert_eq!(s.balance(&c)["balance"], 11);
    assert_eq!(messages(&s, "customer.credit_balance_depleted").len(), 1);
    assert_eq!(messages(&s, "customer.credit_balance_recovered").len(), 1);
    assert_eq!(
        s.get(&config(&alert))["balance_alert_status"][0]["in_alert"],
        false
    );
    s.delete(&config(&alert));
    s.call("GET", &config(&alert), Value::Null, &[], 404);
    s.entry(&c, json!({"entry_type":"decrement","amount":2}));
    tick(&s);
    assert_eq!(messages(&s, kind).len(), 1);
}

#[test]
fn licensed_consumption_and_period_reset() {
    let s = Server::open(None);
    let kind = s.post(
        "/license_types",
        json!({"name":"Editor","grouping_key":"editor"}),
    );
    let (p, _) = catalog(&s, Some(id(&kind)));
    let sub = subscribe(&s, &p, "a");
    s.post("/licenses",json!({"license_type_id":id(&kind),"subscription_id":id(&sub),"external_license_id":"user42"}));
    s.control(json!({"op":"license_alert","subscription_id":id(&sub),"license_type_id":id(&kind),"currency":"USD","percentages":[50,75,100]}));
    let at = "2026-03-01T00:01:00Z";
    ingest(&s, json!([event("a", "user42", 8, at)]));
    tick(&s);
    assert!(messages(&s, "subscription.license_balance_threshold_reached").is_empty());
    s.control(json!({"op":"advance","to":at}));
    tick(&s);
    let fired = messages(&s, "subscription.license_balance_threshold_reached");
    assert_eq!(fired.len(), 1);
    assert_eq!(
        fired[0]["properties"]["licenses"],
        json!([{"external_license_id":"user42","license_type_id":id(&kind),"threshold_percentage":"75"}])
    );
    s.control(json!({"op":"advance","to":END}));
    tick(&s);
    tick(&s);
    let reset = messages(&s, "subscription.license_allocation_reset");
    assert_eq!(reset.len(), 1);
    assert_eq!(
        reset[0]["properties"]["reset_allocations"],
        json!([{"license_type_id":id(&kind),"pricing_unit_id":"USD","allocation_amount":"10"}])
    );
    let mut again = event("a", "next", 10, END);
    again["properties"]["editor"] = json!("user42");
    ingest(&s, json!([again]));
    let fired = messages(&s, "subscription.license_balance_threshold_reached");
    assert_eq!(fired.len(), 2);
    assert_eq!(
        fired[1]["properties"]["licenses"][0]["threshold_percentage"],
        "100"
    );
    assert_eq!(fired[1]["properties"]["timeframe_start"], END);
}

#[test]
fn credited_spend_and_two_partials_have_independent_bases() {
    let s = preview();
    let (plan, _) = catalog(&s, None);
    let paid = subscribe(&s, &plan, "covered");
    let path = local(&paid);
    let cost = json!({"type":"cost_exceeded","thresholds":[{"value":25}]});
    s.post(&path, cost.clone());
    let spend = json!({"type":"spend_exceeded","currency":"USD","thresholds":[{"value":25}]});
    let spend_rule = s.post(&path, spend.clone());
    let before = list(&s, &paid);
    assert_eq!(before.as_array().unwrap().len(), 2);
    assert_eq!(s.call("POST", &path, spend, &[], 400).body, invalid_alert());
    assert_eq!(list(&s, &paid), before);
    s.entry(
        "/customers/external_customer_id/covered",
        json!({"entry_type":"increment","currency":"USD","amount":30}),
    );
    ingest(&s, json!([event("covered", "k", 30, START)]));
    tick(&s);
    let gross = messages(&s, "subscription.spend_exceeded");
    assert_eq!(gross.len(), 1);
    assert_eq!(gross[0]["subscription"]["id"], id(&paid));
    let p = &gross[0]["properties"];
    assert_eq!(p["alert_configuration"]["id"], id(&spend_rule));
    assert_eq!(p["amount_threshold"], "25");
    assert_eq!(p["evaluated_amount"], "30");
    let upcoming = |sub: &Value| s.get(&format!("/invoices/upcoming?subscription_id={}", id(sub)));
    assert_eq!(upcoming(&paid)["total"], "0.00");
    assert!(messages(&s, "subscription.cost_exceeded").is_empty());
    assert!(messages(&s, "subscription.invoicing_threshold_exceeded").is_empty());
    assert_eq!(s.get("/invoices")["data"], json!([]));
    let blocks = s.get(
        "/customers/external_customer_id/covered/credits?currency=USD&include_all_blocks=true",
    );
    assert_eq!(blocks["data"].as_array().unwrap().len(), 1);
    assert_eq!(blocks["data"][0]["credit_block_source"], "manual");
    assert_eq!(blocks["data"][0]["maximum_initial_balance"], 30);
    assert_eq!(blocks["data"][0]["balance"], 0);
    s.customer("arrears");
    let sub = s.post(
        "/subscriptions",
        json!({"external_customer_id":"arrears","plan_id":id(&plan),"invoicing_threshold":"10"}),
    );
    let cost_rule = s.post(&local(&sub), cost);
    for (key, n) in [("a", 10), ("b", 10), ("c", 5)] {
        ingest(&s, json!([event("arrears", key, n, START)]));
        tick(&s);
    }
    let partials = messages(&s, "subscription.invoicing_threshold_exceeded");
    assert_eq!(partials.len(), 2);
    assert_ne!(
        partials[0]["properties"]["invoice_id"],
        partials[1]["properties"]["invoice_id"]
    );
    for msg in partials {
        let p = &msg["properties"];
        assert_eq!(p["evaluated_amount"], "10");
        assert_eq!(p["invoicing_threshold"], "10");
        assert_eq!(p["threshold_invoice_created"], true);
        let doc = s.get(&format!("/invoices/{}", p["invoice_id"].as_str().unwrap()));
        assert_eq!(doc["invoice_source"], "partial");
        assert_eq!(doc["total"], "10.00");
    }
    let m = messages(&s, "subscription.cost_exceeded");
    assert_eq!(m.len(), 1);
    assert_eq!(m[0]["subscription"]["id"], id(&sub));
    assert_eq!(
        m[0]["properties"]["alert_configuration"]["id"],
        id(&cost_rule)
    );
    assert_eq!(m[0]["properties"]["amount_threshold"], "25");
    assert_eq!(m[0]["properties"]["evaluated_amount"], "25");
    let draft = upcoming(&sub);
    assert_eq!(draft["currency"], "USD");
    assert_eq!(draft["total"], "5.00");
    assert_eq!(draft["line_items"][0]["partially_invoiced_amount"], "20.00");
    assert_eq!(messages(&s, "subscription.spend_exceeded"), gross);
    assert_eq!(s.get("/invoices")["data"].as_array().unwrap().len(), 2);
}

#[test]
fn grouped_overrides_clear_and_cardinality_isolation() {
    let s = preview();
    let (plan, _) = catalog(&s, None);
    let sub = subscribe(&s, &plan, "tenant");
    let second = subscribe(&s, &plan, "second");
    let inherited=s.post(&format!("/alerts/plan_id/{}",id(&plan)),json!({"type":"cost_exceeded","currency":"USD","thresholds":[{"value":1}],"grouping_keys":["editor"]}));
    let rule = s.post(
        &local(&sub),
        json!({"type":"cost_exceeded","currency":"USD","thresholds":[{"value":3}],
        "grouping_keys":["tenant","editor"],"threshold_overrides":[
        {"group_keys":["editor"],"group_values":["silent"],"thresholds":[]},
        {"group_values":["alpha","raised"],"thresholds":[{"value":7}]}]}),
    );
    ingest(
        &s,
        json!([
            event("tenant", "silent", 5, START),
            event("tenant", "raised", 8, START),
            event("tenant", "usual", 5, START)
        ]),
    );
    tick(&s);
    let groups = messages(&s, "subscription.grouped_cost_exceeded");
    let own = groups
        .iter()
        .find(|m| m["properties"]["alert_configuration"]["id"] == rule["id"])
        .unwrap();
    assert_eq!(
        own["properties"]["groups"],
        json!([
        {"group_values":["alpha","raised"],"amount_threshold":"7","evaluated_amount":"8"},
        {"group_values":["alpha","usual"],"amount_threshold":"3","evaluated_amount":"5"}])
    );
    let url = config(&rule);
    s.call(
        "PUT",
        &url,
        json!({"thresholds":[{"value":3}],"threshold_overrides":[]}),
        &[],
        200,
    );
    assert_eq!(s.get(&url)["threshold_overrides"], json!([]));
    s.delete(&url);
    s.call("GET", &url, Value::Null, &[], 404);
    let batch: Vec<_> = (0..997)
        .map(|i| event("tenant", &format!("k{i}"), 1, START))
        .collect();
    for chunk in batch.chunks(500) {
        ingest(&s, json!(chunk));
    }
    assert!(messages(&s, "subscription.alert_disabled").is_empty());
    assert_eq!(list(&s, &sub), json!([inherited]));
    ingest(&s, json!([event("tenant", "limit", 2, START)]));
    tick(&s);
    let disabled = messages(&s, "subscription.alert_disabled");
    assert_eq!(disabled.len(), 1);
    assert_eq!(disabled[0]["properties"]["cardinality"], 1001);
    assert_eq!(disabled[0]["properties"]["cardinality_limit"], 1000);
    assert_eq!(
        disabled[0]["properties"]["alert_configuration"]["id"],
        id(&inherited)
    );
    assert_eq!(disabled[0]["subscription"]["id"], id(&sub));
    assert_eq!(
        disabled[0]["properties"]["reason"],
        "system_cardinality_limit"
    );
    assert_eq!(list(&s, &sub)[0]["enabled"], false);
    assert_eq!(list(&s, &second)[0]["enabled"], true);
    assert_eq!(s.get(&config(&inherited))["enabled"], true);
    ingest(&s, json!([event("second", "still-active", 1, START)]));
    let batches = messages(&s, "subscription.grouped_cost_exceeded");
    let last = batches.last().unwrap();
    assert_eq!(last["subscription"]["id"], id(&second));
    assert_eq!(
        last["properties"]["groups"][0]["group_values"],
        json!(["still-active"])
    );
    assert_eq!(messages(&s, "subscription.alert_disabled"), disabled);
}

#[path = "webhooks/receiver.rs"]
mod receiver;

#[test]
fn signed_live_events_replay_and_retry_do_not_repeat_purchases() {
    let c = control::Client::start(
        None,
        json!({"run":"alert_delivery","account":"synthetic","mode":"test"}),
    );
    let post = |path: &str, body: Value, headers: &[(&str, &str)], status| {
        let r = c.twin.call(
            path,
            common::Options {
                method: "POST",
                body: Some(body),
                headers,
                ..Default::default()
            },
        );
        assert_eq!(r.status, status, "{path} {r:?}");
        r.body
    };
    let url = "https://local.invalid/alerts";
    let endpoint = post(
        "/webhook_endpoints",
        json!({"url":url,"enabled_event_types":["customer.created","customer.credit_ledger_incremented","customer.credit_balance_dropped","invoice.issued","invoice.issued_summary","subscription.usage_exceeded","subscription.invoicing_threshold_exceeded"]}),
        &[],
        201,
    );
    let secret = endpoint["secret"].as_str().unwrap();
    let recorder = receiver::Recorder::attach(&c, url, [204, 204, 500, 204]);
    let drain = || c.ok(json!({"op":"drain","limit":1000}));
    let next = || recorder.next().checked(secret);
    let customer = json!({"name":"Synthetic","email":"a@example.invalid","currency":"USD","external_customer_id":"a"});
    post("/customers", customer.clone(), &[("Dry-Run", "true")], 201);
    let key = [("Idempotency-Key", "new")];
    let row = post("/customers", customer.clone(), &key, 201);
    assert_eq!(post("/customers", customer, &key, 201), row);
    let path = "/customers/external_customer_id/a/credits/ledger_entry";
    post(
        path,
        json!({"entry_type":"increment","amount":11}),
        &[],
        201,
    );
    post(
        "/alerts/external_customer_id/a",
        json!({"currency":"credits","type":"credit_balance_dropped","thresholds":[{"value":10}]}),
        &[],
        201,
    );
    post(
        "/customers/external_customer_id/a/credits/top_ups",
        json!({"currency":"credits","amount":"25","threshold":"10","per_unit_cost_basis":"0.2",
        "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":true}}),
        &[],
        201,
    );
    drain();
    assert_eq!(next()["customer"]["id"], row["id"]);
    assert_eq!(
        next()["properties"]["block"]["credit_block_source"],
        "manual"
    );
    recorder.empty();
    post(path, json!({"entry_type":"decrement","amount":1}), &[], 201);
    drain();
    let failed = recorder.next();
    let top = failed.checked(secret);
    assert_eq!(top["properties"]["block"]["credit_block_source"], "top_up");
    assert_eq!(top["properties"]["block"]["status"], "pending_payment");
    recorder.empty();
    let balance_path = "/customers/external_customer_id/a/credits/balance";
    let pending = c.twin.get(balance_path);
    assert_eq!(pending.status, 200);
    assert_eq!(pending.body["balance"], 10);
    assert_eq!(pending.body["pending_payment_balance"], 25);
    let before_retry = c.twin.get("/invoices");
    assert_eq!(before_retry.status, 200);
    assert_eq!(before_retry.body["data"].as_array().unwrap().len(), 1);
    post(path, json!({"entry_type":"decrement","amount":1}), &[], 201);
    drain();
    assert_eq!(next()["properties"]["balance_threshold"], "10");
    c.ok(json!({"op":"advance","to":"2026-03-01T00:00:05Z"}));
    let retry = recorder.next();
    assert_eq!(retry.checked(secret), top);
    assert_eq!(retry.raw, failed.raw);
    assert_ne!(retry.timestamp, failed.timestamp);
    recorder.empty();
    let balance = c.twin.get(balance_path).body;
    assert_eq!(balance["balance"], 9);
    assert_eq!(balance["pending_payment_balance"], 25);
    let invoices = c.twin.get("/invoices").body;
    assert_eq!(invoices["data"].as_array().unwrap().len(), 1);
    let purchase = &invoices["data"][0];
    assert_eq!(id(purchase), id(&before_retry.body["data"][0]));
    assert_eq!(purchase["currency"], "USD");
    assert_eq!(purchase["total"], "5.00");
    let paid = post(
        &format!("/invoices/{}/mark_paid", id(purchase)),
        json!({"payment_received_date":"2026-03-01"}),
        &[],
        200,
    );
    assert_eq!(paid["status"], "paid");
    assert_eq!(id(&paid), id(purchase));
    let funded = c.twin.get(balance_path).body;
    assert_eq!(funded["balance"], 34);
    assert_eq!(funded["pending_payment_balance"], 0);
    assert_eq!(
        c.twin.get("/invoices").body["data"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    let item = post("/items", json!({"name":"API"}), &[], 201);
    let metric = post(
        "/metrics",
        json!({"name":"Calls","item_id":id(&item),"description":null,"sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
        &[],
        201,
    );
    let plan = post(
        "/plans",
        json!({"name":"Team","currency":"USD","prices":[{"price":{"name":"API","cadence":"monthly","item_id":id(&item),"model_type":"unit","billable_metric_id":id(&metric),"unit_config":{"unit_amount":"1"}}}]}),
        &[],
        201,
    );
    let sub = post(
        "/subscriptions",
        json!({"plan_id":id(&plan),"external_customer_id":"a","invoicing_threshold":"10"}),
        &[],
        201,
    );
    post(
        &local(&sub),
        json!({"type":"usage_exceeded","metric_id":id(&metric),"thresholds":[{"value":10},{"value":20}]}),
        &[],
        201,
    );
    let payload = json!({"events":[event("a","bill",21,"2026-03-01T00:00:05Z")]});
    for _ in 0..2 {
        post("/ingest", payload.clone(), &[], 200);
    }
    drain();
    let events: Vec<_> = (0..4).map(|_| next()).collect();
    let props = |kind: &str| &events.iter().find(|e| e["type"] == kind).unwrap()["properties"];
    assert_eq!(
        props("subscription.usage_exceeded")["quantity_threshold"],
        20
    );
    let usage = props("subscription.usage_exceeded");
    assert_eq!(usage["evaluated_quantity"], 21);
    assert_eq!(
        usage["alert_configuration"]["thresholds"],
        json!([{"value":"10"},{"value":"20"}])
    );
    let crossing = props("subscription.invoicing_threshold_exceeded");
    assert_eq!(crossing["evaluated_amount"], "21");
    let bill = c.twin.get(&format!(
        "/invoices/{}",
        crossing["invoice_id"].as_str().unwrap()
    ));
    assert_eq!(bill.status, 200);
    assert_eq!(bill.body["total"], "21.00");
    for kind in ["invoice.issued", "invoice.issued_summary"] {
        let e = events.iter().find(|e| e["type"] == kind).unwrap();
        assert_eq!(e["invoice"]["id"], crossing["invoice_id"]);
        assert!(e["invoice"].get("line_items").is_none());
    }
    recorder.empty();
}

#[test]
fn plan_versions_and_scheduled_cut_keep_cost_and_remove_obsolete_metric() {
    let s = Server::open(None);
    let (a, metric) = catalog(&s, None);
    let (b, _) = catalog(&s, None);
    let path = format!("/alerts/plan_id/{}", id(&a));
    let cost = s.post(
        &path,
        json!({"type":"cost_exceeded","thresholds":[{"value":5}]}),
    );
    let usage = s.post(
        &path,
        json!({"type":"usage_exceeded","metric_id":metric,"thresholds":[{"value":5}]}),
    );
    let sub = subscribe(&s, &a, "a");
    s.post(
        &format!("/plans/{}/versions", id(&a)),
        json!({"version":2,"set_as_default":true}),
    );
    let other = subscribe(&s, &a, "b");
    assert_eq!(list(&s, &other), json!([]));
    let migration=s.post("/migrations",json!({"plan_id":id(&a),"target_plan_version_number":2,"plan_version_numbers":[1],"effective_time":"immediately","skip_grace_period":true}));
    tick(&s);
    assert_eq!(
        s.get(&format!("/migrations/{}", id(&migration)))["status"],
        "completed"
    );
    assert_eq!(list(&s, &sub).as_array().unwrap().len(), 2);
    for kind in [
        "plan.migration_scheduled",
        "plan.migration_started",
        "plan.migration_completed",
        "subscription.plan_version_changed",
    ] {
        assert_eq!(messages(&s, kind).len(), 1, "{kind}");
    }
    let cut = "2026-03-15T00:00:00Z";
    s.call(
        "POST",
        &format!("/subscriptions/{}/schedule_plan_change", id(&sub)),
        json!({"plan_id":id(&b),"change_option":"requested_date","change_date":"2026-03-15"}),
        &[],
        200,
    );
    let scheduled = messages(&s, "subscription.plan_change_scheduled");
    assert_eq!(scheduled.len(), 1);
    assert_eq!(
        scheduled[0]["properties"],
        json!({"previous_plan_id":id(&a),"new_plan_id":id(&b),"change_date":cut})
    );
    let current = format!("/subscriptions/{}", id(&sub));
    assert_eq!(s.get(&current)["plan"]["id"], id(&a));
    assert_eq!(list(&s, &sub).as_array().unwrap().len(), 2);
    assert!(messages(&s, "subscription.plan_changed").is_empty());
    s.control(json!({"op":"advance","to":cut}));
    tick(&s);
    assert_eq!(
        messages(&s, "subscription.plan_change_scheduled"),
        scheduled
    );
    let changed = messages(&s, "subscription.plan_changed");
    assert_eq!(changed.len(), 1);
    assert_eq!(changed[0]["created_at"], cut);
    assert_eq!(changed[0]["properties"]["previous_plan_id"], id(&a));
    assert_eq!(s.get(&current)["plan"]["id"], id(&b));
    assert_eq!(list(&s, &sub), json!([cost]));
    assert_eq!(s.get(&config(&usage))["enabled"], true);
    ingest(&s, json!([event("a", "after", 6, cut)]));
    let fired = messages(&s, "subscription.cost_exceeded");
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0]["properties"]["timeframe_start"], cut);
    assert_eq!(messages(&s, "subscription.plan_changed"), changed);
    assert!(messages(&s, "subscription.usage_exceeded").is_empty());
}

#[test]
fn assigned_contracts_and_producer_inventory_match_pins() {
    use std::collections::BTreeSet;
    let api: Value =
        serde_json::from_slice(&std::fs::read("sources/orb-openapi.json").unwrap()).unwrap();
    let mut keys = BTreeSet::new();
    for row in include_str!("../src/alerts/producers.tsv").lines().skip(1) {
        let cols: Vec<_> = row.split('\t').collect();
        let [wire, count, status, reference] = cols[..] else {
            panic!("{row}")
        };
        match status {
            "wired" | "adapter" | "private" => {
                assert!(std::path::Path::new(reference).is_file(), "{row}")
            }
            "unsupported" => assert!(!reference.is_empty()),
            _ => panic!("{row}"),
        }
        assert!(keys.insert(wire.to_string()));
        match count {
            "1" => {}
            "2" => assert!(keys.insert(format!("{wire}.standard"))),
            _ => panic!("{row}"),
        }
    }
    assert_eq!(keys.len(), 127);
    assert_eq!(
        keys.iter().filter(|k| !k.ends_with(".standard")).count(),
        91
    );
    let resolve = |v: &Value| {
        v["$ref"]
            .as_str()
            .map(|r| &api["components"]["schemas"][r.rsplit('/').next().unwrap()])
    };
    for k in &keys {
        let schema =
            &api["webhooks"][k]["post"]["requestBody"]["content"]["application/json"]["schema"];
        let schema = resolve(schema).unwrap_or(schema);
        assert_eq!(
            schema["properties"]["type"]["enum"],
            json!([k.trim_end_matches(".standard")]),
            "{k}"
        );
    }
    let spec: BTreeSet<_> = include_str!("../spec/webhooks.tsv")
        .lines()
        .skip(1)
        .map(|row| row.split('\t').nth(1).unwrap().to_string())
        .collect();
    assert_eq!(spec, keys);
    let mut http = 0;
    for row in include_str!("../planning/coverage.tsv").lines().skip(1) {
        let cols: Vec<_> = row.split('\t').collect();
        if cols[0] == "Webhook" {
            assert!(keys.remove(cols[1]));
        }
        if cols[3] == "ORB-23" {
            let (method, path) = cols[2].split_once(' ').unwrap();
            assert_eq!(
                api["paths"][path][method.to_lowercase()]["operationId"],
                cols[1]
            );
            http += 1;
        }
    }
    assert!(keys.is_empty());
    assert_eq!(http, 10);
}

#[test]
fn validation_dry_run_replay_and_timestamp_filters() {
    let s = Server::open(None);
    let (plan, m) = catalog(&s, None);
    let sub = subscribe(&s, &plan, "a");
    let path = local(&sub);
    for invalid in [
        json!({"type":"cost_exceeded","thresholds":[{"value":3}],"currency":"USD"}),
        json!({"type":"cost_exceeded","thresholds":[{"value":3}],"currency":"USD","grouping_keys":["a"]}),
        json!({"type":"spend_exceeded","thresholds":[{"value":3}],"currency":"USD"}),
        json!({"type":"usage_exceeded","thresholds":[{"value":1}]}),
        json!({"type":"usage_exceeded","metric_id":m,"thresholds":[{"value":1},{"value":1.0}]}),
    ] {
        s.call("POST", &path, invalid, &[], 400);
    }
    let rule = json!({"type":"usage_exceeded","metric_id":m,"thresholds":[{"value":3}]});
    ingest(&s, json!([event("a", "initial", 4, START)]));
    s.call("POST", &path, rule.clone(), &[("Dry-Run", "true")], 201);
    assert!(messages(&s, "subscription.usage_exceeded").is_empty());
    assert_eq!(list(&s, &sub), json!([]));
    let keyed = || {
        s.call(
            "POST",
            &path,
            rule.clone(),
            &[("Idempotency-Key", "once")],
            201,
        )
        .body
    };
    let created = keyed();
    assert_eq!(keyed(), created);
    assert_eq!(messages(&s, "subscription.usage_exceeded").len(), 1);
    let base = format!("/alerts?subscription_id={}", id(&sub));
    for (op, n) in [("gt", 0), ("gte", 1), ("lt", 0), ("lte", 1)] {
        assert_eq!(
            s.get(&format!("{base}&created_at[{op}]={START}"))["data"]
                .as_array()
                .unwrap()
                .len(),
            n
        );
    }
    s.call(
        "GET",
        &format!("{base}&external_customer_id=a"),
        Value::Null,
        &[],
        400,
    );
    s.call(
        "PUT",
        &config(&created),
        json!({"thresholds":[{"value":4}],"price_filters":[]}),
        &[],
        400,
    );
    assert_eq!(s.get(&config(&created)), created);
    s.call(
        "PUT",
        &config(&created),
        json!({"thresholds":[{"value":4}]}),
        &[],
        200,
    );
    assert_eq!(messages(&s, "subscription.usage_exceeded").len(), 2);
}

#[test]
fn expanded_domain_changes_and_unmatched_aliases_are_frozen_once() {
    let s = Server::open(None);
    s.post(
        "/webhook_endpoints",
        json!({"url":"https://events.invalid","payload_style":"expanded"}),
    );
    let events = json!([
        event("later", "unknown1", 1, START),
        event("later", "unknown2", 1, START)
    ]);
    ingest(&s, events.clone());
    ingest(&s, events);
    assert_eq!(messages(&s, "event.unmatched_event").len(), 2);
    let unknown = messages(&s, "ingestion.unmatched_customer_ids");
    assert_eq!(unknown.len(), 1);
    assert_eq!(
        unknown[0]["properties"]["external_customer_ids"],
        json!(["later"])
    );
    let c = s.customer("later");
    for _ in 0..2 {
        s.call("PUT", &c, json!({"name":"Now"}), &[], 200);
    }
    assert_eq!(
        messages(&s, "customer.created")[0]["customer"]["name"],
        "Synthetic"
    );
    let edits = messages(&s, "customer.edited");
    assert_eq!(edits.len(), 1);
    assert_eq!(
        edits[0]["properties"]["previous_attributes"]["name"],
        "Synthetic"
    );
    s.cash(&c, "increment", "3");
    assert_eq!(
        messages(&s, "customer.balance_transaction_created").len(),
        1
    );
    let entity = s.post(
        "/account/billing_entities",
        json!({"name":"A","legal_name":"Alpha","address":{"country":"DE","line1":"Street"}}),
    );
    let url = format!("/account/billing_entities/{}", id(&entity));
    s.call("PUT", &url, json!({"name":"B"}), &[], 200);
    s.call("POST", &format!("{url}/archive"), Value::Null, &[], 200);
    for kind in [
        "billing_entity.created",
        "billing_entity.edited",
        "billing_entity.archived",
    ] {
        assert_eq!(messages(&s, kind).len(), 1);
    }
    let item = s.post("/items", json!({"name":"Item"}));
    let draft=s.post("/invoices",json!({"currency":"USD","external_customer_id":"later","invoice_date":"2026-03-01","net_terms":30,
        "line_items":[{"item_id":id(&item),"name":"Seats","quantity":2,"start_date":"2026-03-01","end_date":"2026-04-01","model_type":"unit","unit_config":{"unit_amount":"6"}}]}));
    let url = format!("/invoices/{}", id(&draft));
    s.call("PUT", &url, json!({"metadata":{"batch":"a"}}), &[], 200);
    let edits = messages(&s, "invoice.edited");
    assert_eq!(edits.len(), 1);
    assert_eq!(
        edits[0]["properties"]["previous_attributes"]["metadata"],
        json!({})
    );
    assert_eq!(messages(&s, "invoice.invoice_date_elapsed").len(), 1);
    s.call("POST", &format!("{url}/issue"), Value::Null, &[], 200);
    let issued = messages(&s, "invoice.issued");
    assert_eq!(issued.len(), 1);
    assert_eq!(issued[0]["invoice"]["line_items"][0]["amount"], "12.00");
    assert!(
        messages(&s, "invoice.issued_summary")[0]["invoice"]
            .get("line_items")
            .is_none()
    );
}

#[test]
fn fixed_and_discounted_usage_reset_separately_from_partial_policy() {
    let s = preview();
    let item = s.post("/items", json!({"name":"API"}));
    let m=s.post("/metrics",json!({"name":"Calls","item_id":id(&item),"description":null,"sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}));
    let plan=s.post("/plans",json!({"name":"Fixed","currency":"USD","prices":[
        {"price":{"name":"Seats","cadence":"monthly","item_id":id(&item),"model_type":"unit","unit_config":{"unit_amount":"40"},"fixed_price_quantity":1,"billed_in_advance":true}},
        {"price":{"name":"Calls","cadence":"monthly","item_id":id(&item),"model_type":"unit","billable_metric_id":id(&m),"unit_config":{"unit_amount":"1"}}}],
        "adjustments":[{"adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.5,"price_type":"usage"}}]}));
    s.customer("a");
    let sub = s.post(
        "/subscriptions",
        json!({"external_customer_id":"a","plan_id":id(&plan),"invoicing_threshold":"20"}),
    );
    let path = local(&sub);
    s.post(
        &path,
        json!({"type":"cost_exceeded","thresholds":[{"value":40},{"value":45}]}),
    );
    s.post(
        &path,
        json!({"type":"spend_exceeded","currency":"USD","thresholds":[{"value":10}]}),
    );
    assert_eq!(
        messages(&s, "subscription.cost_exceeded")[0]["properties"]["evaluated_amount"],
        "40"
    );
    assert!(messages(&s, "subscription.spend_exceeded").is_empty());
    ingest(&s, json!([event("a", "fee", 10, START)]));
    assert_eq!(
        messages(&s, "subscription.cost_exceeded")[1]["properties"]["evaluated_amount"],
        "45"
    );
    assert_eq!(
        messages(&s, "subscription.spend_exceeded")[0]["properties"]["evaluated_amount"],
        "10"
    );
    assert!(messages(&s, "subscription.invoicing_threshold_exceeded").is_empty());
    s.control(json!({"op":"advance","to":END}));
    let costs = messages(&s, "subscription.cost_exceeded");
    assert_eq!(costs.len(), 3);
    assert_eq!(costs[2]["properties"]["evaluated_amount"], "40");
    assert_eq!(costs[2]["properties"]["timeframe_start"], END);
}

#[test]
fn customer_partial_cap_reports_suppression_without_allocating_an_invoice() {
    let s = Server::open(None);
    let (plan, _) = catalog(&s, None);
    s.customer("cap");
    let sub = s.post(
        "/subscriptions",
        json!({"external_customer_id":"cap","plan_id":id(&plan),"invoicing_threshold":"10"}),
    );
    // Seed only the customer's pre-existing partial count on a sibling.
    // The trigger, suppressed decision and event use live production paths.
    s.runtime()
        .transaction(|state| {
            for n in 1..=150 {
                let id = format!("prior_{n:03}");
                state.resources.insert(format!("customer.invoice.{id}"),json!({
                "id":id,"created_at":START,"service_period_start":START,
                "invoice_source":"partial","status":"paid","customer":{"id":sub["customer"]["id"]},
                "subscription":{"id":"sibling"}
            }));
            }
            Ok(())
        })
        .unwrap();
    ingest(&s, json!([event("cap", "cross", 20, START)]));
    s.post("/items", json!({"name":"Unrelated"}));
    tick(&s);
    assert_eq!(s.invoices().len(), 150);
    let fired = messages(&s, "subscription.invoicing_threshold_exceeded");
    assert_eq!(fired.len(), 1);
    assert_eq!(
        fired[0]["properties"],
        json!({"invoice_id":"prior_150","invoicing_threshold":"10","evaluated_amount":"20","threshold_invoice_created":false})
    );
}
