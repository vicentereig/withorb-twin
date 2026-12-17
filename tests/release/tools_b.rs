//! Synthetic MCP behavior with independent public HTTP setup and readback.
use super::*;
#[path = "tools_b/session.rs"]
mod session;
use session::{Session, run};

const DAY: &str = "2026-03-02T00:00:00Z";
const HOUR: &str = "2026-03-01T01:00:00Z";
const SQL: &str = "SELECT SUM(units) FROM events WHERE event_name = 'calls'";

fn id(v: &Value) -> &str {
    v["id"].as_str().expect("resource ID")
}
fn rows(page: &Value) -> &[Value] {
    page["data"].as_array().expect("collection")
}
#[track_caller]
fn only(page: &Value) -> &Value {
    assert_eq!(rows(page).len(), 1);
    &rows(page)[0]
}

impl Session {
    fn payer(&mut self) -> Value {
        let c = self.setup(
            "/customers",
            json!({"name":"Synthetic","email":"a@example.invalid",
            "timezone":"UTC","currency":"USD","external_customer_id":"payer"}),
        );
        assert_eq!(c["external_customer_id"], "payer");
        assert_eq!(c["balance"], "0.00");
        c
    }

    fn item(&mut self) -> Value {
        let item = self.setup("/items", json!({"name":"Calls"}));
        assert_eq!(item["name"], "Calls");
        item
    }

    fn metered(&mut self) -> Value {
        let item = self.item();
        let metric = self.setup(
            "/metrics",
            json!({"name":"Calls","item_id":id(&item),"description":null,"sql":SQL}),
        );
        assert_eq!(metric["status"], "active");
        json!({"name":"Calls","item_id":id(&item),"billable_metric_id":id(&metric),
            "model_type":"unit","unit_config":{"unit_amount":"0.50"},"cadence":"monthly"})
    }

    fn subscribe(&mut self, prices: Value) -> (Value, Value) {
        let plan = self.setup(
            "/plans",
            json!({"name":"Team","currency":"USD","prices":prices}),
        );
        assert_eq!(plan["version"], 1);
        let sub = self.setup(
            "/subscriptions",
            json!({"external_customer_id":"payer","plan_id":id(&plan)}),
        );
        assert_eq!(sub["plan"]["id"], id(&plan));
        (plan, sub)
    }

    fn ingest(&mut self, path: &str, key: &str, units: u64) {
        let accepted = self.post(path,json!({"events":[{"event_name":"calls","timestamp":START,
            "external_customer_id":"payer","idempotency_key":key,"properties":{"units":units,"editor":"a/1+"}}]}));
        assert_eq!(accepted, json!({"validation_failed":[]}));
    }
}

#[test]
fn tools_b_catalog() {
    run(
        "tools_b_catalog",
        &["items", "metrics", "dimensional_price_groups"],
        |s| {
            let ping = s.read("ping", json!({}));
            assert_eq!(ping["response"], "pong");
            assert_eq!(s.get("/ping"), ping);
            let item = s.create("create_item", json!({"name":"Calls"}));
            let path = format!("/items/{}", id(&item));
            assert_eq!(item["name"], "Calls");
            assert_eq!(s.get(&path), item);
            let edit = json!({"item_id":id(&item),"metadata":{"region":"west"}});
            assert_eq!(
                s.scoped(tools::READ, "update_item", edit.clone(), 403)["type"],
                "about:blank"
            );
            assert_eq!(s.get(&path), item);
            let updated = s.edit("update_item", edit);
            assert_eq!(updated["metadata"], json!({"region":"west"}));
            assert_eq!(s.get(&path), updated);
            let item_arg = json!({"item_id":id(&item)});
            assert_eq!(s.read("fetch_item", item_arg.clone()), updated);
            let items = s.read("list_items", json!({}));
            assert_eq!(only(&items), &updated);
            assert_eq!(s.get("/items"), items);

            let metric = s.create(
                "create_metric",
                json!({"name":"Requests","item_id":id(&item),
            "description":null,"status":"draft","sql":"SELECT COUNT(*) FROM events"}),
            );
            let mpath = format!("/metrics/{}", id(&metric));
            assert_eq!(metric["status"], "draft");
            assert_eq!(s.get(&mpath), metric);
            let draft = s.edit(
                "update_metric",
                json!({"metric_id":id(&metric),"sql":SQL,"description":"Billable calls"}),
            );
            assert_eq!(draft["sql"], SQL);
            assert_eq!(draft["description"], "Billable calls");
            assert_eq!(s.get(&mpath), draft);
            let active = s.post(&format!("{mpath}/publish"), Value::Null);
            assert_eq!(active["status"], "active");
            assert_eq!(
                s.read("fetch_metric", json!({"metric_id":id(&metric)})),
                active
            );
            let metrics = s.read("list_metrics", json!({"status":"active"}));
            assert_eq!(only(&metrics), &active);
            assert_eq!(s.get("/metrics?status=active"), metrics);

            let group = s.create("create_dimensional_price_group",json!({"name":"Traffic",
            "dimensions":["region","size"],"external_dimensional_price_group_id":"geo/west+1","billable_metric_id":id(&active)}));
            let root = format!("/dimensional_price_groups/{}", id(&group));
            assert_eq!(group["dimensions"], json!(["region", "size"]));
            assert_eq!(s.get(&root), group);
            let prices = format!("{root}/prices");
            let created = s.setup(&prices,json!({"item_id":id(&item),"currency":"USD","cadence":"monthly","model_type":"tiered",
            "tiers":[{"first_unit":0,"last_unit":10},{"first_unit":10,"last_unit":null}],
            "prices":[{"name":"West","dimension_values":["west","s"],"amounts":[0.5,0.1]}]}));
            assert_eq!(
                only(&created)["tiered_config"]["tiers"][1]["unit_amount"],
                "0.1"
            );
            let changed = s.edit(
                "update_dimensional_price_group",
                json!({"dimensional_price_group_id":id(&group),"metadata":{"kind":"traffic"}}),
            );
            assert_eq!(changed["price_count"], 1);
            assert_eq!(changed["metadata"]["kind"], "traffic");
            assert_eq!(s.get(&root), changed);
            assert_eq!(
                s.read(
                    "fetch_dimensional_price_group_external_id",
                    json!({"external_dimensional_price_group_id":"geo/west+1"})
                ),
                changed
            );
            let by_id = json!({"dimensional_price_group_id":id(&group)});
            assert_eq!(
                s.read("fetch_dimensional_price_group", by_id.clone()),
                changed
            );
            let archived = s.edit("archive_item", item_arg);
            assert_eq!(archived["archived_at"], START);
            assert_eq!(s.get(&path), archived);
            let empty = s.read("fetch_dimensional_price_group", by_id);
            assert_eq!(empty["price_count"], 0);
            assert_eq!(s.get(&root), empty);
            assert!(rows(&s.get(&prices)).is_empty());
            assert_eq!(
                only(&s.get(&format!("{prices}?status=archived"))),
                only(&created)
            );
        },
    );
}

#[test]
fn tools_b_events() {
    run("tools_b_events", &["events", "invoices"], |s| {
        let payer = s.payer();
        let price = s.metered();
        let (_, sub) = s.subscribe(json!([{"price":price}]));
        s.ingest("/ingest", "live", 8);
        s.advance(HOUR);
        let args = json!({"event_ids":["live"],"timeframe_start":START,"timeframe_end":HOUR});
        let found = s.read("search_events", args.clone());
        assert_eq!(only(&found)["id"], "live");
        assert_eq!(only(&found)["properties"]["units"], 8);
        assert_eq!(s.post("/events/search", args), found);
        let volume = s.read(
            "get_event_volume",
            json!({"timeframe_start":START,"timeframe_end":HOUR}),
        );
        assert_eq!(
            only(&volume),
            &json!({"timeframe_start":START,"timeframe_end":HOUR,"count":1})
        );
        assert_eq!(
            s.get(&format!(
                "/events/volume?timeframe_start={START}&timeframe_end={HOUR}"
            )),
            volume
        );

        s.advance("2026-03-03T00:00:00Z");
        let backfill = s.post(
            "/events/backfills",
            json!({"customer_id":id(&payer),
            "timeframe_start":START,"timeframe_end":DAY,"replace_existing_events":false}),
        );
        assert_eq!(backfill["status"], "pending");
        let list = s.read("list_backfills", json!({"status":"pending"}));
        assert_eq!(only(&list), &backfill);
        assert_eq!(s.get("/events/backfills?status=pending"), list);
        s.ingest(
            &format!("/ingest?backfill_id={}", id(&backfill)),
            "extra",
            3,
        );
        let upcoming = |s: &mut Session, n: u64, total: &str| {
            let bill = s.read(
                "fetch_upcoming_invoice",
                json!({"subscription_id":id(&sub)}),
            );
            assert_eq!(bill["line_items"][0]["quantity"], n);
            assert_eq!(bill["currency"], "USD");
            assert_eq!(bill["total"], total);
            assert_eq!(
                s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub))),
                bill
            );
        };
        upcoming(s, 8, "4.00");
        let path = format!("/events/backfills/{}", id(&backfill));
        let queued = s.post(&format!("{path}/close"), Value::Null);
        assert_eq!(queued["events_ingested"], 1);
        s.drain();
        let reflected = s.read("fetch_backfill", json!({"backfill_id":id(&backfill)}));
        assert_eq!(reflected["status"], "reflected");
        assert_eq!(reflected["customer_id"], id(&payer));
        assert_eq!(s.get(&path), reflected);
        assert!(rows(&s.read("list_backfills", json!({"status":"pending"}))).is_empty());
        upcoming(s, 11, "5.50");
    });
}

#[test]
fn tools_b_invoices() {
    run("tools_b_invoices", &["invoices", "credit_notes"], |s| {
        let c = s.payer();
        let payer = format!("/customers/{}", id(&c));
        let item = s.item();
        let invoice = |s: &mut Session, auto: bool| {
            let bill = s.create("create_invoice",json!({"customer_id":id(&c),"currency":"USD",
                "invoice_date":"2026-03-01","net_terms":30,"will_auto_issue":auto,"auto_collection":false,
                "line_items":[{"item_id":id(&item),"name":"Seats","quantity":2,"start_date":"2026-03-01",
                "end_date":"2026-04-01","model_type":"unit","unit_config":{"unit_amount":"6"}}]}));
            assert_eq!(bill["status"], if auto { "issued" } else { "draft" });
            assert_eq!(bill["currency"], "USD");
            assert_eq!(bill["total"], "12.00");
            assert_eq!(s.get(&format!("/invoices/{}", id(&bill))), bill);
            bill
        };
        let draft = invoice(s, false);
        let path = format!("/invoices/{}", id(&draft));
        let line = s.create("create_invoice_line_item",json!({"invoice_id":id(&draft),
            "name":"Extra","amount":"3","quantity":2,"start_date":"2026-03-01","end_date":"2026-04-01"}));
        assert_eq!(line["amount"], "3.00");
        let edited = s.get(&path);
        assert_eq!(edited["line_items"][1], line);
        assert_eq!(edited["total"], "15.00");
        s.delete(
            "delete_invoice_line_item",
            json!({"invoice_id":id(&draft),"line_item_id":id(&line)}),
        );
        assert_eq!(s.get(&path), draft);

        let args = json!({"invoice_id":id(&draft)});
        let issued = s.edit("issue_invoice", args.clone());
        assert_eq!(issued["status"], "issued");
        assert_eq!(issued["amount_due"], "12.00");
        assert_eq!(s.get(&path), issued);
        let updated = s.edit(
            "update_invoice",
            json!({"invoice_id":id(&draft),"metadata":{"batch":"march"}}),
        );
        assert_eq!(updated["metadata"]["batch"], "march");
        assert_eq!(s.get(&path), updated);
        assert_eq!(s.read("fetch_invoice", args), updated);
        let summary = s.read("list_invoices_summary", json!({}));
        assert_eq!(only(&summary)["id"], id(&draft));
        assert_eq!(only(&summary)["amount_due"], "12.00");
        assert!(only(&summary).get("line_items").is_none());
        assert_eq!(s.get("/invoices/summary"), summary);

        let payment = json!({"invoice_id":id(&draft),"shared_payment_token_id":"once","idempotency_key":"pay"});
        let paid = s.edit("pay_invoice", payment.clone());
        assert_eq!(paid["status"], "paid");
        assert_eq!(paid["payment_received_at"], START);
        assert_eq!(s.edit("pay_invoice", payment), paid);
        assert_eq!(s.get(&path), paid);
        let attempts = paid["payment_attempts"].as_array().unwrap();
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0]["amount"], "12.00");
        assert_eq!(attempts[0]["succeeded"], true);
        assert!(attempts[0]["receipt_pdf"].is_string());
        let invoices = s.read("list_invoices", json!({}));
        assert_eq!(only(&invoices), &paid);
        assert_eq!(s.get("/invoices"), invoices);

        let note = json!({"reason":"order_change","idempotency_key":"refund","line_items":[{
            "invoice_line_item_id":id(&paid["line_items"][0]),"amount":"4"}]});
        let refund = s.create("create_credit_note", note.clone());
        assert_eq!(refund["type"], "refund");
        assert_eq!(refund["total"], "4.00");
        assert_eq!(s.create("create_credit_note", note), refund);
        assert_eq!(s.get(&format!("/credit_notes/{}", id(&refund))), refund);
        assert_eq!(
            s.read("fetch_credit_note", json!({"credit_note_id":id(&refund)})),
            refund
        );
        let notes = s.read("list_credit_notes", json!({}));
        assert_eq!(only(&notes), &refund);
        assert_eq!(s.get("/credit_notes"), notes);
        let history = format!("{payer}/balance_transactions");
        let credits = s.get(&history);
        assert_eq!(only(&credits)["credit_note"]["id"], id(&refund));
        assert_eq!(only(&credits)["amount"], "4.00");
        assert_eq!(s.get(&payer)["balance"], "4.00");

        let next = invoice(s, true);
        assert_eq!(next["amount_due"], "8.00");
        assert_eq!(s.get(&payer)["balance"], "0.00");
        let void = s.edit("void_invoice", json!({"invoice_id":id(&next)}));
        assert_eq!(void["status"], "void");
        assert_eq!(void["voided_at"], START);
        assert_eq!(s.get(&format!("/invoices/{}", id(&next))), void);
        assert_eq!(s.get(&payer)["balance"], "4.00");
        let transactions = s.get(&history);
        assert_eq!(rows(&transactions).len(), 3);
        assert_eq!(rows(&transactions)[0]["action"], "return_from_voiding");
        for tx in &rows(&transactions)[..2] {
            assert_eq!(tx["amount"], "4.00");
            assert_eq!(tx["invoice"]["id"], id(&next));
        }

        let last = invoice(s, true);
        assert_eq!(last["amount_due"], "8.00");
        let manual = s.edit(
            "mark_invoice_as_paid",
            json!({"invoice_id":id(&last),"payment_received_date":"2026-03-01"}),
        );
        assert_eq!(manual["status"], "paid");
        assert_eq!(manual["paid_at"], START);
        assert_eq!(manual["payment_received_at"], START);
        assert_eq!(manual["payment_attempts"], json!([]));
        assert_eq!(s.get(&format!("/invoices/{}", id(&last))), manual);
        assert_eq!(s.get(&payer)["balance"], "0.00");
    });
}

#[test]
fn tools_b_coupons() {
    run("tools_b_coupons", &["coupons"], |s| {
        s.payer();
        let item = s.item();
        let plan = s.setup("/plans",json!({"name":"Base","currency":"USD","prices":[{"price":{
            "model_type":"unit","name":"Platform","item_id":id(&item),"cadence":"monthly",
            "unit_config":{"unit_amount":"60"},"fixed_price_quantity":1,"billed_in_advance":true}}]}));
        let coupon = s.create(
            "create_coupon",
            json!({"redemption_code":"ONCE",
            "discount":{"discount_type":"percentage","percentage_discount":0.25},
            "max_redemptions":1,"duration_in_months":1}),
        );
        let path = format!("/coupons/{}", id(&coupon));
        let args = json!({"coupon_id":id(&coupon)});
        assert_eq!(coupon["times_redeemed"], 0);
        assert_eq!(s.get(&path), coupon);
        let coupons = s.read("list_coupons", json!({}));
        assert_eq!(only(&coupons), &coupon);
        assert_eq!(s.get("/coupons"), coupons);
        let request = json!({"plan_id":id(&plan),"external_customer_id":"payer","coupon_redemption_code":"ONCE"});
        let sub = s.setup("/subscriptions", request.clone());
        assert_eq!(sub["redeemed_coupon"]["coupon_id"], id(&coupon));
        assert_eq!(sub["redeemed_coupon"]["end_date"], "2026-04-01T00:00:00Z");
        s.rest("POST", "/subscriptions", request, 400);
        let redeemed = s.read("fetch_coupon", args.clone());
        assert_eq!(redeemed["times_redeemed"], 1);
        assert_eq!(s.get(&path), redeemed);
        let uses = s.read("list_coupon_subscriptions", args.clone());
        assert_eq!(id(only(&uses)), id(&sub));
        assert_eq!(s.get(&format!("{path}/subscriptions")), uses);
        let bills = s.get("/invoices");
        let original = only(&bills);
        assert_eq!(original["subtotal"], "60.00");
        assert_eq!(original["total"], "45.00");
        let archived = s.edit("archive_coupon", args);
        assert_eq!(archived["archived_at"], START);
        assert_eq!(s.get(&path), archived);
        assert!(rows(&s.read("list_coupons", json!({}))).is_empty());
        assert!(rows(&s.get("/coupons")).is_empty());
        s.advance("2026-04-01T00:00:01Z");
        assert!(s.get(&format!("/subscriptions/{}", id(&sub)))["redeemed_coupon"].is_null());
        let renewed = s.get("/invoices");
        assert_eq!(rows(&renewed).len(), 2);
        for bill in rows(&renewed) {
            assert_eq!(bill["subscription"]["id"], id(&sub));
            assert_eq!(
                bill["total"],
                if id(bill) == id(original) {
                    "45.00"
                } else {
                    "60.00"
                }
            );
        }
    });
}

#[test]
fn tools_b_alerts() {
    const URL: &str = "https://tools-b.example.invalid/alerts";
    const DROP: &str = "customer.credit_balance_dropped";
    const USAGE: &str = "subscription.usage_exceeded";
    const COST: &str = "subscription.cost_exceeded";
    run("tools_b_alerts", &["alerts"], |s| {
        let c = s.payer();
        let price = s.metered();
        let (plan, sub) = s.subscribe(json!([{"price":price}]));
        let endpoint = s.setup(
            "/webhook_endpoints",
            json!({"url":URL,"payload_style":"expanded",
            "enabled_event_types":[DROP,USAGE,COST]}),
        );
        assert_eq!(endpoint["enabled"], true);
        let recorder = receiver::Recorder::attach(&s.client, URL, [204, 204, 204]);
        // These captures support the tool assertions. Leave webhook inventory
        // attribution to the dedicated delivery scenarios.
        let delivery = |s: &mut Session, event: &str, rule: &Value| {
            s.drain();
            let capture = recorder.next();
            let payload = capture.checked(endpoint["secret"].as_str().unwrap());
            assert_eq!(capture.timestamp, "2026-03-01T00:00:00.000Z");
            assert_eq!(payload["type"], event);
            assert_eq!(payload["payload_style"], "expanded");
            assert_eq!(payload["properties"]["alert_configuration"]["id"], id(rule));
            let inspect = s.client.inspect();
            let mut attempts = inspect["attempts"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|a| a["endpoint_id"] == endpoint["id"] && a["id"] == payload["id"]);
            let attempt = attempts.next().unwrap();
            assert!(attempts.next().is_none());
            assert_eq!(attempt["status"], 204);
            assert_eq!(attempt["outcome"], "success");
            recorder.empty();
            s.trace.push(super::step(
                event,
                s.at,
                &json!([capture.timestamp, payload, attempt["status"]]),
                None,
            ));
            payload
        };

        let entry = format!("/customers/{}/credits/ledger_entry", id(&c));
        let grant = s.setup(
            &entry,
            json!({"entry_type":"increment","currency":"credits","amount":11}),
        );
        assert_eq!(grant["ending_balance"], 11);
        let drop = s.create(
            "create_customer_alert",
            json!({"customer_id":id(&c),"type":"credit_balance_dropped",
            "currency":"credits","thresholds":[{"value":10}]}),
        );
        assert_eq!(drop["customer"]["id"], id(&c));
        let path = format!("/alerts/{}", id(&drop));
        assert_eq!(s.get(&path), drop);
        for balance in [10, 9] {
            let tx = s.setup(
                &entry,
                json!({"entry_type":"decrement","currency":"credits","amount":1}),
            );
            assert_eq!(tx["ending_balance"], balance);
            let current = s.read("fetch_alert", json!({"alert_id":id(&drop)}));
            assert_eq!(current["balance_alert_status"][0]["in_alert"], balance < 10);
            assert_eq!(s.get(&path), current);
            if balance == 10 {
                s.drain();
                recorder.empty();
            }
        }
        let payload = delivery(s, DROP, &drop);
        assert_eq!(payload["customer"]["id"], id(&c));
        assert_eq!(payload["properties"]["balance_threshold"], "10");
        s.delete("delete_alert", json!({"alert_configuration_id":id(&drop)}));
        s.rest("GET", &path, Value::Null, 404);
        assert!(rows(&s.get("/alerts?external_customer_id=payer")).is_empty());

        let rule = s.create(
            "create_plan_alert",
            json!({"plan_id":id(&plan),"type":"usage_exceeded",
            "metric_id":price["billable_metric_id"],"thresholds":[{"value":10}]}),
        );
        assert_eq!(rule["plan"]["id"], id(&plan));
        let toggle = json!({"alert_configuration_id":id(&rule),"subscription_id":id(&sub)});
        let list = format!("/alerts?subscription_id={}", id(&sub));
        let disabled = s.edit("disable_alert", toggle.clone());
        assert_eq!(disabled["enabled"], false);
        let alerts = s.read("list_alerts", json!({"subscription_id":id(&sub)}));
        assert_eq!(only(&alerts), &disabled);
        assert_eq!(s.get(&list), alerts);
        assert_eq!(s.get(&format!("/alerts/{}", id(&rule))), rule);

        let cost = s.create(
            "create_subscription_alert",
            json!({"subscription_id":id(&sub),
            "type":"cost_exceeded","thresholds":[{"value":15}]}),
        );
        assert_eq!(cost["subscription"]["id"], id(&sub));
        let cost_path = format!("/alerts/{}", id(&cost));
        assert_eq!(s.get(&cost_path), cost);
        s.ingest("/ingest", "usage", 24);
        s.drain();
        recorder.empty();
        assert_eq!(s.edit("enable_alert", toggle), rule);
        assert!(rows(&s.get(&list)).contains(&rule));
        let payload = delivery(s, USAGE, &rule);
        assert_eq!(payload["subscription"]["id"], id(&sub));
        let props = &payload["properties"];
        assert_eq!(props["billable_metric_id"], price["billable_metric_id"]);
        assert_eq!(props["quantity_threshold"], 10);
        assert_eq!(props["evaluated_quantity"], 24);

        let changed = s.edit(
            "update_alert",
            json!({"alert_configuration_id":id(&cost),"thresholds":[{"value":11}]}),
        );
        assert_eq!(changed["thresholds"][0]["value"], 11);
        assert_eq!(s.get(&cost_path), changed);
        let payload = delivery(s, COST, &changed);
        assert_eq!(payload["subscription"]["id"], id(&sub));
        assert_eq!(payload["properties"]["amount_threshold"], "11");
        assert_eq!(payload["properties"]["evaluated_amount"], "12");
        let bill = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
        assert_eq!(bill["line_items"][0]["quantity"], 24);
        assert_eq!(bill["total"], "12.00");
    });
}

#[test]
fn tools_b_licenses() {
    run("tools_b_licenses", &["license_types", "licenses"], |s| {
        let kind = s.create(
            "create_license_type",
            json!({"name":"Editor","grouping_key":"editor"}),
        );
        assert_eq!(kind["grouping_key"], "editor");
        assert_eq!(s.get(&format!("/license_types/{}", id(&kind))), kind);
        assert_eq!(
            s.read("fetch_license_type", json!({"license_type_id":id(&kind)})),
            kind
        );
        let types = s.read("list_license_types", json!({}));
        assert_eq!(only(&types), &kind);
        assert_eq!(s.get("/license_types"), types);
        s.payer();
        let mut price = s.metered();
        price["license_type_id"] = kind["id"].clone();
        let seats = json!({"name":"Seats","item_id":price["item_id"],"model_type":"unit",
            "unit_config":{"unit_amount":"75"},"cadence":"monthly","billed_in_advance":true,
            "fixed_price_quantity":2,"license_type_id":id(&kind),
            "license_allocations":[{"currency":"USD","amount":"10","write_off_overage":false}]});
        let (_, sub) = s.subscribe(json!([{"license_allocation_price":seats},{"price":price}]));
        assert_eq!(only(&s.get("/invoices"))["total"], "150.00");
        let query = format!("subscription_id={}&license_type_id={}", id(&sub), id(&kind));
        let args = json!({"subscription_id":id(&sub),"license_type_id":id(&kind)});
        let seat = |alias: &str| {
            json!({"subscription_id":id(&sub),"license_type_id":id(&kind),
            "external_license_id":alias})
        };
        let first = s.create("create_license", seat("a/1+"));
        let second = s.create("create_license", seat("second"));
        assert_ne!(id(&first), id(&second));
        assert_eq!(first["status"], "active");
        let path = format!("/licenses/{}", id(&first));
        let by_id = json!({"license_id":id(&first)});
        assert_eq!(s.read("fetch_license", by_id.clone()), first);
        assert_eq!(s.get(&path), first);
        assert_eq!(s.read("fetch_license_external_id", seat("a/1+")), first);
        assert_eq!(
            s.get(&format!("/licenses/external_license_id/a%2F1%2B?{query}")),
            first
        );
        let licenses = s.read("list_licenses", args.clone());
        assert_eq!(rows(&licenses).len(), 2);
        assert!(rows(&licenses).contains(&first) && rows(&licenses).contains(&second));
        assert_eq!(s.get(&format!("/licenses?{query}")), licenses);

        s.ingest("/ingest", "seats", 14);
        s.advance(HOUR);
        let usage = s.read("get_license_usage_by_id", by_id.clone());
        assert_eq!(s.get(&format!("{path}/usage")), usage);
        let row = only(&usage);
        assert_eq!(row["license_id"], id(&first));
        assert_eq!(row["allocated_credits"], 10);
        assert_eq!(row["consumed_credits"], 7);
        assert_eq!(row["remaining_credits"], 3);
        let all = s.read(
            "get_license_usage_by_type",
            json!({"subscription_id":id(&sub),"license_type_id":id(&kind),
            "group_by":"day","start_date":"2026-03-01","end_date":"2026-03-02"}),
        );
        assert_eq!(
            s.get(&format!(
                "/licenses/usage?{query}&group_by=day&start_date=2026-03-01&end_date=2026-03-02"
            )),
            all
        );
        assert_eq!(only(&all)["allocated_credits"], 20);
        assert_eq!(only(&all)["consumed_credits"], 7);
        assert_eq!(only(&all)["remaining_credits"], 13);

        let stopped = s.edit("deactivate_license", by_id.clone());
        assert_eq!(stopped["end_date"], DAY);
        assert_eq!(s.get(&path), stopped);
        s.advance(DAY);
        let inactive = s.read("fetch_license", by_id);
        assert_eq!(inactive["status"], "inactive");
        assert_eq!(s.get(&path), inactive);
        assert_eq!(
            s.get(&format!("/licenses/{}", id(&second)))["status"],
            "active"
        );
    });
}
