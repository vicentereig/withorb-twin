//! Synthetic HTTP evidence for subscription terms, seats, credits and costs.
use super::*;

const ALIAS: &str = "payer";
const EXTERNAL: &str = "/customers/external_customer_id/payer";
const APRIL: &str = "2026-04-01T00:00:00Z";

fn id(v: &Value) -> &str {
    v["id"].as_str().expect("resource ID")
}

fn rows(v: &Value) -> &[Value] {
    v["data"].as_array().expect("collection")
}

#[track_caller]
fn only(v: &Value) -> &Value {
    assert_eq!(rows(v).len(), 1);
    &rows(v)[0]
}

// Attribute the actual request. Literal segments (e.g. /licenses/usage)
// take precedence over parameters at the same position.
fn operation(method: &str, path: &str) -> &'static str {
    let path = path.split('?').next().unwrap();
    let verb = method.to_ascii_lowercase();
    let mut matched = API["paths"]
        .as_object()
        .unwrap()
        .iter()
        .filter_map(|(template, methods)| {
            let op = methods.get(&verb)?["operationId"].as_str()?;
            let mut parts = path.split('/');
            let mut rank = Vec::new();
            for part in template.split('/') {
                let actual = parts.next()?;
                let parameter = part.starts_with('{');
                if (parameter && actual.is_empty()) || (!parameter && part != actual) {
                    return None;
                }
                rank.push(parameter);
            }
            parts.next().is_none().then_some((rank, op))
        })
        .collect::<Vec<_>>();
    matched.sort_unstable();
    let (rank, op) = matched.first().expect("unmapped request");
    assert!(matched.get(1).is_none_or(|(other, _)| other != rank));
    op
}

struct Session {
    client: control::Client,
    at: &'static str,
    trace: Vec<Value>,
}

fn run(name: &'static str, scenario: fn(&mut Session)) {
    let dir = tempfile::tempdir().unwrap();
    let client = control::Client::launch(
        Some(&dir.path().join("terms.db")),
        json!({"run":name,"account":"synthetic","mode":"test"}),
    );
    let ready = client.ok(json!({"op":"initialize","revision":"synthetic-1"}));
    assert_eq!(ready["fingerprint"], common::DEFAULT);
    client.ok(json!({"op":"checkpoint","label":"clean"}));
    let mut s = Session {
        client,
        at: START,
        trace: Vec::new(),
    };
    let execute = |s: &mut Session| {
        s.at = START;
        assert_eq!(s.get("/ping")["response"], "pong");
        scenario(s);
        std::mem::take(&mut s.trace)
    };
    let first = execute(&mut s);
    s.client.ok(json!({"op":"restore","label":"clean"}));
    let second = execute(&mut s);
    audit::compare(name, &first, &second).unwrap();
    audit::finish(name, &first).unwrap();
}

impl Session {
    fn call(
        &mut self,
        method: &str,
        path: &str,
        body: Value,
        headers: &[(&str, &str)],
        expected: u16,
    ) -> Value {
        let op = operation(method, path);
        let reply = self.client.twin.call(
            path,
            common::Options {
                method,
                headers,
                body: (!body.is_null()).then_some(body),
                ..Default::default()
            },
        );
        assert_eq!(reply.status, expected, "{op} at {}", self.at);
        let claim = (200..300).contains(&reply.status).then_some("HTTP");
        self.trace.push(super::step(
            op,
            self.at,
            &json!([reply.status, reply.body]),
            claim,
        ));
        reply.body
    }
    fn get(&mut self, path: &str) -> Value {
        self.call("GET", path, Value::Null, &[], 200)
    }
    fn create(&mut self, path: &str, body: Value) -> Value {
        self.call("POST", path, body, &[], 201)
    }
    fn action(&mut self, path: &str, body: Value) -> Value {
        self.call("POST", path, body, &[], 200)
    }
    fn delete(&mut self, path: &str) {
        assert_eq!(
            self.call("DELETE", path, Value::Null, &[], 204),
            Value::Null
        );
    }
    fn advance(&mut self, to: &'static str) {
        let result = self.client.ok(json!({"op":"advance","to":to}));
        self.at = to;
        self.trace.push(super::step("advance", to, &result, None));
    }
    fn customer(&mut self) -> String {
        let customer = self.create(
            "/customers",
            json!({
                "name":"Synthetic","email":"a@example.invalid","timezone":"UTC",
                "currency":"USD","external_customer_id":ALIAS
            }),
        );
        assert_eq!(customer["external_customer_id"], ALIAS);
        format!("/customers/{}", id(&customer))
    }
    fn subscribe(&mut self, plan: &Value) -> Value {
        let sub = self.create(
            "/subscriptions",
            json!({"external_customer_id":ALIAS,"plan_id":id(plan)}),
        );
        assert_eq!(sub["plan"]["id"], id(plan));
        sub
    }
    fn metered(&mut self, amount: &str) -> Value {
        let item = self.create("/items", json!({"name":"Calls"}));
        let metric = self.create(
            "/metrics",
            json!({"name":"Calls","item_id":id(&item),"description":null,
            "sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
        );
        json!({"name":"Calls","item_id":id(&item),"billable_metric_id":id(&metric),
            "model_type":"unit","unit_config":{"unit_amount":amount},"cadence":"monthly"})
    }
    fn ingest(&mut self, key: &str, units: u64) {
        let result = self.action(
            "/ingest",
            json!({"events":[{
                "event_name":"calls","timestamp":self.at,"external_customer_id":ALIAS,
                "idempotency_key":key,"properties":{"units":units,"editor":"a/1+"}
            }]}),
        );
        assert_eq!(result, json!({"validation_failed":[]}));
    }
}

fn fee(item: &str, name: &str) -> Value {
    json!({"model_type":"unit","name":name,"item_id":item,"cadence":"monthly",
        "unit_config":{"unit_amount":"60"},"fixed_price_quantity":1,"billed_in_advance":true})
}

fn fixed_plan(s: &mut Session) -> (Value, Value) {
    s.customer();
    let item = s.create("/items", json!({"name":"Platform"}));
    let plan = s.create(
        "/plans",
        json!({"name":"Base","currency":"USD",
        "prices":[{"price":fee(id(&item),"Platform")}]}),
    );
    assert_eq!(plan["version"], 1);
    (plan, item)
}

#[test]
fn terms_coupons() {
    run("terms_coupons", |s| {
        let (plan, _) = fixed_plan(s);
        let changes = "/subscription_changes?external_customer_id=payer&status=pending";
        let stage = |s: &mut Session| {
            let draft = s.call(
                "POST",
                "/subscriptions",
                json!({"external_customer_id":ALIAS,"plan_id":id(&plan)}),
                &[("Create-Pending-Subscription-Change", "true")],
                201,
            );
            let change = id(&draft["pending_subscription_change"]);
            let pending = s.get(changes);
            assert_eq!(id(only(&pending)), change);
            assert_eq!(only(&pending)["status"], "pending");
            assert!(rows(&s.get("/invoices")).is_empty());
            format!("/subscription_changes/{change}")
        };
        let discarded = stage(s);
        assert_eq!(
            s.action(&format!("{discarded}/cancel"), Value::Null)["status"],
            "cancelled"
        );
        assert!(rows(&s.get(changes)).is_empty());
        let next = stage(s);
        assert_ne!(discarded, next);
        let applied = s.action(&format!("{next}/apply"), json!({}));
        assert_eq!(applied["status"], "applied");
        assert_eq!(s.get(&next), applied);
        assert!(rows(&s.get(changes)).is_empty());
        let sub = &applied["subscription"];
        let path = format!("/subscriptions/{}", id(sub));
        assert_eq!(only(&s.get("/invoices"))["total"], "60.00");

        let coupon = s.create(
            "/coupons",
            json!({"redemption_code":"ONCE",
            "discount":{"discount_type":"percentage","percentage_discount":0.25},
            "max_redemptions":1,"duration_in_months":1}),
        );
        let cp = format!("/coupons/{}", id(&coupon));
        assert_eq!(coupon["times_redeemed"], 0);
        assert_eq!(only(&s.get("/coupons")), &coupon);
        let redeemed = s.action(
            &format!("{path}/redeem_coupon"),
            json!({"coupon_id":id(&coupon),"change_option":"immediate"}),
        );
        assert_eq!(redeemed["redeemed_coupon"]["coupon_id"], id(&coupon));
        assert_eq!(redeemed["redeemed_coupon"]["end_date"], APRIL);
        assert_eq!(s.get(&cp)["times_redeemed"], 1);
        assert_eq!(id(only(&s.get(&format!("{cp}/subscriptions")))), id(sub));
        let archived = s.action(&format!("{cp}/archive"), Value::Null);
        assert!(archived["archived_at"].is_string());
        assert_eq!(s.get(&cp), archived);
        assert!(rows(&s.get("/coupons")).is_empty());

        // Archiving preserves the existing 25% discount.
        s.advance("2026-03-22T00:00:00Z");
        let increase = s.call(
            "POST",
            &format!("{path}/update_fixed_fee_quantity"),
            json!({"price_id":sub["price_intervals"][0]["price"]["id"],"quantity":2}),
            &[("Include-Changed-Resources", "true")],
            200,
        );
        let charge = &increase["changed_resources"]["created_invoices"][0];
        assert_eq!(charge["subtotal"], "19.35");
        assert_eq!(charge["total"], "14.52");
        assert!(
            rows(&s.get("/invoices"))
                .iter()
                .any(|i| i["id"] == charge["id"] && i["total"] == "14.52")
        );
        s.advance(APRIL);
        assert!(s.get(&path)["redeemed_coupon"].is_null());
    });
}

#[test]
fn terms_migrations() {
    run("terms_migrations", |s| {
        let (plan, item) = fixed_plan(s);
        let sub = s.subscribe(&plan);
        let path = format!("/subscriptions/{}", id(&sub));
        let base = format!("/plans/{}", id(&plan));
        let v2 = s.create(
            &format!("{base}/versions"),
            json!({"version":2,
            "add_prices":[{"price":fee(id(&item),"Support")}]}),
        );
        assert_eq!(v2["prices"].as_array().unwrap().len(), 2);
        let request = json!({"plan_id":id(&plan),"target_plan_version_number":2,"effective_time":"end_of_invoice"});
        let first = s.create("/migrations", request.clone());
        assert_eq!(first["status"], "not_started");
        assert_eq!(only(&s.get("/migrations")), &first);
        assert_eq!(only(&s.get(&format!("{base}/migrations"))), &first);
        let scoped = format!("{base}/migrations/{}", id(&first));
        assert_eq!(s.get(&scoped), first);
        let canceled = s.action(&format!("{scoped}/cancel"), Value::Null);
        assert_eq!(canceled["status"], "canceled");
        assert_eq!(s.get(&format!("/migrations/{}", id(&first))), canceled);
        let second = s.create("/migrations", request.clone());
        let global = format!("/migrations/{}", id(&second));
        let canceled = s.action(&format!("{global}/cancel"), Value::Null);
        assert_eq!(canceled["status"], "canceled");
        assert_eq!(s.get(&format!("{base}{global}")), canceled);
        s.advance("2026-03-01T00:06:00Z");
        assert_eq!(s.get(&path), sub);
        assert!(rows(&s.get(&format!("{global}/subscriptions"))).is_empty());

        let live = s.create("/migrations", request);
        let affected = format!("/migrations/{}/subscriptions", id(&live));
        s.advance("2026-03-01T00:12:00Z");
        let scheduled = s.get(&affected);
        assert_eq!(only(&scheduled)["subscription_id"], id(&sub));
        assert_eq!(only(&scheduled)["status"], "scheduled");
        assert_eq!(s.get(&path)["plan"]["version"], 1);
        assert_eq!(only(&s.get("/invoices"))["total"], "60.00");
        s.advance(APRIL);
        assert_eq!(only(&s.get(&affected))["status"], "completed");
        assert_eq!(s.get(&path)["plan"]["version"], 2);
        let bills = s.get("/invoices");
        assert_eq!(rows(&bills).len(), 2);
        assert!(
            rows(&bills)
                .iter()
                .any(|b| b["total"] == "120.00" && b["subscription"]["id"] == id(&sub))
        );
    });
}

#[test]
fn terms_licenses() {
    run("terms_licenses", |s| {
        let kind = s.create(
            "/license_types",
            json!({"name":"Editor","grouping_key":"editor"}),
        );
        assert_eq!(kind["grouping_key"], "editor");
        assert_eq!(only(&s.get("/license_types")), &kind);
        assert_eq!(s.get(&format!("/license_types/{}", id(&kind))), kind);
        s.customer();
        let mut price = s.metered("0.50");
        price["license_type_id"] = kind["id"].clone();
        let seats = json!({"name":"Seats","item_id":price["item_id"],"model_type":"unit",
            "unit_config":{"unit_amount":"75"},"cadence":"monthly","billed_in_advance":true,
            "fixed_price_quantity":2,"license_type_id":id(&kind),
            "license_allocations":[{"currency":"USD","amount":"10","write_off_overage":false}]});
        let plan = s.create(
            "/plans",
            json!({"name":"Team","currency":"USD",
            "prices":[{"license_allocation_price":seats},{"price":price}]}),
        );
        let sub = s.subscribe(&plan);
        let query = format!("subscription_id={}&license_type_id={}", id(&sub), id(&kind));
        let seat = s.create(
            "/licenses",
            json!({"subscription_id":id(&sub),"license_type_id":id(&kind),
            "external_license_id":"a/1+"}),
        );
        assert_eq!(seat["status"], "active");
        let path = format!("/licenses/{}", id(&seat));
        assert_eq!(
            s.get(&format!("/licenses/external_license_id/a%2F1%2B?{query}")),
            seat
        );
        let bulk = s.action(
            "/licenses/bulk",
            json!({"subscription_id":id(&sub),"operations":[
            {"license_type_id":id(&kind),"external_license_id":"second","active":true}]}),
        );
        assert_eq!(only(&bulk)["result"], "created");
        let other = &only(&bulk)["license"];
        assert_ne!(id(other), id(&seat));
        let active = s.get(&format!("/licenses?{query}"));
        assert_eq!(rows(&active).len(), 2);
        assert!(rows(&active).contains(&seat) && rows(&active).contains(other));

        s.ingest("calls", 14);
        s.advance("2026-03-01T01:00:00Z");
        let usage = s.get(&format!("{path}/usage"));
        assert_eq!(
            s.get(&format!(
                "/licenses/external_licenses/a%2F1%2B/usage?{query}"
            )),
            usage
        );
        let row = only(&usage);
        assert_eq!(row["license_id"], id(&seat));
        assert_eq!(row["allocated_credits"], 10);
        assert_eq!(row["consumed_credits"], 7);
        assert_eq!(row["remaining_credits"], 3);
        let all = s.get(&format!(
            "/licenses/usage?{query}&group_by=day&start_date=2026-03-01&end_date=2026-03-02"
        ));
        assert_eq!(only(&all)["allocated_credits"], 20);
        assert_eq!(only(&all)["consumed_credits"], 7);
        assert_eq!(only(&all)["remaining_credits"], 13);
        let stopped = s.action(&format!("{path}/deactivate"), json!({}));
        assert_eq!(stopped["end_date"], "2026-03-02T00:00:00Z");
        assert_eq!(s.get(&path), stopped);
        s.advance("2026-03-02T00:00:00Z");
        assert_eq!(s.get(&path)["status"], "inactive");
        assert_eq!(
            s.get(&format!("/licenses/{}", id(other)))["status"],
            "active"
        );
    });
}

#[test]
fn terms_costs() {
    run("terms_costs", |s| {
        let customer = s.customer();
        let price = s.metered("2.50");
        let plan = s.create(
            "/plans",
            json!({"name":"Metered","currency":"USD","prices":[{"price":price}],
            "adjustments":[{"adjustment":{"adjustment_type":"minimum","currency":"USD",
            "minimum_amount":"50","item_id":price["item_id"],"applies_to_all":true}}]}),
        );
        let sub = s.subscribe(&plan);
        s.ingest("one", 9);
        s.advance("2026-03-02T00:00:00Z");
        s.ingest("two", 15);
        const END: &str = "2026-03-03T00:00:00Z";
        s.advance(END);
        s.ingest("excluded", 100);
        for (view, totals, subtotals, quantities) in [
            (
                "cumulative",
                ["50.00", "60.00"],
                ["22.50", "60.00"],
                [9, 24],
            ),
            ("periodic", ["50.00", "10.00"], ["22.50", "37.50"], [9, 15]),
        ] {
            let query =
                format!("/costs?timeframe_start={START}&timeframe_end={END}&view_mode={view}");
            let result = s.get(&format!("/subscriptions/{}{query}", id(&sub)));
            assert_eq!(s.get(&format!("{customer}{query}")), result);
            assert_eq!(s.get(&format!("{EXTERNAL}{query}")), result);
            assert_eq!(rows(&result).len(), 2);
            for (i, day) in rows(&result).iter().enumerate() {
                assert_eq!(day["total"], totals[i]);
                assert_eq!(day["subtotal"], subtotals[i]);
                assert_eq!(day["per_price_costs"][0]["quantity"], quantities[i]);
                assert_eq!(
                    day["per_price_costs"][0]["price_id"],
                    id(&plan["prices"][0])
                );
            }
        }
    });
}

#[test]
fn terms_ledger() {
    run("terms_ledger", |s| {
        let customer = s.customer();
        let internal = format!("{customer}/credits");
        let external = format!("{EXTERNAL}/credits");
        let grant = s.create(
            &format!("{external}/ledger_entry"),
            json!({"entry_type":"increment","amount":6,"metadata":{"source":"trial"}}),
        );
        assert_eq!(grant["starting_balance"], 0);
        assert_eq!(grant["ending_balance"], 6);
        let path = format!("/credit_blocks/{}", id(&grant["credit_block"]));
        let updated = s.call(
            "PUT",
            &path,
            json!({"metadata":{"region":"west"}}),
            &[],
            200,
        );
        assert_eq!(
            updated["metadata"],
            json!({"source":"trial","region":"west"})
        );
        assert_eq!(s.get(&path), updated);
        for prefix in [&internal, &external] {
            assert_eq!(only(&s.get(prefix)), &updated);
            let ledger = s.get(&format!("{prefix}/ledger"));
            assert_eq!(id(only(&ledger)), id(&grant));
            assert_eq!(only(&ledger)["metadata"], updated["metadata"]);
        }

        let rules = format!("{internal}/top_ups");
        let aliases = format!("{external}/top_ups");
        let policy = json!({"currency":"credits","amount":"10","threshold":"5","per_unit_cost_basis":"0.20",
            "invoice_settings":{"require_successful_payment":true,"net_terms":0,"auto_collection":false}});
        let first = s.create(&aliases, policy.clone());
        assert_eq!(first["threshold"], "5");
        assert_eq!(only(&s.get(&rules)), &first);
        s.delete(&format!("{rules}/{}", id(&first)));
        assert!(rows(&s.get(&aliases)).is_empty());
        let next = s.create(&rules, policy);
        assert_ne!(id(&next), id(&first));
        assert_eq!(only(&s.get(&aliases)), &next);
        assert!(rows(&s.get("/invoices")).is_empty());

        // The threshold purchase stays pending until payment.
        let debit = s.create(
            &format!("{internal}/ledger_entry"),
            json!({"entry_type":"decrement","amount":1}),
        );
        assert_eq!(debit["starting_balance"], 6);
        assert_eq!(debit["ending_balance"], 5);
        assert_eq!(debit["credit_block"], grant["credit_block"]);
        let balance = s.get(&format!("{external}/balance"));
        assert_eq!(balance["balance"], 5);
        assert_eq!(balance["pending_payment_balance"], 10);
        assert_eq!(s.get(&format!("{internal}/balance")), balance);
        let ledger = s.get(&format!("{external}/ledger?entry_type=increment"));
        assert_eq!(rows(&ledger).len(), 2);
        let purchase = &rows(&ledger)[0];
        assert_eq!(purchase["amount"], 10);
        let bill = &purchase["created_invoices"][0];
        assert_eq!(bill["total"], "2.00");
        assert_eq!(bill["amount_due"], "2.00");
        let funding = format!("/credit_blocks/{}/invoices", id(&purchase["credit_block"]));
        let linked = s.get(&funding);
        assert_eq!(linked["block"]["status"], "pending_payment");
        assert_eq!(linked["block"]["credit_block_source"], "top_up");
        assert_eq!(linked["invoices"].as_array().unwrap().len(), 1);
        assert_eq!(linked["invoices"][0]["id"], id(bill));
        assert_eq!(linked["invoices"][0]["status"], "issued");
        assert_eq!(id(only(&s.get("/invoices"))), id(bill));

        s.delete(&format!("{aliases}/{}", id(&next)));
        assert!(rows(&s.get(&rules)).is_empty());
        assert!(rows(&s.get("/invoices")).is_empty());
        let voided = s.get("/invoices?status=void");
        assert_eq!(id(only(&voided)), id(bill));
        assert_eq!(only(&voided)["status"], "void");
        let after = s.get(&format!("{internal}/balance"));
        assert_eq!(after["pending_payment_balance"], 0);
        assert_eq!(after["balance"], 5);

        // A separate cash adjustment survives deletion of an unused credit grant.
        let cash = format!("{customer}/balance_transactions");
        let adjustment = s.action(&cash, json!({"type":"increment","amount":"3.50"}));
        assert_eq!(adjustment["amount"], "3.50");
        let extra = s.create(
            &format!("{external}/ledger_entry"),
            json!({"entry_type":"increment","amount":4}),
        );
        assert_eq!(extra["ending_balance"], 9);
        let extra_path = format!("/credit_blocks/{}", id(&extra["credit_block"]));
        s.delete(&extra_path);
        let deleted = s.get(&extra_path);
        assert_eq!(deleted["status"], "deleted");
        assert_eq!(deleted["balance"], 0);
        assert_eq!(s.get(&format!("{external}/balance")), after);
        assert_eq!(only(&s.get(&cash)), &adjustment);
        assert_eq!(s.get(&customer)["balance"], "3.50");
    });
}
