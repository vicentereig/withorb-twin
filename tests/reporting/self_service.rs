//! Access policy belongs to this application fixture. Every callback is a
//! prompt to recheck eligible credits, never an authoritative balance.
use super::*;
use rating::{Amount, decimal};
use runtime::Instant;

#[derive(Debug, PartialEq)]
enum Access {
    Allow,
    Recheck(Instant),
    Block,
}

fn access(get: impl Fn(&str) -> Value, customer: &str, item: &str, now: Instant) -> Access {
    let summary = get(&format!("{customer}/credits/balance?currency=credits"));
    let positive = decimal(&summary["balance"]).unwrap() > Amount::default();
    let mut future = None;
    let base = format!("{customer}/credits?currency=credits&limit=1");
    let mut path = base.clone();
    loop {
        let page = get(&path);
        for b in page["data"].as_array().unwrap() {
            let matches = b["filters"].as_array().unwrap().iter().all(|f| {
                let listed = f["values"].as_array().unwrap().iter().any(|id| id == item);
                f["field"] == "item_id"
                    && match f["operator"].as_str() {
                        Some("includes") => listed,
                        Some("excludes") => !listed,
                        _ => false,
                    }
            });
            let parse = |k: &str| b[k].as_str().map(|t| t.parse::<Instant>().unwrap());
            let effective = parse("effective_date").unwrap_or(now);
            if b["status"] != "active"
                || decimal(&b["balance"]).unwrap() <= Amount::default()
                || !matches
                || parse("expiry_date").is_some_and(|e| e <= now.max(effective))
            {
                continue;
            }
            if effective <= now && positive {
                return Access::Allow;
            }
            if effective > now {
                future = Some(future.map_or(effective, |t: Instant| t.min(effective)));
            }
        }
        let Some(cursor) = page["pagination_metadata"]["next_cursor"].as_str() else {
            break;
        };
        path = format!("{base}&cursor={cursor}");
    }
    future.map_or(Access::Block, Access::Recheck)
}

#[test]
fn signed_delayed_depletion_after_purchase_rechecks_live_balance() {
    let c = control::Client::start(
        None,
        json!({"run":"report","account":"synthetic","mode":"test"}),
    );
    let post = |path: &str, body: Value| {
        let r = c.twin.call(
            path,
            common::Options {
                method: "POST",
                body: Some(body),
                ..Default::default()
            },
        );
        assert_eq!(r.status, 201, "{path} {r:?}");
        r.body
    };
    let get = |path: &str| {
        let r = c.twin.get(path);
        assert_eq!(r.status, 200);
        r.body
    };
    let customer = post(
        "/customers",
        json!({"name":"A","email":"a@example.invalid"}),
    );
    let path = format!("/customers/{}", id(&customer));
    let ledger = format!("{path}/credits/ledger_entry");
    let now = "2026-03-01T00:00:00Z".parse().unwrap();
    assert_eq!(access(get, &path, "api", now), Access::Block);
    let url = "https://access.invalid/webhook";
    let wire = "customer.credit_balance_depleted";
    let endpoint = post(
        "/webhook_endpoints",
        json!({"url":url,"enabled_event_types":[wire]}),
    );
    let recorder = receiver::Recorder::attach(&c, url, [204]);
    post(&ledger, json!({"entry_type":"increment","amount":1}));
    let alerts = format!("/alerts/customer_id/{}", id(&customer));
    let alert = post(
        &alerts,
        json!({"type":"credit_balance_depleted","currency":"credits"}),
    );
    post(
        &alerts,
        json!({"type":"credit_balance_recovered","currency":"credits"}),
    );
    post(&ledger, json!({"entry_type":"decrement","amount":1}));
    assert_eq!(access(get, &path, "api", now), Access::Block);
    post(&ledger, json!({"entry_type":"increment","amount":7}));
    c.ok(json!({"op":"drain","limit":1000}));
    let capture = recorder
        .next()
        .checked(endpoint["secret"].as_str().unwrap());
    assert_eq!(
        capture["properties"]["alert_configuration"]["id"],
        alert["id"]
    );
    assert_eq!(capture["type"], wire);
    let resource = format!("/customers/{}", id(&capture["customer"]));
    assert_eq!(access(get, &resource, "api", now), Access::Allow);
    recorder.empty();
}

#[test]
fn gated_purchase_scopes_future_grants_and_top_up_cap() {
    let s = Server::open(None);
    let c = s.customer("a");
    let check = || {
        access(
            |path| s.get(path),
            &c,
            "api",
            s.runtime().read(|st| Ok(st.now())).unwrap(),
        )
    };
    s.entry(&c,json!({"entry_type":"increment","amount":2,"filters":[{"field":"item_id","operator":"includes","values":["other"]}]}));
    assert_eq!(check(), Access::Block);
    let settings = json!({"auto_collection":true,"net_terms":0,"require_successful_payment":true});
    let purchase = s.entry(
        &c,
        json!({"entry_type":"increment","amount":100000,"per_unit_cost_basis":"0.0001",
        "currency":"credits","invoice_settings":settings,"expiry_date":"2027-03-01"}),
    );
    let invoice = &purchase["created_invoices"][0];
    assert_eq!(invoice["total"], "10.00");
    assert_eq!(s.balance(&c)["pending_payment_balance"], 100000);
    assert_eq!(check(), Access::Block);
    s.entry(&c,json!({"entry_type":"increment","amount":1,"effective_date":"2026-03-02","expiry_date":"2026-03-03"}));
    assert_eq!(
        check(),
        Access::Recheck("2026-03-02T00:00:00Z".parse().unwrap())
    );
    advance(&s, "2026-03-02T00:00:00Z");
    assert_eq!(check(), Access::Allow);
    advance(&s, "2026-03-03T00:00:00Z");
    assert_eq!(check(), Access::Block);
    assert_eq!(
        ok(
            &s,
            &format!("/invoices/{}/mark_paid", id(invoice)),
            json!({"payment_received_date":"2026-03-03"})
        )["status"],
        "paid"
    );
    assert_eq!(check(), Access::Allow);
    assert_eq!(s.balance(&c)["balance"], 100002);
    let path = format!("{c}/credits/top_ups");
    let top = s.post(
        &path,
        json!({"threshold":"100002","amount":"100000","currency":"credits",
        "per_unit_cost_basis":"0.0001","invoice_settings":settings}),
    );
    assert_eq!(s.balance(&c)["pending_payment_balance"], 100000);
    s.delete(&format!("{path}/{}", id(&top)));
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    assert!(
        s.get("/invoices?status=void")["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["status"] == "void")
    );
}

fn trial(s: &Server) -> (String, String, Value) {
    let c = s.customer("trial");
    let plan = s.post(
        "/plans",
        json!({"name":"Trial","currency":"USD","prices":[]}),
    );
    let sub=s.post("/subscriptions",json!({"external_customer_id":"trial","plan_id":id(&plan),"end_date":"2026-03-31T00:00:00Z"}));
    assert_eq!(sub["end_date"], "2026-03-31T00:00:00Z");
    s.entry(&c,json!({"entry_type":"increment","amount":1000,"expiry_date":"2026-03-31","per_unit_cost_basis":"0"}));
    assert_eq!(s.balance(&c)["balance"], 1000);
    (c, format!("/subscriptions/{}", id(&sub)), plan)
}

// Check the committed producer output independently of delivery retries.
fn endings(s: &Server) -> Vec<String> {
    s.runtime()
        .read(|state| {
            let outbox = serde_json::to_value(state)?;
            let mut kinds = Vec::new();
            for row in outbox["outbox"].as_array().unwrap() {
                if let Some(raw) = row["payload"]["expanded"].as_str() {
                    let body: Value = serde_json::from_str(raw)?;
                    if let Some(kind @ ("subscription.ended" | "subscription.trial_ended")) =
                        body["type"].as_str()
                    {
                        kinds.push(kind.to_owned());
                    }
                }
            }
            Ok(kinds)
        })
        .unwrap()
}

#[test]
fn unused_credit_trial_expires_with_the_subscription() {
    let s = Server::open(None);
    let (c, path, _) = trial(&s);
    advance(&s, "2026-03-30T23:59:59Z");
    assert_eq!(s.get(&path)["status"], "active");
    assert_eq!(s.balance(&c)["balance"], 1000);
    advance(&s, "2026-03-31T00:00:00Z");
    assert_eq!(s.get(&path)["status"], "ended");
    assert_eq!(s.balance(&c)["balance"], 0);
    assert_eq!(endings(&s), ["subscription.ended"]);
    assert_eq!(s.get("/invoices")["data"], json!([]));
}

#[test]
fn trial_depletion_without_a_method_ends_service_and_history_prevents_repeat() {
    let s = Server::open(None);
    let (c, path, plan) = trial(&s);
    advance(&s, "2026-03-02T00:00:00Z");
    s.entry(&c, json!({"entry_type":"decrement","amount":1000}));
    let now = s.runtime().read(|st| Ok(st.now())).unwrap();
    assert_eq!(access(|p| s.get(p), &c, "api", now), Access::Block);
    assert!(s.get(&c)["payment_provider_id"].is_null());
    let cancelled = ok(
        &s,
        &format!("{path}/cancel"),
        json!({"cancel_option":"immediate"}),
    );
    assert_eq!(cancelled["status"], "ended");
    let history = s.get(&format!("{path}/schedule"));
    let used_trial = history["data"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v["plan"]["id"] == plan["id"]);
    assert!(used_trial);
    assert_eq!(s.get("/invoices")["data"], json!([]));
}

#[test]
fn upgrade_preserves_unused_manual_grant_until_original_expiry() {
    let s = Server::configured(
        None,
        json!({"providers":{"stripe":{"methods":{"legacy":{"cus":[{"external_payment_method_id":"card","payment_method_type":"card","default":true}]}}}}}),
    );
    let (c, path, trial) = trial(&s);
    let item = s.post("/items", json!({"name":"Access"}));
    let plan=s.post("/plans",json!({"name":"Pro","currency":"USD","prices":[
        {"price":{"item_id":id(&item),"name":"Monthly","model_type":"unit","unit_config":{"unit_amount":"20"},"cadence":"monthly","fixed_price_quantity":1,"billed_in_advance":true}},
        {"allocation_price":{"amount":"20","currency":"credits","cadence":"monthly","expires_at_end_of_cadence":true}}]}));
    advance(&s, "2026-03-08T00:00:00Z");
    s.entry(&c, json!({"entry_type":"decrement","amount":40}));
    s.call(
        "PUT",
        &c,
        json!({"payment_provider":"stripe_charge","payment_provider_id":"cus"}),
        &[],
        200,
    );
    s.call(
        "POST",
        &format!("{c}/sync_payment_methods_from_gateway"),
        Value::Null,
        &[],
        204,
    );
    let upgraded = ok(
        &s,
        &format!("{path}/schedule_plan_change"),
        json!({"plan_id":id(&plan),"change_option":"immediate","billing_cycle_alignment":"plan_change_date"}),
    );
    assert_eq!(path, format!("/subscriptions/{}", id(&upgraded)));
    assert!(upgraded["end_date"].is_null());
    assert_eq!(upgraded["plan"]["id"], plan["id"]);
    let history = s.get(&format!("{path}/schedule"));
    assert!(
        history["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["plan"]["id"] == trial["id"])
    );
    assert_eq!(s.balance(&c)["balance"], 980);
    assert!(
        s.get("/invoices")["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["total"] == "20.00" && i["subscription"]["id"] == upgraded["id"])
    );
    advance(&s, "2026-03-31T00:00:00Z");
    assert_eq!(s.balance(&c)["balance"], 20);
    assert_eq!(s.get(&path)["status"], "active");
}

#[test]
fn native_trial_ends_without_terminating_subscription() {
    let s = Server::open(None);
    s.customer("native");
    let item = s.post("/items", json!({"name":"Fee"}));
    let plan=s.post("/plans",json!({"name":"Native","currency":"USD","prices":[{"price":{"item_id":id(&item),"name":"Fee","model_type":"unit","unit_config":{"unit_amount":"20"},"cadence":"monthly","fixed_price_quantity":1,"billed_in_advance":true}}]}));
    let sub=s.post("/subscriptions",json!({"plan_id":id(&plan),"external_customer_id":"native","trial_duration_days":7,"auto_issuance":true}));
    let path = format!("/subscriptions/{}", id(&sub));
    assert_eq!(sub["trial_info"]["end_date"], "2026-03-08T00:00:00Z");
    advance(&s, "2026-03-03T00:00:00Z");
    let updated = ok(
        &s,
        &format!("{path}/update_trial"),
        json!({"trial_end_date":"immediate"}),
    );
    assert_eq!(updated["trial_info"]["end_date"], "2026-03-03T00:00:00Z");
    assert_eq!(updated["status"], "active");
    assert_eq!(endings(&s), ["subscription.trial_ended"]);
    // The regular term retains its March 1 anchor. Bill 29/31 of the fee.
    assert!(
        s.get("/invoices")["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["total"] == "18.71" && i["status"] == "issued")
    );
}
