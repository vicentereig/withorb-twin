use super::*;

fn rule(plan: &Value, limit: u32) -> Value {
    json!({
        "type":"spend_exceeded","currency":"USD","thresholds":[{"value":limit}],
        "price_filters":[{"field":"price_id","operator":"includes","values":[id(&plan["prices"][0])]}]
    })
}

fn create(s: &Server, plan: &Value, version: u32, limit: u32) -> Value {
    let mut body = rule(plan, limit);
    body["plan_version"] = json!(version);
    s.post(&format!("/alerts/plan_id/{}", id(plan)), body)
}

fn migrate(s: &Server, plan: &Value, timing: &str) {
    let job = s.post(
        "/migrations",
        json!({
            "plan_id":id(plan),"target_plan_version_number":2,"plan_version_numbers":[1],
            "effective_time":timing,"skip_grace_period":true
        }),
    );
    tick(s);
    assert_eq!(
        s.get(&format!("/migrations/{}", id(&job)))["status"],
        "completed"
    );
}

fn fired(s: &Server) -> Vec<Value> {
    messages(s, "subscription.spend_exceeded")
        .iter()
        .map(|message| {
            let p = &message["properties"];
            json!([
                p["alert_configuration"]["id"],
                p["amount_threshold"],
                p["timeframe_start"]
            ])
        })
        .collect()
}

#[test]
fn direct_and_draft_publication_copy_independent_rules_only_for_unchanged_prices() {
    for (draft, replace) in [(false, false), (true, false), (false, true), (true, true)] {
        let s = preview();
        let (plan, metric) = catalog(&s, None);
        let one = create(&s, &plan, 1, 10);
        let a = subscribe(&s, &plan, "a");
        let path = format!("/plans/{}", id(&plan));
        let price = &plan["prices"][0];
        let mut changes = json!({});
        if replace {
            changes["replace_prices"] = json!([{"replaces_price_id":id(price),"price":{
                "name":"New","item_id":id(&price["item"]),"cadence":"monthly",
                "model_type":"unit","billable_metric_id":metric,"unit_config":{"unit_amount":"2"}
            }}]);
        }
        if draft {
            changes["description"] = json!("next");
            s.call("PUT", &format!("{path}/draft"), changes, &[], 200);
            s.post(
                &format!("{path}/draft/publish"),
                json!({"set_as_default":true}),
            );
        } else {
            changes["version"] = json!(2);
            changes["set_as_default"] = json!(true);
            s.post(&format!("{path}/versions"), changes);
        }
        let b = subscribe(&s, &plan, "b");
        assert_eq!(b["plan"]["version"], 2);
        assert_eq!(list(&s, &a), json!([one]));
        let rules = list(&s, &b);
        if replace {
            assert_eq!(rules, json!([]));
        } else {
            assert_eq!(rules.as_array().unwrap().len(), 1);
            let two = &rules[0];
            assert_ne!(id(two), id(&one));
            assert_eq!(two["plan"]["plan_version"], "2");
            assert_eq!(two["price_filters"], one["price_filters"]);
            assert_eq!(two["thresholds"], one["thresholds"]);
            s.call(
                "PUT",
                &config(two),
                json!({"thresholds":[{"value":20}]}),
                &[],
                200,
            );
            assert_eq!(s.get(&config(&one)), one);
        }
        ingest(
            &s,
            json!([
                event("a", "first", 10, START),
                event("b", "second", 10, START)
            ]),
        );
        assert_eq!(fired(&s), [json!([id(&one), "10", START])]);
        ingest(&s, json!([event("b", "third", 10, START)]));
        if replace {
            assert_eq!(fired(&s).len(), 1);
        } else {
            assert_eq!(
                fired(&s),
                [
                    json!([id(&one), "10", START]),
                    json!([id(&rules[0]), "20", START])
                ]
            );
        }
    }
}

#[test]
fn grouped_copy_uses_the_latest_published_version_and_stops_at_removal() {
    let s = preview();
    let (plan, _) = catalog(&s, None);
    let path = format!("/plans/{}", id(&plan));
    s.post(&format!("{path}/versions"), json!({"version":2}));
    assert_eq!(s.get(&path)["version"], 1);
    let mut body = rule(&plan, 10);
    body["type"] = json!("cost_exceeded");
    body["plan_version"] = json!(2);
    body["grouping_keys"] = json!(["tenant"]);
    let original = s.post(&format!("/alerts/plan_id/{}", id(&plan)), body);
    s.call(
        "PUT",
        &format!("{path}/draft"),
        json!({"description":"third"}),
        &[],
        200,
    );
    s.call(
        "PUT",
        &config(&original),
        json!({"thresholds":[{"value":12}]}),
        &[],
        200,
    );
    s.post(
        &format!("{path}/draft/publish"),
        json!({"set_as_default":true}),
    );
    let a = subscribe(&s, &plan, "a");
    let copied = list(&s, &a);
    assert_eq!(copied.as_array().unwrap().len(), 1);
    assert_eq!(copied[0]["plan"]["plan_version"], "3");
    assert_eq!(copied[0]["thresholds"][0]["value"], 12);
    s.post(
        &format!("{path}/versions"),
        json!({
            "version":4,"set_as_default":true,"remove_prices":[{"price_id":id(&plan["prices"][0])}]
        }),
    );
    let b = subscribe(&s, &plan, "b");
    assert_eq!(list(&s, &b), json!([]));
    ingest(&s, json!([event("a", "group", 12, START)]));
    let notices = messages(&s, "subscription.grouped_cost_exceeded");
    assert_eq!(notices.len(), 1);
    assert_eq!(
        notices[0]["properties"]["alert_configuration"]["id"],
        copied[0]["id"]
    );
}

#[test]
fn scheduled_migration_uses_the_version_of_each_open_window() {
    let s = preview();
    let (plan, _) = catalog(&s, None);
    let a = subscribe(&s, &plan, "a");
    s.post(
        &format!("/plans/{}/versions", id(&plan)),
        json!({"version":2}),
    );
    // Both rules postdate publication and have independent histories.
    let one = create(&s, &plan, 1, 10);
    let two = create(&s, &plan, 2, 20);
    migrate(&s, &plan, "end_of_invoice");
    assert_eq!(list(&s, &a), json!([one]));
    s.control(json!({"op":"advance","to":END}));
    assert_eq!(list(&s, &a), json!([two]));
    ingest(&s, json!([event("a", "new", 10, END)]));
    assert!(fired(&s).is_empty());
    ingest(&s, json!([event("a", "late", 10, "2026-03-31T23:59:59Z")]));
    ingest(&s, json!([event("a", "more", 10, END)]));
    assert_eq!(
        fired(&s),
        [json!([id(&one), "10", START]), json!([id(&two), "20", END])]
    );
}

#[test]
fn copied_rule_preserves_instance_exclusions_and_crossings_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("alerts.sqlite");
    let open = || Server::configured(Some(&db), json!({"flags":{"spend_alerts":true}}));
    let s = open();
    let (plan, _) = catalog(&s, None);
    let one = create(&s, &plan, 1, 10);
    let a = subscribe(&s, &plan, "a");
    let b = subscribe(&s, &plan, "b");
    s.post(
        &format!("/plans/{}/versions", id(&plan)),
        json!({"version":2}),
    );
    // Change the instance state after publication, before the effective cut.
    s.call(
        "POST",
        &format!("{}/disable?subscription_id={}", config(&one), id(&b)),
        Value::Null,
        &[],
        200,
    );
    let custom = s.post(&local(&b), rule(&plan, 15));
    ingest(
        &s,
        json!([
            event("a", "first", 10, START),
            event("b", "second", 10, START)
        ]),
    );
    s.control(json!({"op":"advance","to":"2026-03-02T00:00:00Z"}));
    migrate(&s, &plan, "immediately");
    drop(s);
    let s = open();
    let two = list(&s, &a)[0].clone();
    assert_eq!(two["plan"]["plan_version"], "2");
    assert_eq!(list(&s, &a), json!([two]));
    let mut disabled = two.clone();
    disabled["enabled"] = json!(false);
    let rules = list(&s, &b);
    let rules = rules.as_array().unwrap();
    assert!(rules.len() == 2 && rules.contains(&disabled) && rules.contains(&custom));
    ingest(&s, json!([event("b", "third", 5, "2026-03-02T00:00:00Z")]));
    assert_eq!(
        fired(&s),
        [
            json!([id(&one), "10", START]),
            json!([id(&custom), "15", START])
        ]
    );
    s.call(
        "POST",
        &format!("{}/enable?subscription_id={}", config(&two), id(&b)),
        Value::Null,
        &[],
        200,
    );
    tick(&s);
    let notices = fired(&s);
    assert_eq!(notices.len(), 3);
    assert_eq!(notices[2], json!([id(&two), "10", START]));
}

#[test]
fn active_version_inheritance_rejects_toggling_an_unrelated_instance() {
    let s = Server::open(None);
    let (plan, metric) = catalog(&s, None);
    let previous = subscribe(&s, &plan, "old");
    s.post(
        &format!("/plans/{}/versions", id(&plan)),
        json!({"version":2,"set_as_default":true}),
    );
    let existing = subscribe(&s, &plan, "existing");
    let alert = s.post(&format!("/alerts/plan_id/{}",id(&plan)),
        json!({"type":"usage_exceeded","metric_id":metric,"thresholds":[{"value":10},{"value":20}]}));
    assert_eq!(alert["plan"]["plan_version"], "2");
    let new = subscribe(&s, &plan, "new");
    let disabled = |sub: &Value| format!("{}/disable?subscription_id={}", config(&alert), id(sub));
    let rejected = s.call("POST", &disabled(&previous), Value::Null, &[], 400);
    assert_eq!(rejected.body, invalid_alert());
    assert_eq!(list(&s, &previous), json!([]));
    assert_eq!(list(&s, &existing), json!([alert]));
    assert_eq!(list(&s, &new), json!([alert]));
    let off = s.call("POST", &disabled(&existing), Value::Null, &[], 200);
    assert_eq!(off.body["enabled"], false);
    assert_eq!(list(&s, &existing), json!([off.body]));
    assert_eq!(list(&s, &new), json!([alert]));
    assert_eq!(s.get(&config(&alert)), alert);
    ingest(
        &s,
        json!([
            event("old", "old", 21, START),
            event("existing", "existing", 21, START),
            event("new", "new", 21, START)
        ]),
    );
    let fired = messages(&s, "subscription.usage_exceeded");
    assert_eq!(fired.len(), 1);
    assert_eq!(fired[0]["subscription"]["id"], id(&new));
    assert_eq!(fired[0]["properties"]["quantity_threshold"], 20);
}
