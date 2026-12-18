//! Synthetic local observations. Configuration errors and retry behavior are
//! pinned separately from the signed delivery and virtual-clock probes.
use super::*;

#[test]
fn balance_rule_replay_conflict_duplicate_and_soft_delete() {
    let tape = serde_json::from_str(include_str!("../parity/50/drop.json")).unwrap();
    let read = |method: &str, path: &str| json!({"method":method,"target":path,"headers":{},"account":"synthetic"});
    let create = |path: &str, headers: Value, value: f64| {
        json!({"method":"POST","account":"synthetic","target":path,"headers":headers,
            "body":{"type":"credit_balance_dropped","currency":"credits","thresholds":[{"value":value}]}})
    };
    let keyed = |v| {
        create(
            "/alerts/external_customer_id/shared",
            json!({"idempotency-key":"drop"}),
            v,
        )
    };
    let path = "/alerts/{{alert}}";
    let requests = [
        json!({"method":"POST","account":"synthetic","target":"/customers","headers":{},
          "body":{"name":"Synthetic","email":"a@example.invalid","currency":"USD","external_customer_id":"shared"}}),
        keyed(10.25),
        keyed(10.25),
        keyed(10.26),
        read("GET",path),
        create("/alerts/customer_id/{{customer}}",json!({}),10.25),
        read("GET","/alerts?customer_id={{customer}}"),
        read("DELETE",path),
        read("GET",path),
        read("GET","/alerts?external_customer_id=shared"),
    ].map(|req| (0,req));
    let r = strict::replay("ALERTS-06", &tape, &requests).unwrap();
    assert_eq!(r[2]["headers"]["idempotent-replayed"], "true");
    assert_eq!(r[3]["status"], 409);
    assert_eq!(r[4]["body"], r[1]["body"]);
    assert_eq!(r[5]["status"], 400);
    assert_eq!(r[6]["body"]["data"], json!([r[1]["body"]]));
    assert_eq!(r[7]["status"], 204);
    assert_eq!(r[8]["status"], 404);
    assert_eq!(r[9]["body"]["data"], json!([]));
}

#[test]
fn grouped_editor_override_clear_restores_defaults_and_rejection_is_atomic() {
    let s = preview();
    let (plan, _) = catalog(&s, None);
    let sub = subscribe(&s, &plan, "team");
    let overrides = json!([
        {"group_values":["raised"],"thresholds":[{"value":40}]},
        {"group_values":["silent"],"thresholds":[]}
    ]);
    let rule = s.post(
        &local(&sub),
        json!({"type":"cost_exceeded","currency":"USD",
        "grouping_keys":["editor"],"thresholds":[{"value":25}],"threshold_overrides":overrides}),
    );
    let path = config(&rule);
    assert_eq!(s.get(&path), rule);
    let kind = "subscription.grouped_cost_exceeded";
    ingest(
        &s,
        json!([
            event("team", "silent", 55, START),
            event("team", "raised", 40, START),
            event("team", "usual", 25, START)
        ]),
    );
    let first = messages(&s, kind);
    assert_eq!(first.len(), 1);
    let props = &first[0]["properties"];
    assert_eq!(props["grouping_keys"], json!(["editor"]));
    assert_eq!(
        props["alert_configuration"]["threshold_overrides"][0]["thresholds"][0]["value"],
        "40"
    );
    assert_eq!(
        props["groups"],
        json!([
            {"group_values":["raised"],"amount_threshold":"40","evaluated_amount":"40"},
            {"group_values":["usual"],"amount_threshold":"25","evaluated_amount":"25"}
        ])
    );
    // A malformed override must not partially lower the default.
    let bad = s.call(
        "PUT",
        &path,
        json!({"thresholds":[{"value":1}],"threshold_overrides":[
            {"group_values":["raised","extra"],"thresholds":[]}
        ]}),
        &[],
        400,
    );
    assert_eq!(bad.body, invalid_alert());
    assert_eq!(s.get(&path), rule);
    assert_eq!(messages(&s, kind), first);
    let keep = s.call("PUT", &path, json!({"thresholds":[{"value":25}]}), &[], 200);
    assert_eq!(keep.body, rule);
    assert_eq!(s.get(&path), rule);
    let cleared = s.call(
        "PUT",
        &path,
        json!({"thresholds":[{"value":25}],"threshold_overrides":[]}),
        &[],
        200,
    );
    assert_eq!(s.get(&path), cleared.body);
    assert_eq!(cleared.body["threshold_overrides"], json!([]));
    s.control(json!({"op":"advance","to":END}));
    let mut again = event("team", "fresh", 25, END);
    again["properties"]["editor"] = json!("silent");
    ingest(&s, json!([again]));
    let april: Vec<_> = messages(&s, kind)
        .into_iter()
        .filter(|e| e["properties"]["timeframe_start"] == END)
        .collect();
    assert_eq!(april.len(), 1);
    assert_eq!(
        april[0]["properties"]["groups"],
        json!([
            {"group_values":["silent"],"amount_threshold":"25","evaluated_amount":"25"}
        ])
    );
}

// Twin-only probe. Both override patterns match. Hosting precedence is unknown.
#[test]
fn overlapping_subset_rules_use_first_match_locally() {
    let s = preview();
    let (plan, _) = catalog(&s, None);
    let sub = subscribe(&s, &plan, "team");
    let broad = json!({"group_keys":["tenant"],"group_values":["alpha"],"thresholds":[]});
    let exact = json!({"group_values":["alpha","seat"],"thresholds":[{"value":5}]});
    let rule = s.post(&local(&sub),json!({"type":"cost_exceeded","currency":"USD",
        "grouping_keys":["tenant","editor"],"thresholds":[{"value":25}],"threshold_overrides":[broad,exact]}));
    ingest(&s, json!([event("team", "seat", 5, START)]));
    let kind = "subscription.grouped_cost_exceeded";
    assert!(messages(&s, kind).is_empty());
    let path = config(&rule);
    let updated = s.call(
        "PUT",
        &path,
        json!({"thresholds":[{"value":25}],"threshold_overrides":[exact,broad]}),
        &[],
        200,
    );
    assert_eq!(s.get(&path), updated.body);
    let notices = messages(&s, kind);
    assert_eq!(notices.len(), 1);
    assert_eq!(
        notices[0]["properties"]["groups"],
        json!([
            {"group_values":["alpha","seat"],"amount_threshold":"5","evaluated_amount":"5"}
        ])
    );
}

#[test]
fn updating_threshold_bills_one_full_increment_and_replay_cannot_bill_twice() {
    let s = Server::open(None);
    let (plan, _) = catalog(&s, None);
    let sub = subscribe(&s, &plan, "metered");
    let path = format!("/subscriptions/{}", id(&sub));
    let before = s.get(&path);
    let bad = s.call("PUT", &path, json!({"invoicing_threshold":"0"}), &[], 400);
    assert_eq!(
        bad.body["validation_errors"],
        json!(["Invalid or missing invoicing_threshold"])
    );
    assert_eq!(s.get(&path), before);
    let update = s.call("PUT", &path, json!({"invoicing_threshold":"10"}), &[], 200);
    assert_eq!(update.body["invoicing_threshold"], "10");
    assert_eq!(s.get(&path), update.body);
    let kind = "subscription.invoicing_threshold_exceeded";
    assert!(messages(&s, kind).is_empty());
    assert_eq!(s.get("/invoices")["data"], json!([]));
    let submit = || {
        s.call(
            "POST",
            "/ingest",
            json!({"events":[event("metered","double",20,START)]}),
            &[("Idempotency-Key", "batch20")],
            200,
        )
    };
    let first = submit();
    assert_eq!(first.body["validation_failed"], json!([]));
    let fired = messages(&s, kind);
    assert_eq!(fired.len(), 1);
    let p = &fired[0]["properties"];
    assert_eq!(p["invoicing_threshold"], "10");
    assert_eq!(p["evaluated_amount"], "20");
    assert_eq!(p["threshold_invoice_created"], true);
    let invoice = s.get(&format!("/invoices/{}", p["invoice_id"].as_str().unwrap()));
    assert_eq!(invoice["subscription"]["id"], id(&sub));
    assert_eq!(invoice["invoice_source"], "partial");
    assert_eq!(invoice["currency"], "USD");
    assert_eq!(invoice["total"], "20.00");
    assert_eq!(invoice["status"], "issued");
    let retry = submit();
    assert_eq!(retry.body, first.body);
    assert_eq!(retry.headers["idempotent-replayed"], "true");
    tick(&s);
    assert_eq!(messages(&s, kind), fired);
    let invoices = s.get("/invoices");
    assert_eq!(invoices["data"].as_array().unwrap().len(), 1);
    assert_eq!(invoices["data"][0]["id"], p["invoice_id"]);
}

#[test]
fn filtered_spend_and_cost_cross_at_exact_decimal_boundary() {
    let s = preview();
    let (plan, _) = catalog(&s, None);
    let sub = subscribe(&s, &plan, "fractional");
    let path = local(&sub);
    let filtered = json!({"type":"spend_exceeded","currency":"USD","thresholds":[{"value":0.3}],
        "price_filters":[{"field":"price_type","operator":"includes","values":["usage"]}]});
    let spend = s.post(&path, filtered.clone());
    assert_eq!(s.get(&config(&spend)), spend);
    assert_eq!(
        s.call("POST", &path, filtered, &[], 400).body,
        invalid_alert()
    );
    assert_eq!(list(&s, &sub), json!([spend]));
    let cost = s.post(
        &path,
        json!({"type":"cost_exceeded","thresholds":[{"value":0.3}]}),
    );
    let types = [
        ("subscription.spend_exceeded", spend),
        ("subscription.cost_exceeded", cost),
    ];
    let fractional = |key: &str, units: Value| {
        let mut row = event("fractional", key, 0, START);
        row["properties"]["units"] = units;
        ingest(&s, json!([row]));
    };
    fractional("first", json!(0.1));
    for (kind, _) in &types {
        assert!(messages(&s, kind).is_empty());
    }
    fractional("second", json!(0.2));
    for (kind, rule) in types {
        let notices = messages(&s, kind);
        assert_eq!(notices.len(), 1);
        let props = &notices[0]["properties"];
        assert_eq!(props["alert_configuration"]["id"], id(&rule));
        assert_eq!(props["amount_threshold"], "0.3");
        assert_eq!(props["evaluated_amount"], "0.3");
    }
    let draft = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
    assert_eq!(draft["total"], "0.30");
    assert_eq!(s.get("/invoices")["data"], json!([]));
}
