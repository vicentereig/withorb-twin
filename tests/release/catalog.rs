//! Synthetic catalog and subscription evidence through the loopback service.
use super::*;
use common::Options;
use control::Client;

const APRIL: &str = "2026-04-01T00:00:00Z";
const MAY: &str = "2026-05-01T00:00:00Z";

struct Catalog {
    client: Client,
    at: &'static str,
    trace: Vec<Value>,
}

fn run(name: &'static str, scenario: fn(&mut Catalog)) {
    let client = Client::launch(
        None,
        json!({"run":name,"account":"synthetic","mode":"test"}),
    );
    let ready = client.ok(json!({"op":"initialize","revision":"synthetic-1"}));
    assert_eq!(ready["fingerprint"], common::DEFAULT);
    let mut s = Catalog {
        client,
        at: START,
        trace: vec![],
    };
    s.client.ok(json!({"op":"checkpoint","label":"clean"}));
    scenario(&mut s);
    let first = std::mem::take(&mut s.trace);
    s.client.ok(json!({"op":"restore","label":"clean"}));
    s.at = START;
    scenario(&mut s);
    audit::compare(name, &first, &s.trace).unwrap();
    audit::finish(name, &first).unwrap();
}

// Resolve only the request sent, preferring literals to parameters (e.g. /subscriptions/summary).
fn operation(method: &str, path: &str) -> &'static str {
    let path = path.split('?').next().unwrap();
    let method = method.to_ascii_lowercase();
    let mut matches: Vec<_> = API["paths"]
        .as_object()
        .unwrap()
        .iter()
        .filter_map(|(template, methods)| {
            let op = methods.get(&method)?["operationId"].as_str()?;
            let mut segments = path.split('/');
            let mut rank = Vec::new();
            for part in template.split('/') {
                let actual = segments.next()?;
                let parameter = part.starts_with('{');
                if !parameter && actual != part {
                    return None;
                }
                rank.push(parameter);
            }
            segments.next().is_none().then_some((rank, op))
        })
        .collect();
    matches.sort_unstable();
    let (rank, op) = matches.first().expect("unmapped request");
    assert!(
        matches.get(1).is_none_or(|(next, _)| next != rank),
        "ambiguous request"
    );
    op
}

impl Catalog {
    fn call(&mut self, method: &str, path: &str, body: Value, status: u16) -> Value {
        let reply = self.client.twin.call(
            path,
            Options {
                method,
                body: (!body.is_null()).then_some(body),
                ..Default::default()
            },
        );
        let op = operation(method, path);
        assert_eq!(reply.status, status, "{op} at {}", self.at);
        let claim = (200..300).contains(&reply.status).then_some("HTTP");
        let replay = reply.headers.contains_key("idempotent-replayed");
        self.trace.push(super::step(
            op,
            self.at,
            &json!([reply.status, reply.body, replay]),
            claim,
        ));
        reply.body
    }
    fn get(&mut self, path: &str) -> Value {
        self.call("GET", path, Value::Null, 200)
    }
    fn create(&mut self, path: &str, body: Value) -> Value {
        self.call("POST", path, body, 201)
    }
    fn action(&mut self, path: &str, body: Value) -> Value {
        self.call("POST", path, body, 200)
    }
    fn put(&mut self, path: &str, body: Value) -> Value {
        self.call("PUT", path, body, 200)
    }
    fn advance(&mut self, to: &'static str) {
        let result = self.client.ok(json!({"op":"advance","to":to}));
        self.at = to;
        self.trace.push(super::step("advance", to, &result, None));
    }
    fn item(&mut self) -> Value {
        let item = self.create("/items", json!({"name":"Calls","metadata":{"unit":"call"}}));
        assert_eq!(item["name"], "Calls");
        item
    }
    fn customer(&mut self) -> Value {
        let row = self.create(
            "/customers",
            json!({"name":"Payer","email":"payer@example.invalid",
            "external_customer_id":"payer","timezone":"UTC"}),
        );
        assert_eq!(row["external_customer_id"], "payer");
        row
    }
}

fn id(row: &Value) -> &str {
    row["id"].as_str().unwrap()
}

fn fee(item: &Value, name: &str) -> Value {
    json!({"model_type":"unit","name":name,"item_id":id(item),"cadence":"monthly",
        "unit_config":{"unit_amount":"60"},"fixed_price_quantity":1,"billed_in_advance":true})
}

#[test]
fn dimensional_batch_and_archive() {
    run("catalog_dimensions", |s| {
        let item = s.item();
        let path = format!("/items/{}", id(&item));
        let changed = s.put(&path, json!({"metadata":{"unit":null,"region":"all"}}));
        assert_eq!(changed["metadata"], json!({"region":"all"}));
        assert_eq!(s.get(&path), changed);
        assert_eq!(s.get("/items")["data"], json!([changed]));

        let groups = "/dimensional_price_groups";
        let group = s.create(
            groups,
            json!({"name":"Traffic","dimensions":["region","size"],
            "external_dimensional_price_group_id":"geo","billable_metric_id":"metric_synthetic"}),
        );
        let root = format!("{groups}/{}", id(&group));
        let alias = format!("{groups}/external_dimensional_price_group_id/geo");
        let prices = format!("{root}/prices");
        assert_eq!(s.get(&alias), group);
        let mut batch = json!({"item_id":id(&item),"currency":"USD","cadence":"monthly","model_type":"tiered",
            "tiers":[{"first_unit":0,"last_unit":10},{"first_unit":10,"last_unit":null}],
            "prices":[{"name":"West","dimension_values":["west","s"],"amounts":[0.5,0.1]},
                      {"name":"East","dimension_values":["east","m"],"amounts":[3]}]});
        s.call("POST", &prices, batch.clone(), 400);
        assert_eq!(s.get(&prices)["data"], json!([]));
        batch["prices"][1]["amounts"] = json!([3, 1]);
        let result = s.create(&prices, batch);
        let rows = result["data"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for (price, dimensions, rates) in [
            (&rows[0], ["west", "s"], ["0.5", "0.1"]),
            (&rows[1], ["east", "m"], ["3", "1"]),
        ] {
            let config = &price["dimensional_price_configuration"];
            assert_eq!(config["dimensional_price_group_id"], group["id"]);
            assert_eq!(config["dimension_values"], json!(dimensions));
            for (i, rate) in rates.iter().enumerate() {
                assert_eq!(price["tiered_config"]["tiers"][i]["unit_amount"], *rate);
            }
        }
        let listed = s.get(&prices);
        assert_eq!(listed["data"].as_array().unwrap().len(), 2);
        assert!(
            rows.iter()
                .all(|p| listed["data"].as_array().unwrap().contains(p))
        );
        let renamed = s.put(
            &alias,
            json!({"external_dimensional_price_group_id":"zones"}),
        );
        assert_eq!(renamed["price_count"], 2);
        s.call("GET", &alias, Value::Null, 404);
        let edited = s.put(&root, json!({"metadata":{"type":"traffic"}}));
        assert_eq!(edited["external_dimensional_price_group_id"], "zones");
        assert_eq!(edited["metadata"]["type"], "traffic");
        assert_eq!(s.get(&root), edited);
        assert_eq!(s.get(groups)["data"], json!([edited]));

        let archived = s.action(&format!("{path}/archive"), Value::Null);
        assert_eq!(archived["archived_at"], START);
        assert_eq!(s.get(&root)["price_count"], 0);
        assert_eq!(s.get(&prices)["data"], json!([]));
        assert_eq!(s.get(&format!("{prices}?status=archived")), listed);
    });
}

#[test]
fn plan_versions_by_id_and_alias() {
    run("catalog_versions", |s| {
        let item = s.item();
        let plan = s.create(
            "/plans",
            json!({"name":"Starter","external_plan_id":"starter",
            "currency":"USD","prices":[{"price":fee(&item,"Base")}]}),
        );
        let root = format!("/plans/{}", id(&plan));
        let alias = "/plans/external_plan_id/starter";
        let edited = s.put(alias, json!({"name":"Edited"}));
        assert_eq!(edited["name"], "Edited");
        let updated = s.put(&root, json!({"metadata":{"segment":"small"}}));
        assert_eq!(updated["metadata"]["segment"], "small");
        assert_eq!(s.get(alias), updated);
        assert_eq!(s.get("/plans")["data"], json!([updated]));
        let one = s.get(&format!("{root}/versions/1"));
        assert_eq!(one["prices"], plan["prices"]);

        // Both address forms share the same draft and immutable version history.
        for (base, other, version) in [(root.as_str(), alias, 2), (alias, root.as_str(), 4)] {
            let version_path = format!("{base}/versions");
            let added = s.create(
                &version_path,
                json!({"version":version,
                "add_prices":[{"price":fee(&item,"Extra")}]}),
            );
            assert_eq!(added["version"], version);
            assert_eq!(added["prices"].as_array().unwrap().len(), 2);
            assert_eq!(s.get(&format!("{other}/versions/{version}")), added);
            let draft = format!("{base}/draft");
            let saved = s.put(&draft, json!({"description":"discard me"}));
            assert_eq!(saved["base_version"], version);
            assert_eq!(s.get(&format!("{other}/draft")), saved);
            assert_eq!(s.call("DELETE", &draft, Value::Null, 204), Value::Null);
            assert_eq!(s.get(other)["has_draft"], false);
            s.call("GET", &draft, Value::Null, 404);

            let reduced = s.put(
                &draft,
                json!({"remove_prices":[{"price_id":added["prices"][1]["id"]}]}),
            );
            assert_eq!(reduced["prices"], one["prices"]);
            let published = s.create(&format!("{draft}/publish"), Value::Null);
            assert_eq!(published["prices"], reduced["prices"]);
            assert_eq!(published["version"], version + 1);
            assert_eq!(s.get(other)["version"], version - 1);
            let promoted = s.action(
                &format!("{base}/set_default_version"),
                json!({"version":version+1}),
            );
            assert_eq!(promoted["version"], version + 1);
            assert_eq!(s.get(other), promoted);
            assert_eq!(s.get(&format!("{version_path}/{version}")), added);
        }
        assert_eq!(s.get(&format!("{alias}/versions/1")), one);
    });
}

#[test]
fn tiered_preview_does_not_change_live_usage() {
    run("catalog_rating", |s| {
        let customer = s.customer();
        let item = s.item();
        let metric = s.create(
            "/metrics",
            json!({"name":"Calls","item_id":id(&item),"description":null,
            "sql":"SELECT SUM(units) FROM events WHERE event_name = 'call'"}),
        );
        assert_eq!(metric["status"], "active");
        let tier = json!({"name":"Traffic","item_id":id(&item),"billable_metric_id":id(&metric),
            "currency":"USD","cadence":"monthly","model_type":"tiered","tiered_config":{"tiers":[
                {"first_unit":0,"last_unit":10,"unit_amount":"0.50"},
                {"first_unit":10,"last_unit":null,"unit_amount":"0.10"}]}});
        let mut def = tier.clone();
        def["external_price_id"] = json!("traffic/calls");
        let stored = s.create("/prices", def);
        let path = format!("/prices/{}", id(&stored));
        let alias = "/prices/external_price_id/traffic%2Fcalls";
        assert_eq!(s.get(alias), stored);
        let tagged = s.put(alias, json!({"metadata":{"owner":"sales","draft":"yes"}}));
        assert_eq!(tagged["metadata"]["draft"], "yes");
        let updated = s.put(&path, json!({"metadata":{"draft":null}}));
        assert_eq!(updated["metadata"], json!({"owner":"sales"}));
        assert_eq!(updated["tiered_config"], stored["tiered_config"]);
        assert_eq!(s.get(&path), updated);
        assert_eq!(s.get("/prices")["data"], json!([updated]));

        let ingest = s.action(
            "/ingest",
            json!({"events":[{"event_name":"call","external_customer_id":"payer",
            "timestamp":START,"properties":{"units":11},"idempotency_key":"live"}]}),
        );
        assert_eq!(ingest["validation_failed"], json!([]));
        s.advance("2026-03-02T00:00:00Z");
        let scope =
            json!({"customer_id":id(&customer),"timeframe_start":START,"timeframe_end":s.at});
        let evaluate = format!("{path}/evaluate");
        let live = s.action(&evaluate, scope.clone());
        assert_eq!(
            live["data"],
            json!([{"grouping_values":[],"quantity":11,"amount":"5.10"}])
        );
        let mut batch = scope.clone();
        batch["price_evaluations"] = json!([{"external_price_id":"traffic/calls"},{"price":tier}]);
        let rated = s.action("/prices/evaluate", batch);
        assert_eq!(rated["data"].as_array().unwrap().len(), 2);
        assert_eq!(rated["data"][0]["price_id"], stored["id"]);
        assert_eq!(rated["data"][1]["inline_price_index"], 1);
        for result in rated["data"].as_array().unwrap() {
            assert_eq!(result["price_groups"], live["data"]);
        }
        let mut preview = scope.clone();
        preview["price_evaluations"] = json!([{"price":tier}]);
        preview["events"] =
            json!([{"event_name":"call","timestamp":START,"properties":{"units":10}}]);
        let result = s.action("/prices/evaluate_preview_events", preview);
        assert_eq!(result["data"].as_array().unwrap().len(), 1);
        assert_eq!(result["data"][0]["inline_price_index"], 0);
        assert_eq!(
            result["data"][0]["price_groups"],
            json!([{"grouping_values":[],"quantity":10,"amount":"5.00"}])
        );
        assert_eq!(s.action(&evaluate, scope), live);
    });
}

#[test]
fn unscheduling_restores_renewal_terms() {
    run("catalog_terms", |s| {
        let customer = s.customer();
        let item = s.item();
        let [base, upgrade] = ["Base", "Upgrade"].map(|name| {
            s.create(
                "/plans",
                json!({"name":name,"currency":"USD","prices":[{"price":fee(&item,name)}]}),
            )
        });
        let sub = s.create(
            "/subscriptions",
            json!({"external_customer_id":"payer","plan_id":id(&base)}),
        );
        assert_eq!(sub["plan"]["id"], base["id"]);
        let root = format!("/subscriptions/{}", id(&sub));
        let edited = s.put(&root, json!({"net_terms":15,"metadata":{"team":"support"}}));
        assert_eq!(edited["net_terms"], 15);
        assert_eq!(s.get(&root)["metadata"], json!({"team":"support"}));
        assert_eq!(s.get("/subscriptions")["data"], json!([edited]));
        let summary = s.get("/subscriptions/summary?status[]=active&external_customer_id[]=payer");
        assert_eq!(summary["data"].as_array().unwrap().len(), 1);
        let row = &summary["data"][0];
        assert_eq!(row["id"], sub["id"]);
        assert_eq!(row["plan"]["id"], base["id"]);
        assert_eq!(row["customer"]["id"], customer["id"]);
        assert!(row.get("price_intervals").is_none());

        let schedule = format!("{root}/schedule");
        let before = s.get(&schedule);
        let changed = s.action(
            &format!("{root}/schedule_plan_change"),
            json!({"plan_id":id(&upgrade),"change_option":"end_of_subscription_term"}),
        );
        assert_eq!(changed["price_intervals"][1]["start_date"], APRIL);
        let pending = s.get(&schedule);
        assert_eq!(pending["data"].as_array().unwrap().len(), 2);
        assert!(
            pending["data"]
                .as_array()
                .unwrap()
                .iter()
                .any(|entry| entry["plan"]["id"] == upgrade["id"] && entry["start_date"] == APRIL)
        );
        let cancelled = s.action(
            &format!("{root}/cancel"),
            json!({"cancel_option":"requested_date","cancellation_date":MAY}),
        );
        assert_eq!(cancelled["end_date"], MAY);
        let retained = s.action(
            &format!("{root}/unschedule_pending_plan_changes"),
            Value::Null,
        );
        assert_eq!(retained["end_date"], MAY);
        assert_eq!(retained["price_intervals"].as_array().unwrap().len(), 1);
        assert_eq!(retained["price_intervals"][0]["end_date"], MAY);
        let restored = s.action(&format!("{root}/unschedule_cancellation"), Value::Null);
        assert!(restored["end_date"].is_null());
        assert_eq!(s.get(&schedule), before);

        let price = &base["prices"][0]["id"];
        let queued = s.action(
            &format!("{root}/update_fixed_fee_quantity"),
            json!({"price_id":price,"quantity":9,"change_option":"upcoming_invoice"}),
        );
        assert_eq!(
            queued["fixed_fee_quantity_schedule"][1]["start_date"],
            APRIL
        );
        assert_eq!(queued["fixed_fee_quantity_schedule"][1]["quantity"], 9);
        let cleared = s.action(
            &format!("{root}/unschedule_fixed_fee_quantity_updates"),
            json!({"price_id":price}),
        );
        assert_eq!(
            cleared["fixed_fee_quantity_schedule"],
            sub["fixed_fee_quantity_schedule"]
        );
        let revised = s.action(
            &format!("{root}/price_intervals"),
            json!({"edit":[{"price_interval_id":cleared["price_intervals"][0]["id"],
                "fixed_fee_quantity_transitions":[{"effective_date":"2026-04-01","quantity":2}]}]}),
        );
        assert_eq!(revised["fixed_fee_quantity_schedule"][1]["quantity"], 2);
        s.advance(MAY);
        let current = s.get(&root);
        assert_eq!(current["status"], "active");
        assert_eq!(current["plan"]["id"], base["id"]);
        assert_eq!(
            current["fixed_fee_quantity_schedule"],
            revised["fixed_fee_quantity_schedule"]
        );
        // A fixed advance renewal waits one second for edits at the boundary.
        let prior = s.get("/invoices");
        assert_eq!(prior["data"].as_array().unwrap().len(), 2);
        s.advance("2026-05-01T00:00:01Z");
        let bills = s.get("/invoices");
        let rows = bills["data"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        for (bill, start, qty, total) in [
            (&rows[2], START, 1, "60.00"),
            (&rows[1], APRIL, 2, "120.00"),
            (&rows[0], MAY, 2, "120.00"),
        ] {
            assert_eq!(bill["status"], "issued");
            assert_eq!(bill["service_period_start"], start);
            assert_eq!(bill["currency"], "USD");
            assert_eq!(bill["total"], total);
            assert_eq!(bill["line_items"].as_array().unwrap().len(), 1);
            let line = &bill["line_items"][0];
            assert_eq!(line["quantity"], qty);
            assert_eq!(line["price"]["id"], *price);
        }
    });
}

#[test]
fn trial_extension_and_manual_phase() {
    run("catalog_phases", |s| {
        s.customer();
        let item = s.item();
        let usage = json!({"model_type":"unit","name":"Calls","item_id":id(&item),"cadence":"monthly",
            "unit_config":{"unit_amount":"1"},"billable_metric_id":"metric_synthetic"});
        let mut late = fee(&item, "Standard");
        late["unit_config"]["unit_amount"] = json!("31");
        let plan = s.create("/plans",json!({"name":"Ramp","currency":"USD",
            "plan_phases":[{"order":1,"duration":2,"duration_unit":"monthly"},{"order":2,"duration":null}],
            "prices":[{"price":usage,"plan_phase_order":1},{"price":late,"plan_phase_order":2}]}));
        let sub = s.create(
            "/subscriptions",
            json!({"external_customer_id":"payer","plan_id":id(&plan),"trial_duration_days":3}),
        );
        assert_eq!(sub["trial_info"]["end_date"], "2026-03-04T00:00:00Z");
        let root = format!("/subscriptions/{}", id(&sub));
        let end = "2026-03-06T00:00:00Z";
        let extended = s.action(
            &format!("{root}/update_trial"),
            json!({"trial_end_date":end,"shift":false}),
        );
        assert_eq!(extended["trial_info"]["end_date"], end);
        assert_eq!(extended["price_intervals"][0]["end_date"], end);
        assert_eq!(extended["price_intervals"][1]["start_date"], end);
        s.advance("2026-03-06T09:00:00Z");
        assert_eq!(s.get(&root)["active_plan_phase_order"], 1);
        let triggered = s.action(&format!("{root}/trigger_phase"), json!({}));
        assert_eq!(triggered["active_plan_phase_order"], 2);
        let live: Vec<_> = triggered["price_intervals"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|p| p["current_billing_period_start_date"].is_string())
            .collect();
        assert_eq!(live.len(), 1);
        assert_eq!(live[0]["price"]["id"], plan["prices"][1]["id"]);
        assert_eq!(live[0]["start_date"], end);
        s.call("POST", &format!("{root}/trigger_phase"), json!({}), 400);
        assert_eq!(s.get(&root), triggered);
        let bills = s.get("/invoices");
        let charges: Vec<_> = bills["data"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|b| b["total"] != "0.00")
            .collect();
        assert_eq!(charges.len(), 1);
        assert_eq!(
            charges[0]["line_items"][0]["price"]["id"],
            plan["prices"][1]["id"]
        );
        // The new phase covers 26 of March's 31 days at $31/month.
        assert_eq!(charges[0]["currency"], "USD");
        assert_eq!(charges[0]["total"], "26.00");
    });
}
