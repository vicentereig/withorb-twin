//! Scoped synthetic MCP requests and independent REST observations on the same twin.
use super::*;

const APRIL: &str = "2026-04-01T00:00:00Z";
const ALIAS: &str = "payer/west+1";

fn id(row: &Value) -> &str {
    row["id"].as_str().expect("resource ID")
}

fn rows(page: &Value) -> &[Value] {
    page["data"].as_array().expect("collection")
}

#[track_caller]
fn only(page: &Value) -> &Value {
    assert_eq!(rows(page).len(), 1);
    &rows(page)[0]
}

struct Session {
    server: tools::Server,
    at: &'static str,
    trace: Vec<Value>,
}

fn run(name: &'static str, scenario: fn(&mut Session)) {
    let mut s = Session {
        server: tools::Server::start(false),
        at: START,
        trace: vec![],
    };
    s.server.control(json!({"op":"checkpoint","label":"clean"}));
    scenario(&mut s);
    let first = std::mem::take(&mut s.trace);
    s.server.control(json!({"op":"restore","label":"clean"}));
    s.at = START;
    scenario(&mut s);
    audit::compare(name, &first, &s.trace).unwrap();
    audit::finish(name, &first).unwrap();
}

impl Session {
    fn scoped(&mut self, key: &str, name: &str, args: Value, status: u16) -> Value {
        let body = self.server.call(key, name, args.clone(), status);
        let claim = (200..300).contains(&status).then_some("MCP");
        self.trace.push(super::step(
            name,
            self.at,
            &json!([key == tools::READ, args, status, body]),
            claim,
        ));
        body
    }

    fn call(&mut self, name: &str, args: Value) -> Value {
        self.scoped(common::KEY, name, args, 200)
    }

    fn create(&mut self, name: &str, args: Value) -> Value {
        self.scoped(common::KEY, name, args, 201)
    }

    fn read(&mut self, name: &str, args: Value) -> Value {
        self.scoped(tools::READ, name, args, 200)
    }

    fn rest(
        &mut self,
        method: &str,
        path: &str,
        body: Value,
        headers: &[(&str, &str)],
        status: u16,
    ) -> Value {
        let reply = self.server.rest(
            path,
            common::Options {
                method,
                headers,
                body: (!body.is_null()).then(|| body.clone()),
                ..Default::default()
            },
        );
        assert_eq!(reply.status, status, "{method} {path}");
        // Resolve only direct HTTP calls. A tool's internal dispatch earns no HTTP claim.
        let verb = method.to_ascii_lowercase();
        let target = path.split('?').next().unwrap();
        let mut matches = API["paths"]
            .as_object()
            .unwrap()
            .iter()
            .filter_map(|(template, methods)| {
                let op = methods.get(&verb)?["operationId"].as_str()?;
                let mut segments = target.split('/');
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
            .collect::<Vec<_>>();
        matches.sort_unstable();
        let (rank, op) = matches.first().expect("unmapped REST request");
        assert!(matches.get(1).is_none_or(|(other, _)| other != rank));
        self.trace.push(super::step(
            op,
            self.at,
            &json!([method, path, body, headers, reply.status, reply.body]),
            (200..300).contains(&reply.status).then_some("HTTP"),
        ));
        reply.body
    }

    fn get(&mut self, path: &str) -> Value {
        self.rest("GET", path, Value::Null, &[], 200)
    }

    fn setup(&mut self, path: &str, body: Value) -> Value {
        self.rest("POST", path, body, &[], 201)
    }

    fn advance(&mut self, to: &'static str) {
        self.server.control(json!({"op":"advance","to":to}));
        self.at = to;
    }

    fn payer(&mut self) -> Value {
        let c = self.create(
            "create_customer",
            json!({"name":"Payer","email":"payer@example.invalid",
            "timezone":"UTC","currency":"USD","external_customer_id":ALIAS}),
        );
        assert_eq!(c["external_customer_id"], ALIAS);
        assert_eq!(c["created_at"], START);
        assert_eq!(self.get(&format!("/customers/{}", id(&c))), c);
        c
    }

    fn item(&mut self) -> Value {
        let item = self.setup("/items", json!({"name":"Calls"}));
        assert_eq!(item["name"], "Calls");
        item
    }

    fn fixed(&mut self, item: &Value, name: &str) -> Value {
        let plan = self.create(
            "create_plan",
            json!({"name":name,"external_plan_id":name,
            "currency":"USD","prices":[{"price":fee(item,name)}]}),
        );
        assert_eq!(plan["version"], 1);
        assert_eq!(plan["prices"][0]["unit_config"]["unit_amount"], "60");
        plan
    }

    fn subscribe(&mut self, plan: &Value) -> Value {
        let sub = self.create(
            "create_subscription",
            json!({"external_customer_id":ALIAS,"plan_id":id(plan)}),
        );
        assert_eq!(sub["plan"]["id"], id(plan));
        assert_eq!(self.get(&format!("/subscriptions/{}", id(&sub))), sub);
        sub
    }
}

fn fee(item: &Value, name: &str) -> Value {
    json!({"model_type":"unit","name":name,"item_id":id(item),"cadence":"monthly",
        "unit_config":{"unit_amount":"60"},"fixed_price_quantity":1,"billed_in_advance":true})
}

#[test]
fn tools_a_balances() {
    run("tools_a_balances", |s| {
        let c = s.payer();
        let customer = id(&c);
        let root = format!("/customers/{customer}");
        let args = json!({"customer_id":customer});
        let edit = json!({"customer_id":customer,"name":"West"});
        s.scoped(tools::READ, "update_customer", edit.clone(), 403);
        assert_eq!(s.get(&root), c);
        let updated = s.call("update_customer", edit);
        assert_eq!(updated["name"], "West");
        assert_eq!(s.get(&root), updated);
        assert_eq!(
            s.read(
                "fetch_customer_external_id",
                json!({"external_customer_id":ALIAS})
            ),
            updated
        );
        assert_eq!(only(&s.read("list_customers", json!({}))), &updated);

        let grant = s.create(
            "create_ledger_entry",
            json!({"customer_id":customer,"entry_type":"increment","amount":6}),
        );
        assert_eq!(grant["starting_balance"], 0);
        assert_eq!(grant["ending_balance"], 6);
        let block = id(&grant["credit_block"]);
        let full = s.call("fetch_credit_block", json!({"block_id":block}));
        assert_eq!(full["balance"], 6);
        assert_eq!(s.get(&format!("/credit_blocks/{block}")), full);
        assert_eq!(only(&s.call("fetch_customer_credits", args.clone())), &full);
        let rule = s.create("create_top_up",json!({"customer_id":customer,"currency":"credits",
            "amount":"10","threshold":"5","per_unit_cost_basis":"0.20",
            "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":false}}));
        assert_eq!(rule["threshold"], "5");
        assert_eq!(only(&s.call("list_top_ups", args.clone())), &rule);
        let rules = format!("{root}/credits/top_ups");
        assert_eq!(only(&s.get(&rules)), &rule);
        assert!(rows(&s.get("/invoices")).is_empty());

        let debit = s.create(
            "create_ledger_entry",
            json!({"customer_id":customer,"entry_type":"decrement","amount":1}),
        );
        assert_eq!(debit["credit_block"], grant["credit_block"]);
        assert_eq!(debit["ending_balance"], 5);
        let ledger = s.call(
            "fetch_customer_credits_ledger",
            json!({"customer_id":customer,"entry_type":"increment"}),
        );
        assert_eq!(
            s.get(&format!("{root}/credits/ledger?entry_type=increment")),
            ledger
        );
        assert_eq!(rows(&ledger).len(), 2);
        let purchase = &rows(&ledger)[0];
        assert_eq!(purchase["amount"], 10);
        let bill = &purchase["created_invoices"][0];
        assert_eq!(bill["total"], "2.00");
        assert_eq!(bill["amount_due"], "2.00");
        let funding = id(&purchase["credit_block"]);
        let linked = s.call("list_credit_block_invoices", json!({"block_id":funding}));
        assert_eq!(s.get(&format!("/credit_blocks/{funding}/invoices")), linked);
        assert_eq!(linked["block"]["status"], "pending_payment");
        assert_eq!(linked["block"]["credit_block_source"], "top_up");
        assert_eq!(linked["invoices"].as_array().unwrap().len(), 1);
        assert_eq!(linked["invoices"][0]["status"], "issued");
        assert_eq!(linked["invoices"][0]["id"], id(bill));
        assert_eq!(id(only(&s.get("/invoices"))), id(bill));
        let balance = format!("{root}/credits/balance");
        assert_eq!(s.get(&balance)["pending_payment_balance"], 10);
        assert_eq!(
            s.scoped(
                common::KEY,
                "delete_top_up",
                json!({"customer_id":customer,"top_up_id":id(&rule)}),
                204
            ),
            Value::Null
        );
        assert!(rows(&s.get(&rules)).is_empty());
        assert!(rows(&s.get("/invoices")).is_empty());
        let voided = s.get("/invoices?status=void");
        assert_eq!(id(only(&voided)), id(bill));
        assert_eq!(only(&voided)["status"], "void");
        let after = s.get(&balance);
        assert_eq!(after["pending_payment_balance"], 0);
        assert_eq!(after["balance"], 5);

        // Fund cash only after the pending invoice is void, so it cannot settle from cash.
        let adjustment = json!({"customer_id":customer,"type":"increment","amount":"3.50","idempotency_key":"cash"});
        let cash = s.call("create_customer_balance_transaction", adjustment.clone());
        assert_eq!(cash["amount"], "3.50");
        assert_eq!(
            s.call("create_customer_balance_transaction", adjustment),
            cash
        );
        let history = s.call("list_balance_transactions", args.clone());
        assert_eq!(only(&history), &cash);
        assert_eq!(s.get(&format!("{root}/balance_transactions")), history);
        let current = s.read("fetch_customer", args);
        assert_eq!(current["balance"], "3.50");
        assert_eq!(s.get(&root), current);
    });
}

#[test]
fn tools_a_rating() {
    run("tools_a_rating", |s| {
        let c = s.payer();
        let item = s.item();
        let metric = s.setup(
            "/metrics",
            json!({"name":"Calls","item_id":id(&item),"description":null,
            "sql":"SELECT SUM(units) FROM events WHERE event_name = 'call'"}),
        );
        assert_eq!(metric["status"], "active");
        let group = s.setup("/dimensional_price_groups",json!({"name":"Traffic by zone",
            "dimensions":["region","size"],"external_dimensional_price_group_id":"geo","billable_metric_id":id(&metric)}));
        let groups = s.call("list_dimensional_price_groups", json!({}));
        assert_eq!(only(&groups), &group);
        assert_eq!(s.get("/dimensional_price_groups"), groups);

        let tier = json!({"name":"Traffic","item_id":id(&item),"billable_metric_id":id(&metric),
            "currency":"USD","cadence":"monthly","model_type":"tiered","tiered_config":{"tiers":[
                {"first_unit":0,"last_unit":10,"unit_amount":"0.50"},
                {"first_unit":10,"last_unit":null,"unit_amount":"0.10"}]}});
        let mut def = tier.clone();
        def["external_price_id"] = json!("traffic/calls");
        let price = s.create("create_price", def);
        assert_eq!(
            s.read(
                "fetch_price_external_id",
                json!({"external_price_id":"traffic/calls"})
            ),
            price
        );
        let price_id = id(&price);
        let path = format!("/prices/{price_id}");
        let tagged = s.call(
            "update_price",
            json!({"price_id":price_id,"metadata":{"unit":"call"}}),
        );
        assert_eq!(tagged["metadata"]["unit"], "call");
        assert_eq!(tagged["tiered_config"], price["tiered_config"]);
        assert_eq!(s.get(&path), tagged);
        assert_eq!(s.read("fetch_price", json!({"price_id":price_id})), tagged);
        assert_eq!(only(&s.read("list_prices", json!({}))), &tagged);

        let plan = s.create(
            "create_plan",
            json!({"name":"Metered","currency":"USD","prices":[{"price":tier}]}),
        );
        let sub = s.subscribe(&plan);
        let accepted = s.rest(
            "POST",
            "/ingest",
            json!({"events":[{"event_name":"call","external_customer_id":ALIAS,
            "timestamp":START,"properties":{"units":11},"idempotency_key":"live"}]}),
            &[],
            200,
        );
        assert_eq!(accepted, json!({"validation_failed":[]}));
        const END: &str = "2026-03-02T00:00:00Z";
        s.advance(END);
        let scope = json!({"customer_id":id(&c),"timeframe_start":START,"timeframe_end":END});
        let mut single = scope.clone();
        single["price_id"] = json!(price_id);
        let live = s.read("evaluate_price", single);
        assert_eq!(
            live["data"],
            json!([{"grouping_values":[],"quantity":11,"amount":"5.10"}])
        );
        let mut batch = scope.clone();
        batch["price_evaluations"] = json!([{"external_price_id":"traffic/calls"},{"price":tier}]);
        let rated = s.read("evaluate_multiple_prices", batch.clone());
        assert_eq!(rows(&rated).len(), 2);
        assert_eq!(rows(&rated)[0]["price_id"], price_id);
        assert_eq!(rows(&rated)[1]["inline_price_index"], 1);
        for result in rows(&rated) {
            assert_eq!(result["price_groups"], live["data"]);
        }
        // Preview the tier boundary and a second event at the exclusive upper bound.
        batch["events"] = json!([{"event_name":"call","timestamp":START,"properties":{"units":10}},
            {"event_name":"call","timestamp":END,"properties":{"units":100}}]);
        let preview = s.read("evaluate_preview_events", batch);
        assert_eq!(rows(&preview).len(), 2);
        for result in rows(&preview) {
            assert_eq!(
                result["price_groups"],
                json!([{"grouping_values":[],"quantity":10,"amount":"5.00"}])
            );
        }
        assert_eq!(
            s.rest("POST", &format!("{path}/evaluate"), scope.clone(), &[], 200),
            live
        );

        let sub_args =
            json!({"subscription_id":id(&sub),"timeframe_start":START,"timeframe_end":END});
        let query = format!("timeframe_start={START}&timeframe_end={END}");
        let root = format!("/subscriptions/{}", id(&sub));
        let usage = s.call("fetch_subscription_usage", sub_args.clone());
        assert_eq!(only(&usage)["usage"][0]["quantity"], 11);
        assert_eq!(s.get(&format!("{root}/usage?{query}")), usage);
        let costs = s.call("fetch_subscription_costs", sub_args);
        assert_eq!(only(&costs)["total"], "5.10");
        assert_eq!(only(&costs)["per_price_costs"][0]["quantity"], 11);
        assert_eq!(
            only(&costs)["per_price_costs"][0]["price_id"],
            plan["prices"][0]["id"]
        );
        assert_eq!(s.get(&format!("{root}/costs?{query}")), costs);
        assert_eq!(s.call("fetch_customer_costs", scope), costs);
        assert_eq!(
            s.get(&format!("/customers/{}/costs?{query}", id(&c))),
            costs
        );
    });
}

#[test]
fn tools_a_versions() {
    run("tools_a_versions", |s| {
        s.payer();
        let item = s.item();
        let plan = s.fixed(&item, "Base");
        let plan_id = id(&plan);
        let path = format!("/plans/{plan_id}");
        let edited = s.call(
            "update_plan",
            json!({"plan_id":plan_id,"metadata":{"region":"west"}}),
        );
        assert_eq!(edited["metadata"]["region"], "west");
        assert_eq!(s.get(&path), edited);
        assert_eq!(
            s.call("fetch_plan_external_id", json!({"external_plan_id":"Base"})),
            edited
        );
        assert_eq!(only(&s.call("list_plans", json!({}))), &edited);
        let sub = s.subscribe(&edited);
        let added = s.create(
            "create_plan_version",
            json!({"plan_id":plan_id,"version":2,
            "add_prices":[{"price":fee(&item,"Support")}]}),
        );
        assert_eq!(added["version"], 2);
        assert_eq!(added["prices"].as_array().unwrap().len(), 2);
        assert_eq!(
            s.call(
                "fetch_plan_version",
                json!({"plan_id":plan_id,"version":"2"})
            ),
            added
        );
        assert_eq!(s.get(&format!("{path}/versions/2")), added);
        let args = json!({"plan_id":plan_id});
        assert_eq!(s.call("fetch_plan", args.clone())["version"], 1);
        let migration = s.setup(
            "/migrations",
            json!({"plan_id":plan_id,"target_plan_version_number":2,
            "effective_time":"end_of_invoice"}),
        );
        assert_eq!(migration["status"], "not_started");
        assert_eq!(only(&s.call("list_migrations", args.clone())), &migration);
        let target = json!({"plan_id":plan_id,"migration_id":id(&migration)});
        assert_eq!(s.call("fetch_migration", target.clone()), migration);
        let cancelled = s.call("cancel_migration", target);
        assert_eq!(cancelled["status"], "canceled");
        assert_eq!(
            s.get(&format!("{path}/migrations/{}", id(&migration))),
            cancelled
        );
        let promoted = s.call(
            "set_default_version",
            json!({"plan_id":plan_id,"version":2}),
        );
        assert_eq!(promoted["version"], 2);
        assert_eq!(promoted["prices"], added["prices"]);
        assert_eq!(s.get(&path), promoted);
        assert_eq!(s.call("fetch_plan", args), promoted);
        // Changing the default must not migrate the existing subscriber.
        s.advance("2026-04-01T00:00:01Z");
        let existing = s.get(&format!("/subscriptions/{}", id(&sub)));
        assert_eq!(existing["plan"]["version"], 1);
        let bills = s.get("/invoices");
        assert_eq!(rows(&bills).len(), 2);
        for bill in rows(&bills) {
            assert_eq!(bill["subscription"]["id"], id(&sub));
            assert_eq!(bill["total"], "60.00");
        }
    });
}

#[test]
fn tools_a_renewal() {
    run("tools_a_renewal", |s| {
        let c = s.payer();
        let item = s.item();
        let base = s.fixed(&item, "Base");
        let upgrade = s.fixed(&item, "Upgrade");
        let sub = s.subscribe(&base);
        let sid = id(&sub);
        let root = format!("/subscriptions/{sid}");
        let args = json!({"subscription_id":sid});
        let edited = s.call(
            "update_subscription",
            json!({"subscription_id":sid,"net_terms":15,"metadata":{"team":"support"}}),
        );
        assert_eq!(edited["net_terms"], 15);
        assert_eq!(edited["metadata"]["team"], "support");
        assert_eq!(edited["customer"]["id"], id(&c));
        assert_eq!(s.get(&root), edited);
        assert_eq!(s.call("fetch_subscription", args.clone()), edited);
        assert_eq!(
            only(&s.call("list_subscriptions", json!({"status":"active"}))),
            &edited
        );

        let schedule = format!("{root}/schedule");
        let before = s.get(&schedule);
        let changed = s.call(
            "schedule_plan_change",
            json!({"subscription_id":sid,
            "plan_id":id(&upgrade),"change_option":"end_of_subscription_term"}),
        );
        assert_eq!(changed["price_intervals"][1]["start_date"], APRIL);
        let pending = s.call("fetch_subscription_schedule", args.clone());
        assert_eq!(s.get(&schedule), pending);
        assert_eq!(rows(&pending).len(), 2);
        assert!(
            rows(&pending)
                .iter()
                .any(|entry| entry["plan"]["id"] == id(&upgrade) && entry["start_date"] == APRIL)
        );
        const MAY: &str = "2026-05-01T00:00:00Z";
        let cancelled = s.call(
            "cancel_subscription",
            json!({"subscription_id":sid,"cancel_option":"requested_date","cancellation_date":MAY}),
        );
        assert_eq!(cancelled["end_date"], MAY);
        assert_eq!(s.get(&root), cancelled);
        let retained = s.call("unschedule_plan_change", args.clone());
        assert_eq!(retained["end_date"], MAY);
        assert_eq!(retained["price_intervals"].as_array().unwrap().len(), 1);
        assert_eq!(retained["price_intervals"][0]["end_date"], MAY);
        assert_eq!(s.get(&root), retained);
        let restored = s.call("unschedule_cancellation", args);
        assert!(restored["end_date"].is_null());
        assert_eq!(s.get(&schedule), before);

        let price = id(&base["prices"][0]);
        let queued = s.call(
            "update_fixed_fee_quantity",
            json!({"subscription_id":sid,"price_id":price,
            "quantity":9,"change_option":"upcoming_invoice"}),
        );
        assert_eq!(
            queued["fixed_fee_quantity_schedule"][1]["start_date"],
            APRIL
        );
        assert_eq!(queued["fixed_fee_quantity_schedule"][1]["quantity"], 9);
        assert_eq!(s.get(&root), queued);
        let cleared = s.call(
            "unschedule_fixed_fee_quantity",
            json!({"subscription_id":sid,"price_id":price}),
        );
        assert_eq!(
            cleared["fixed_fee_quantity_schedule"],
            sub["fixed_fee_quantity_schedule"]
        );
        assert_eq!(s.get(&root), cleared);
        let revised = s.call(
            "add_edit_price_intervals",
            json!({"subscription_id":sid,
            "edit":[{"price_interval_id":id(&cleared["price_intervals"][0]),
                "fixed_fee_quantity_transitions":[{"effective_date":"2026-04-01","quantity":2}]}]}),
        );
        assert_eq!(revised["fixed_fee_quantity_schedule"][1]["quantity"], 2);
        s.advance("2026-05-01T00:00:01Z");
        let current = s.get(&root);
        assert_eq!(current["status"], "active");
        assert_eq!(current["plan"]["id"], id(&base));
        assert_eq!(
            current["fixed_fee_quantity_schedule"],
            revised["fixed_fee_quantity_schedule"]
        );
        let bills = s.get("/invoices");
        assert_eq!(rows(&bills).len(), 3);
        for (bill, (start, quantity, total)) in rows(&bills).iter().rev().zip([
            (START, 1, "60.00"),
            (APRIL, 2, "120.00"),
            (MAY, 2, "120.00"),
        ]) {
            assert_eq!(bill["service_period_start"], start);
            assert_eq!(bill["currency"], "USD");
            assert_eq!(bill["status"], "issued");
            assert_eq!(bill["total"], total);
            assert_eq!(bill["line_items"][0]["quantity"], quantity);
            assert_eq!(bill["line_items"][0]["price"]["id"], price);
        }
    });
}

#[test]
fn tools_a_phases() {
    run("tools_a_phases", |s| {
        s.payer();
        let item = s.item();
        let usage = json!({"model_type":"unit","name":"Calls","item_id":id(&item),"cadence":"monthly",
            "unit_config":{"unit_amount":"1"},"billable_metric_id":"metric_synthetic"});
        let mut late = fee(&item, "Standard");
        late["unit_config"]["unit_amount"] = json!("31");
        let plan = s.create("create_plan",json!({"name":"Ramp","currency":"USD",
            "plan_phases":[{"order":1,"duration":2,"duration_unit":"monthly"},{"order":2,"duration":null}],
            "prices":[{"price":usage,"plan_phase_order":1},{"price":late,"plan_phase_order":2}]}));
        let sub = s.create(
            "create_subscription",
            json!({"external_customer_id":ALIAS,"plan_id":id(&plan),"trial_duration_days":3}),
        );
        assert_eq!(sub["trial_info"]["end_date"], "2026-03-04T00:00:00Z");
        let root = format!("/subscriptions/{}", id(&sub));
        let end = "2026-03-06T00:00:00Z";
        let extended = s.call(
            "update_trial",
            json!({"subscription_id":id(&sub),"trial_end_date":end,"shift":false}),
        );
        assert_eq!(extended["trial_info"]["end_date"], end);
        assert_eq!(extended["price_intervals"][0]["end_date"], end);
        assert_eq!(extended["price_intervals"][1]["start_date"], end);
        assert_eq!(s.get(&root), extended);
        s.advance("2026-03-06T09:00:00Z");
        assert_eq!(s.get(&root)["active_plan_phase_order"], 1);
        let args = json!({"subscription_id":id(&sub)});
        let triggered = s.call("trigger_phase", args.clone());
        assert_eq!(triggered["active_plan_phase_order"], 2);
        s.scoped(common::KEY, "trigger_phase", args, 400);
        assert_eq!(s.get(&root), triggered);
        // The new phase covers 26 days of March at USD 31 per month.
        let bills = s.get("/invoices");
        let charged = rows(&bills)
            .iter()
            .filter(|b| b["total"] != "0.00")
            .collect::<Vec<_>>();
        assert_eq!(charged.len(), 1);
        assert_eq!(
            charged[0]["line_items"][0]["price"]["id"],
            plan["prices"][1]["id"]
        );
        assert_eq!(charged[0]["total"], "26.00");
    });
}

#[test]
fn tools_a_changes() {
    run("tools_a_changes", |s| {
        s.payer();
        let item = s.item();
        let plan = s.fixed(&item, "Base");
        // Staging needs a REST header. The decisions are made through scoped MCP calls.
        let pending = json!({"external_customer_id":ALIAS,"status":"pending"});
        let stage = |s: &mut Session| {
            let draft = s.rest(
                "POST",
                "/subscriptions",
                json!({"external_customer_id":ALIAS,"plan_id":id(&plan)}),
                &[("Create-Pending-Subscription-Change", "true")],
                201,
            );
            let cid = id(&draft["pending_subscription_change"]);
            let listed = s.call("list_subscription_changes", pending.clone());
            assert_eq!(id(only(&listed)), cid);
            assert_eq!(only(&listed)["status"], "pending");
            let args = json!({"subscription_change_id":cid});
            let change = s.call("fetch_subscription_change", args.clone());
            assert_eq!(change["subscription"]["id"], id(&draft));
            assert_eq!(s.get(&format!("/subscription_changes/{cid}")), change);
            assert!(rows(&s.get("/invoices")).is_empty());
            args
        };
        let first = stage(s);
        let cancelled = s.call("cancel_subscription_change", first.clone());
        assert_eq!(cancelled["status"], "cancelled");
        assert_eq!(
            s.get(&format!("/subscription_changes/{}", id(&cancelled))),
            cancelled
        );
        assert!(rows(&s.call("list_subscription_changes", pending.clone())).is_empty());
        let next = stage(s);
        assert_ne!(first, next);
        let mut apply = next;
        apply["idempotency_key"] = json!("commit");
        let applied = s.call("apply_subscription_change", apply.clone());
        assert_eq!(s.call("apply_subscription_change", apply), applied);
        assert_eq!(applied["status"], "applied");
        assert_eq!(
            s.get(&format!("/subscription_changes/{}", id(&applied))),
            applied
        );
        assert!(rows(&s.call("list_subscription_changes", pending)).is_empty());
        let sub = &applied["subscription"];
        let bills = s.get("/invoices");
        assert_eq!(only(&bills)["subscription"]["id"], id(sub));
        assert_eq!(only(&bills)["total"], "60.00");

        let coupon = s.setup(
            "/coupons",
            json!({"redemption_code":"ONCE",
            "discount":{"discount_type":"percentage","percentage_discount":0.25},
            "max_redemptions":1,"duration_in_months":1}),
        );
        assert_eq!(coupon["times_redeemed"], 0);
        let redeemed = s.call(
            "redeem_coupon",
            json!({"subscription_id":id(sub),"coupon_id":id(&coupon),"change_option":"immediate"}),
        );
        assert_eq!(redeemed["redeemed_coupon"]["coupon_id"], id(&coupon));
        assert_eq!(redeemed["redeemed_coupon"]["end_date"], APRIL);
        assert_eq!(
            s.get(&format!("/coupons/{}", id(&coupon)))["times_redeemed"],
            1
        );
        let root = format!("/subscriptions/{}", id(sub));
        assert_eq!(s.get(&root), redeemed);
        s.advance("2026-03-22T00:00:00Z");
        let increase = s.call(
            "update_fixed_fee_quantity",
            json!({"subscription_id":id(sub),
            "price_id":id(&sub["price_intervals"][0]["price"]),"quantity":2}),
        );
        assert_eq!(s.get(&root), increase);
        let after = s.get("/invoices");
        assert_eq!(rows(&after).len(), 2);
        let extra = &rows(&after)[0];
        assert_eq!(extra["subscription"]["id"], id(sub));
        assert_eq!(extra["subtotal"], "19.35");
        assert_eq!(extra["total"], "14.52");
        s.advance(APRIL);
        assert!(s.get(&root)["redeemed_coupon"].is_null());
    });
}
