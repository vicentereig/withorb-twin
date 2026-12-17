//! Synthetic, offline deliveries from the service's scoped outbox. Only
//! notifications_delivery_only uses private event input for absent producers.
use super::*;
use control::Client;
use receiver::Recorder;
use std::collections::BTreeMap;

const TOMORROW: &str = "2026-03-02T00:00:00Z";
const EXPANDED: &str = "https://expanded.example.invalid/notifications";
const STANDARD: &str = "https://standard.example.invalid/notifications";

fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap()
}

static VALIDATOR: LazyLock<jsonschema::Validator> = LazyLock::new(|| {
    let mut schema =
        json!({"properties":{}, "additionalProperties":false,"components":API["components"]});
    for (name, hook) in API["webhooks"].as_object().unwrap() {
        schema["properties"][name] =
            hook["post"]["requestBody"]["content"]["application/json"]["schema"].clone();
    }
    // Same nullable legacy discount exception as the HTTP and webhook validators.
    schema["components"]["schemas"]["DEPRECATED_InvoiceLevelDiscount"]["type"] = json!("object");
    jsonschema::options()
        .should_validate_formats(true)
        .build(&schema)
        .unwrap()
});

struct Endpoint {
    recorder: Recorder,
    secret: String,
    style: &'static str,
}

struct Run {
    client: Client,
    at: &'static str,
    trace: Vec<Value>,
    endpoints: BTreeMap<String, Endpoint>,
    seen: usize,
}

fn paired(wire: &str) -> bool {
    API["webhooks"].get(format!("{wire}.standard")).is_some()
}

impl Run {
    fn repeat(name: &'static str, settings: Value, wires: &[&str], scenario: fn(&mut Self)) {
        let client = Client::launch(
            None,
            json!({"run":name,"account":"synthetic","mode":"test"}),
        );
        let ready =
            client.ok(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
        client.ok(json!({"op":"checkpoint","label":"clean"}));
        let mut s = Self {
            client,
            at: START,
            trace: vec![],
            endpoints: BTreeMap::new(),
            seen: 0,
        };
        let execute = |s: &mut Self| {
            s.at = START;
            s.seen = 0;
            s.trace
                .push(super::step("fixture", START, &ready["fingerprint"], None));
            assert_eq!(s.get("/ping")["response"], "pong");
            s.attach(wires);
            scenario(s);
            assert!(s.deliveries().is_empty());
            s.endpoints.clear();
            std::mem::take(&mut s.trace)
        };
        let first = execute(&mut s);
        s.client.ok(json!({"op":"restore","label":"clean"}));
        audit::compare(name, &first, &execute(&mut s)).unwrap();
        audit::finish(name, &first).unwrap();
    }

    fn attach(&mut self, wires: &[&str]) {
        let summaries: Vec<_> = wires.iter().copied().filter(|w| paired(w)).collect();
        for (style, url, types) in [
            ("expanded", EXPANDED, wires),
            ("standard", STANDARD, &summaries),
        ] {
            if types.is_empty() {
                continue;
            }
            let endpoint = self.post(
                "/webhook_endpoints",
                json!({"url":url,"payload_style":style,"enabled_event_types":types}),
            );
            assert_eq!(endpoint["payload_style"], style);
            assert_eq!(endpoint["enabled"], true);
            let receiver = Endpoint {
                recorder: Recorder::attach(&self.client, url, []),
                secret: endpoint["secret"].as_str().unwrap().to_owned(),
                style,
            };
            assert!(
                self.endpoints
                    .insert(id(&endpoint).to_owned(), receiver)
                    .is_none()
            );
        }
    }

    fn call(&mut self, method: &str, path: &str, body: Value, status: u16) -> Value {
        let actual = path
            .split('?')
            .next()
            .unwrap()
            .split('/')
            .collect::<Vec<_>>();
        let mut matches =
            API["paths"]
                .as_object()
                .unwrap()
                .iter()
                .filter_map(|(pattern, methods)| {
                    let op = methods.get(method.to_ascii_lowercase())?["operationId"].as_str()?;
                    let parts: Vec<_> = pattern.split('/').collect();
                    (parts.len() == actual.len()
                        && parts
                            .iter()
                            .zip(&actual)
                            .all(|(p, a)| p.starts_with('{') || p == a))
                    .then_some(op)
                });
        let op = matches.next().expect("unmapped route");
        assert!(matches.next().is_none(), "ambiguous route");
        let reply = self.client.twin.call(
            path,
            common::Options {
                method,
                body: (!body.is_null()).then_some(body),
                ..Default::default()
            },
        );
        assert_eq!(reply.status, status, "{op}");
        assert!((200..300).contains(&reply.status));
        let mut normalized = reply.body.clone();
        if op == "create-webhook-endpoint" {
            assert!(
                normalized
                    .as_object_mut()
                    .unwrap()
                    .remove("secret")
                    .is_some()
            );
        }
        self.trace.push(super::step(
            op,
            self.at,
            &json!([reply.status, normalized]),
            Some("HTTP"),
        ));
        reply.body
    }
    fn post(&mut self, path: &str, body: Value) -> Value {
        self.call("POST", path, body, 201)
    }
    fn ok(&mut self, path: &str, body: Value) -> Value {
        self.call("POST", path, body, 200)
    }
    fn get(&mut self, path: &str) -> Value {
        self.call("GET", path, Value::Null, 200)
    }
    fn put(&mut self, path: &str, body: Value) -> Value {
        self.call("PUT", path, body, 200)
    }
    fn control(&mut self, cmd: Value) -> Value {
        let reply = self.client.ok(cmd.clone());
        self.trace.push(super::step(
            cmd["op"].as_str().unwrap(),
            self.at,
            &json!([cmd, reply]),
            None,
        ));
        reply
    }
    fn advance(&mut self, to: &'static str) {
        self.at = to;
        self.control(json!({"op":"advance","to":to}));
    }

    // Read the service's completed attempts in order. A successful response,
    // a matching capture, and an independently checked raw-body HMAC are all
    // required before attributing a delivery to its observed schema.
    fn deliveries(&mut self) -> BTreeMap<String, Value> {
        self.control(json!({"op":"drain","limit":200}));
        let report = self.client.inspect();
        let attempts = report["attempts"].as_array().unwrap();
        let mut messages = BTreeMap::new();
        for a in &attempts[self.seen..] {
            // The runtime also records internal callbacks without an HTTP endpoint.
            let Some(endpoint_id) = a["endpoint_id"].as_str() else {
                continue;
            };
            let endpoint = &self.endpoints[endpoint_id];
            let capture = endpoint.recorder.next();
            let body = capture.checked(&endpoint.secret);
            let wire = body["type"].as_str().unwrap();
            assert_eq!(a["status"], 204);
            assert_eq!(a["outcome"], "success");
            assert_eq!(a["number"], 1);
            assert_eq!(a["id"], id(&body));
            assert_eq!(a["at"], self.at);
            assert_eq!(capture.timestamp, self.at.replace('Z', ".000Z"));
            assert_eq!(body["created_at"], self.at);
            assert_eq!(body["payload_style"], endpoint.style);
            let key = if endpoint.style == "standard" {
                format!("{wire}.standard")
            } else {
                wire.to_owned()
            };
            assert!(
                VALIDATOR.is_valid(&json!({key.clone():body})),
                "invalid {key}"
            );
            self.trace.push(super::step(
                &key,
                &capture.timestamp,
                &json!([a, body]),
                Some("Webhook"),
            ));
            assert!(
                messages.insert(key.clone(), body).is_none(),
                "duplicate {key}"
            );
        }
        self.seen = attempts.len();
        for endpoint in self.endpoints.values() {
            endpoint.recorder.empty();
        }
        for (key, body) in &messages {
            if let Some(wire) = key.strip_suffix(".standard") {
                let expanded = &messages[wire];
                let mut summary = expanded.clone();
                summary["payload_style"] = json!("standard");
                let fields = &API["components"]["schemas"]["InvoiceSummary"]["properties"];
                summary["invoice"]
                    .as_object_mut()
                    .unwrap()
                    .retain(|k, _| fields.get(k).is_some());
                assert!(expanded["invoice"]["line_items"].is_array());
                assert!(body["invoice"].get("line_items").is_none());
                assert!(body == &summary, "projection {key}");
            } else if paired(key) {
                assert!(messages.contains_key(&format!("{key}.standard")));
            }
        }
        // Each standard projection has been verified against its expanded peer.
        messages.retain(|key, _| !key.ends_with(".standard"));
        messages
    }

    fn customer(&mut self) -> Value {
        self.post("/customers",json!({"name":"Synthetic","external_customer_id":"buyer","email":"a@example.invalid","currency":"USD"}))
    }
    fn item(&mut self) -> Value {
        self.post("/items", json!({"name":"Seats"}))
    }
    fn invoice(&mut self, item: &Value, issue: bool, collect: bool) -> Value {
        let doc=self.post("/invoices",json!({"external_customer_id":"buyer","currency":"USD","invoice_date":"2026-03-01",
            "will_auto_issue":issue,"net_terms":0,"auto_collection":collect,
            "line_items":[{"item_id":id(item),"name":"Seats","quantity":2,"start_date":"2026-03-01","end_date":"2026-04-01","model_type":"unit","unit_config":{"unit_amount":"6"}}]}));
        assert_eq!(doc["total"], "12.00");
        doc
    }
    fn adjustment(&mut self, invoice: &Value) -> Value {
        let note=self.post("/credit_notes",json!({"reason":"order_change","line_items":[{"invoice_line_item_id":invoice["line_items"][0]["id"],"amount":"2.00"}]}));
        assert_eq!(note["type"], "adjustment");
        assert_eq!(note["total"], "2.00");
        assert_eq!(self.get(&invoice_path(invoice))["amount_due"], "10.00");
        note
    }
}

fn invoice_path(doc: &Value) -> String {
    format!("/invoices/{}", id(doc))
}

#[test]
fn customer_balances_and_thresholds() {
    const NAME: &str = "notifications_customers";
    Run::repeat(
        NAME,
        json!({}),
        &[
            "customer.created",
            "customer.edited",
            "customer.balance_transaction_created",
            "customer.credit_ledger_incremented",
            "customer.credit_balance_dropped",
            "customer.credit_balance_depleted",
            "customer.credit_balance_recovered",
        ],
        customers,
    );
}

fn customers(s: &mut Run) {
    let c = s.customer();
    let path = format!("/customers/{}", id(&c));
    let edit = json!({"name":"Updated"});
    let updated = s.put(&path, edit.clone());
    assert_eq!(s.put(&path, edit), updated);
    let cash = s.ok(
        &format!("{path}/balance_transactions"),
        json!({"type":"increment","amount":"3"}),
    );
    assert_eq!(s.get(&path)["balance"], "3.00");
    let ledger = format!("{path}/credits/ledger_entry");
    let balance = format!("{path}/credits/balance");
    let grant = s.post(&ledger, json!({"entry_type":"increment","amount":11}));
    let batch = s.deliveries();
    assert_eq!(batch["customer.created"]["customer"], c);
    assert_eq!(batch["customer.edited"]["customer"], updated);
    assert_eq!(
        batch["customer.edited"]["properties"]["previous_attributes"]["name"],
        "Synthetic"
    );
    assert_eq!(
        batch["customer.balance_transaction_created"]["properties"]["balance_transaction"],
        cash
    );
    let block = &batch["customer.credit_ledger_incremented"]["properties"]["block"];
    assert_eq!(block["id"], grant["credit_block"]["id"]);
    assert_eq!(block["balance"], "11");
    let alerts = format!("/alerts/customer_id/{}", id(&c));
    for kind in [
        "credit_balance_dropped",
        "credit_balance_depleted",
        "credit_balance_recovered",
    ] {
        let mut rule = json!({"type":kind,"currency":"credits"});
        if kind == "credit_balance_dropped" {
            rule["thresholds"] = json!([{"value":10}]);
        }
        assert_eq!(s.post(&alerts, rule)["type"], kind);
    }
    for (op, amount, left, kind) in [
        ("decrement", 1, 10, ""),
        ("decrement", 1, 9, "credit_balance_dropped"),
        ("decrement", 9, 0, "credit_balance_depleted"),
        ("increment", 5, 5, "credit_balance_recovered"),
    ] {
        s.post(&ledger, json!({"entry_type":op,"amount":amount}));
        assert_eq!(s.get(&balance)["balance"], left);
        let batch = s.deliveries();
        if kind.is_empty() {
            assert!(batch.is_empty());
            continue;
        }
        let alert = &batch[&format!("customer.{kind}")];
        assert_eq!(alert["customer"]["id"], id(&c));
        assert_eq!(alert["properties"]["alert_configuration"]["type"], kind);
        if left == 9 {
            assert_eq!(alert["properties"]["balance_threshold"], "10");
        }
        if left == 5 {
            assert_eq!(
                batch["customer.credit_ledger_incremented"]["properties"]["block"]["balance"],
                "5"
            );
        }
    }
    assert_eq!(s.get(&path)["balance"], "3.00");
}

#[test]
fn seller_and_usage_history() {
    const NAME: &str = "notifications_history";
    Run::repeat(
        NAME,
        json!({}),
        &[
            "billing_entity.created",
            "billing_entity.edited",
            "billing_entity.archived",
            "billable_metric.edited",
            "event.unmatched_event",
            "ingestion.unmatched_customer_ids",
            "backfill.reflected",
            "backfill.reverted",
        ],
        history,
    );
}

fn history(s: &mut Run) {
    let entity = s.post(
        "/account/billing_entities",
        json!({"name":"A","legal_name":"Alpha","address":{"country":"DE","line1":"Street"}}),
    );
    let path = format!("/account/billing_entities/{}", id(&entity));
    let edited = s.put(&path, json!({"name":"B"}));
    let archived = s.ok(&format!("{path}/archive"), Value::Null);
    assert_eq!(archived["status"], "archived");
    let item = s.item();
    let metric=s.post("/metrics",json!({"name":"Calls","item_id":id(&item),"description":null,"sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}));
    let revised = s.put(
        &format!("/metrics/{}", id(&metric)),
        json!({"name":"Requests"}),
    );
    assert_eq!(revised["name"], "Requests");
    let batch = s.deliveries();
    for (wire, doc) in [
        ("billing_entity.created", entity),
        ("billing_entity.edited", edited),
        ("billing_entity.archived", archived),
    ] {
        assert_eq!(batch[wire]["billing_entity"], doc);
    }
    assert_eq!(
        batch["billing_entity.edited"]["properties"]["previous_attributes"]["name"],
        "A"
    );
    assert_eq!(batch["billable_metric.edited"]["billable_metric"], revised);
    assert_eq!(
        batch["billable_metric.edited"]["properties"]["previous_attributes"]["name"],
        "Calls"
    );

    let event = |key: &str, n: u64| json!({"external_customer_id":"buyer","event_name":"calls","timestamp":START,"idempotency_key":key,"properties":{"units":n}});
    let intake = json!({"events":[event("original",7)]});
    for _ in 0..2 {
        assert_eq!(
            s.ok("/ingest", intake.clone())["validation_failed"],
            json!([])
        );
    }
    let batch = s.deliveries();
    let missing = &batch["event.unmatched_event"]["properties"]["event"];
    assert_eq!(missing["idempotency_key"], "original");
    assert_eq!(missing["properties"]["units"], 7);
    assert_eq!(
        batch["ingestion.unmatched_customer_ids"]["properties"]["external_customer_ids"],
        json!(["buyer"])
    );
    s.customer();
    s.advance("2026-03-03T00:00:00Z");
    let window =
        json!({"external_customer_id":"buyer","timeframe_start":START,"timeframe_end":TOMORROW});
    let bf = s.ok("/events/backfills", window);
    let path = format!("/events/backfills/{}", id(&bf));
    assert_eq!(
        s.ok(
            &format!("/ingest?backfill_id={}", id(&bf)),
            json!({"events":[event("replacement",9)]})
        )["validation_failed"],
        json!([])
    );
    for (action, status, active_units) in [("close", "reflected", 9), ("revert", "reverted", 7)] {
        s.ok(&format!("{path}/{action}"), Value::Null);
        let batch = s.deliveries();
        let actual = s.get(&path);
        assert_eq!(actual["status"], status);
        assert_eq!(batch[&format!("backfill.{status}")]["backfill"], actual);
        let history=s.ok("/events/search",json!({"event_ids":["original","replacement"],"timeframe_start":START,"timeframe_end":TOMORROW}));
        let rows = history["data"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for row in rows {
            assert_eq!(
                row["deprecated"],
                row["properties"]["units"] != active_units
            );
        }
        assert_eq!(rows.iter().filter(|v| v["deprecated"] == false).count(), 1);
    }
}

#[test]
fn invoicing_and_manual_receipts() {
    const NAME: &str = "notifications_invoices";
    Run::repeat(
        NAME,
        json!({}),
        &[
            "invoice.invoice_date_elapsed",
            "invoice.edited",
            "invoice.issued",
            "invoice.issued_summary",
            "credit_note.issued",
            "credit_note.marked_as_void",
            "invoice.manually_marked_as_paid",
            "invoice.manually_marked_as_void",
        ],
        invoices,
    );
}

fn invoices(s: &mut Run) {
    s.customer();
    let item = s.item();
    let draft = s.invoice(&item, false, false);
    let path = invoice_path(&draft);
    let mut edited = s.put(&path, json!({"metadata":{"batch":"march"}}));
    // The edit event also carries the effective terms from the invoice settings.
    edited["net_terms"] = json!(0);
    let issued = s.ok(&format!("{path}/issue"), Value::Null);
    assert_eq!(issued["status"], "issued");
    let batch = s.deliveries();
    let elapsed = &batch["invoice.invoice_date_elapsed"];
    assert_eq!(elapsed["invoice"]["id"], id(&draft));
    assert_eq!(elapsed["properties"]["invoice_date"], START);
    assert_eq!(batch["invoice.edited"]["invoice"], edited);
    assert_eq!(
        batch["invoice.edited"]["properties"]["previous_attributes"]["metadata"],
        json!({})
    );
    assert_eq!(batch["invoice.issued"]["invoice"], issued);
    let summary = &batch["invoice.issued_summary"]["invoice"];
    assert_eq!(summary["id"], id(&issued));
    assert_eq!(summary["amount_due"], "12.00");
    assert!(summary.get("line_items").is_none());
    let note = s.adjustment(&issued);
    assert_eq!(
        s.control(json!({"op":"payment","action":{"kind":"void_adjustment","note":id(&note)}}))["applied"],
        true
    );
    let voided = s.get(&format!("/credit_notes/{}", id(&note)));
    assert_eq!(voided["voided_at"], START);
    assert_eq!(s.get(&path)["amount_due"], "12.00");
    let paid = s.ok(
        &format!("{path}/mark_paid"),
        json!({"payment_received_date":"2026-02-28"}),
    );
    assert_eq!(paid["payment_received_at"], "2026-02-28T00:00:00Z");
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["payment_attempts"], json!([]));
    let batch = s.deliveries();
    assert_eq!(batch["credit_note.issued"]["credit_note"], note);
    assert_eq!(batch["credit_note.marked_as_void"]["credit_note"], voided);
    assert_eq!(batch["invoice.manually_marked_as_paid"]["invoice"], paid);
    assert_eq!(
        batch["invoice.manually_marked_as_paid"]["properties"]["payment_received_date"],
        paid["payment_received_at"]
    );
    let second = s.invoice(&item, true, false);
    let void = s.ok(&format!("{}/void", invoice_path(&second)), Value::Null);
    assert_eq!(void["status"], "void");
    let batch = s.deliveries();
    assert_eq!(batch["invoice.issued"]["invoice"]["id"], id(&second));
    assert_eq!(batch["invoice.manually_marked_as_void"]["invoice"], void);
    assert_eq!(s.get(&path), paid);
}

#[test]
fn declined_then_processing_then_paid() {
    const NAME: &str = "notifications_collection";
    let settings = json!({"providers":{"payments":{"outcomes":{"pm1":["declined","processing"]}},
        "stripe":{"methods":{"legacy":{"cus":[{"external_payment_method_id":"pm1","payment_method_type":"card","default":true}]}}}}});
    Run::repeat(
        NAME,
        settings,
        &[
            "invoice.payment_failed",
            "invoice.payment_processing",
            "invoice.payment_succeeded",
            "invoice.dunning_schedule_created",
            "invoice.dunning_schedule_step_executed",
            "invoice.dunning_schedule_ended",
            "invoice.automation_schedule_step_executed",
        ],
        collection,
    );
}

fn collection(s: &mut Run) {
    let c = s.customer();
    let path = format!("/customers/{}", id(&c));
    s.put(
        &path,
        json!({"payment_provider":"stripe_charge","payment_provider_id":"cus"}),
    );
    s.call(
        "POST",
        &format!("{path}/sync_payment_methods_from_gateway"),
        Value::Null,
        204,
    );
    let item = s.item();
    let doc = s.invoice(&item, true, true);
    let path = invoice_path(&doc);
    let declined = s.get(&path);
    assert_eq!(declined["payment_attempts"][0]["succeeded"], false);
    assert_eq!(declined["auto_collection"]["next_attempt_at"], TOMORROW);
    let failed = s.deliveries();
    assert_eq!(failed["invoice.payment_failed"]["invoice"], declined);
    let created = &failed["invoice.dunning_schedule_created"]["properties"];
    assert_eq!(created["dunning_schedule"]["invoice_id"], id(&doc));
    assert_eq!(created["dunning_schedule"]["status"], "active");
    assert_eq!(created["dunning_steps"][0]["timestamp"], TOMORROW);
    s.advance(TOMORROW);
    let pending = s.get(&path);
    assert_eq!(pending["status"], "issued");
    let attempt = &pending["payment_attempts"][0];
    let tx = &attempt["payment_provider_id"];
    assert!(tx.is_string());
    let batch = s.deliveries();
    let processing = &batch["invoice.payment_processing"];
    assert_eq!(processing["properties"]["payment_provider_id"], *tx);
    assert_eq!(processing["invoice"]["payment_attempts"][0], *attempt);
    let action = &batch["invoice.automation_schedule_step_executed"]["properties"]["actions"][0];
    assert_eq!(action["action_type"], "retry_payment");
    assert_eq!(action["amount_attempted"], "12.00");
    assert_eq!(action["payment_transaction_record_id"], id(attempt));
    let retry = &batch["invoice.dunning_schedule_step_executed"]["properties"]["dunning_step"];
    assert_eq!(retry["step_number"], 1);
    assert_eq!(retry["status"], "executed");
    assert_eq!(retry["execution_time"], TOMORROW);
    let settlement = json!({"op":"payment","action":{"kind":"settlement","transaction":tx,"received":TOMORROW,"success":true}});
    assert_eq!(s.control(settlement.clone())["applied"], true);
    assert_eq!(s.control(settlement)["applied"], false);
    let paid = s.get(&path);
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["payment_received_at"], TOMORROW);
    let attempts = paid["payment_attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2);
    assert_eq!(
        attempts.iter().filter(|a| a["succeeded"] == true).count(),
        1
    );
    assert_eq!(attempts[0]["amount"], "12.00");
    let batch = s.deliveries();
    assert_eq!(
        batch["invoice.payment_succeeded"]["properties"]["payment_provider_transaction_id"],
        *tx
    );
    assert_eq!(
        batch["invoice.payment_succeeded"]["invoice"]["payment_attempts"],
        paid["payment_attempts"]
    );
    let ended = &batch["invoice.dunning_schedule_ended"]["properties"];
    assert_eq!(ended["dunning_schedule"]["status"], "paid");
    assert_eq!(ended["dunning_steps"][0], *retry);
    s.advance("2026-03-11T00:00:00Z");
    assert_eq!(s.get(&path), paid);
}

impl Run {
    fn provider(&mut self, action: Value) -> Value {
        self.control(json!({"op":"provider","action":action}))
    }
    fn map_product(&mut self, item: &Value, destination: &str) {
        let updated=self.put(&format!("/items/{}",id(item)),json!({"external_connections":[{"external_connection_name":destination,"external_entity_id":"sku"}]}));
        assert_eq!(
            updated["external_connections"][0]["external_entity_id"],
            "sku"
        );
    }
    fn job(&mut self, kind: &str, resource: &Value) -> Value {
        let status = self.provider(json!({"kind":"status"}));
        let mut jobs = status["jobs"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|j| j["kind"] == kind && j["resource"] == id(resource));
        let job = jobs.next().unwrap();
        assert!(jobs.next().is_none());
        job.clone()
    }
    fn retry(&mut self, job: &Value) {
        assert_eq!(job["acknowledged"], false);
        assert_eq!(job["attempts"][0]["outcome"], "rejected");
        assert_eq!(
            self.provider(json!({"kind":"retry","operation":id(job)}))["applied"],
            true
        );
    }
}

#[test]
fn product_repair_and_external_invoice_retry() {
    const NAME: &str = "notifications_sync";
    let settings = json!({"providers":{"adapters":{"outcomes":{"stripe_invoice":{"external_invoice":["rejected","accepted"]}}}}});
    Run::repeat(
        NAME,
        settings,
        &[
            "invoice.issue_failed",
            "invoice.sync_failed",
            "invoice.sync_succeeded",
        ],
        sync,
    );
}

fn sync(s: &mut Run) {
    s.post("/customers",json!({"name":"Synthetic","external_customer_id":"buyer","email":"a@example.invalid","currency":"USD","payment_provider":"stripe_invoice","payment_provider_id":"cus_synthetic"}));
    let item = s.item();
    let draft = s.invoice(&item, true, false);
    let path = invoice_path(&draft);
    assert_eq!(draft["status"], "draft");
    assert_eq!(draft["issue_failed_at"], START);
    let batch = s.deliveries();
    assert_eq!(
        batch["invoice.issue_failed"]["properties"]["reason"],
        "Calculation failed"
    );
    assert_eq!(batch["invoice.issue_failed"]["invoice"], draft);
    assert_eq!(s.provider(json!({"kind":"status"}))["jobs"], json!([]));
    s.map_product(&item, "stripe");
    let batch = s.deliveries();
    let rejected = s.get(&path);
    assert_eq!(rejected["status"], "issued");
    assert_eq!(rejected["sync_failed_at"], START);
    let job = s.job("external_invoice", &draft);
    let failure = &batch["invoice.sync_failed"];
    assert_eq!(failure["invoice"], rejected);
    assert_eq!(failure["id"], job["attempts"][0]["event"]);
    s.retry(&job);
    let batch = s.deliveries();
    let synced = s.get(&path);
    let job = s.job("external_invoice", &draft);
    assert_eq!(job["acknowledged"], true);
    assert_eq!(job["attempts"].as_array().unwrap().len(), 2);
    assert_eq!(job["attempts"][1]["outcome"], "accepted");
    let success = &batch["invoice.sync_succeeded"];
    assert_eq!(success["id"], job["attempts"][1]["event"]);
    assert_eq!(success["invoice"], synced);
    assert_eq!(success["properties"]["payment_provider"], "stripe_invoice");
    assert_eq!(synced["status"], "synced");
    assert_eq!(synced["amount_due"], "12.00");
    assert_eq!(synced["payment_attempts"], json!([]));
}

#[test]
fn accounting_dependencies_and_partial_transfer() {
    const NAME: &str = "notifications_accounting";
    let settings = json!({"providers":{"adapters":{"export_capacity":1,"accounting":{"netsuite":{"create_customers":true}},
        "outcomes":{"netsuite":{"customer":["rejected","accepted"],"invoice":["rejected","accepted"],"credit_note":["rejected","accepted"]}}}}});
    Run::repeat(
        NAME,
        settings,
        &[
            "customer.accounting_sync_failed",
            "customer.accounting_sync_succeeded",
            "invoice.accounting_sync_failed",
            "invoice.accounting_sync_succeeded",
            "credit_note.accounting_sync_failed",
            "credit_note.accounting_sync_succeeded",
            "data_exports.transfer_error",
            "data_exports.transfer_success",
        ],
        accounting,
    );
}

fn accounting(s: &mut Run) {
    let customer = s.customer();
    let item = s.item();
    s.map_product(&item, "netsuite");
    let doc = s.invoice(&item, true, false);
    let note = s.adjustment(&doc);
    let invoice = s.get(&invoice_path(&doc));
    assert_eq!(s.provider(json!({"kind":"sweep"}))["applied"], true);
    let mut batch = s.deliveries();
    // Each child should attempt its first write only after its parent is accepted.
    for (kind, source) in [
        ("customer", &customer),
        ("invoice", &invoice),
        ("credit_note", &note),
    ] {
        let rejected = s.job(kind, source);
        assert_eq!(rejected["attempts"].as_array().unwrap().len(), 1);
        let failure = batch
            .remove(&format!("{kind}.accounting_sync_failed"))
            .unwrap();
        assert!(batch.is_empty());
        s.retry(&rejected);
        batch = s.deliveries();
        let accepted = s.job(kind, source);
        assert_eq!(accepted["acknowledged"], true);
        let attempts = accepted["attempts"].as_array().unwrap();
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[1]["outcome"], "accepted");
        let success = batch
            .remove(&format!("{kind}.accounting_sync_succeeded"))
            .unwrap();
        assert_eq!(failure["properties"]["failure_reason"], "Rejected");
        for (event, attempt, status) in [
            (&failure, &attempts[0], "failed"),
            (&success, &attempts[1], "synced"),
        ] {
            assert_eq!(event["id"], attempt["event"]);
            assert_eq!(event["properties"]["connection_type"], "netsuite");
            assert!(event[kind] == *source, "{kind} snapshot");
            let record = &event["accounting_sync_record"];
            assert_eq!(record["id"], id(attempt));
            assert_eq!(record["status"], status);
            assert_eq!(record["record_type"], kind);
            assert_eq!(record["customer_id"], id(&customer));
            assert_eq!(record[format!("{kind}_id")], id(source));
        }
    }
    assert!(batch.is_empty());
    assert_eq!(s.get(&invoice_path(&doc)), invoice);
    // Interrupted staging leaves both invoice metadata and line billing to retry.
    for (limit, wire, rows) in [
        (Some(1), "data_exports.transfer_error", 1),
        (None, "data_exports.transfer_success", 2),
    ] {
        let transfer=s.provider(json!({"kind":"transfer","models":["invoice_metadata","invoice_line_item_billing"],"destination":"s3","fail_after":limit}));
        assert_eq!(transfer["success"], limit.is_none());
        let batch = s.deliveries();
        let event = &batch[wire];
        assert_eq!(event["id"], transfer["event"]);
        assert_eq!(event["properties"], transfer["properties"]);
        assert_eq!(event["properties"]["rows_transferred"], rows);
        if limit.is_some() {
            assert_eq!(event["properties"]["transfer_blamed_party"], "destination");
        }
    }
}

// These six event types (eight schemas) lack business producers. Supply only
// event-specific fields to the private control socket. The service must still
// render, sign and deliver every envelope and accept the receiver's response.
// This scenario verifies transport and snapshot fidelity only.
#[test]
fn signed_delivery_without_business_producers() {
    const NAME: &str = "notifications_delivery_only";
    Run::repeat(
        NAME,
        json!({}),
        &[
            "credit_block.accounting_sync_failed",
            "credit_block.accounting_sync_succeeded",
            "invoice.cost_data_exported",
            "invoice.dunning_schedule_reset",
            "invoice.undo_mark_as_paid",
            "invoice_due_date_recalculation.canceled",
        ],
        delivery_only,
    );
}

fn delivery_only(s: &mut Run) {
    let c = s.customer();
    let grant = s.post(
        &format!("/customers/{}/credits/ledger_entry", id(&c)),
        json!({"entry_type":"increment","amount":7}),
    );
    let block_path = format!("/credit_blocks/{}", id(&grant["credit_block"]));
    let block = s.get(&block_path);
    assert_eq!(block["balance"], 7);
    let mut dump = block.clone();
    for field in ["balance", "maximum_initial_balance"] {
        dump[field] = json!(block[field].to_string());
    }
    let item = s.item();
    let doc = s.invoice(&item, true, false);
    assert_eq!(doc["amount_due"], "12.00");
    assert_eq!(doc["status"], "issued");
    let publish = |s: &mut Run, wire: &str, fields: Value| {
        let result = s.control(json!({"op":"webhook","event_type":wire,"fields":fields}));
        let batch = s.deliveries();
        let body = &batch[wire];
        assert_eq!(body["id"], result["event_id"]);
        for (key, value) in fields.as_object().unwrap() {
            assert_eq!(body.get(key), Some(value), "{wire}.{key}");
        }
    };
    for (wire, status) in [
        ("credit_block.accounting_sync_failed", "failed"),
        ("credit_block.accounting_sync_succeeded", "synced"),
    ] {
        let mut props = json!({"connection_type":"netsuite"});
        if status == "failed" {
            props["failure_reason"] = json!("Missing mapping");
        }
        publish(
            s,
            wire,
            json!({"block":dump,"accounting_sync_record":{"id":format!("record_{status}"),"record_type":"block","sync_action":"create","customer_id":id(&c),"block_id":id(&block),"status":status},"properties":props}),
        );
    }
    publish(
        s,
        "invoice.cost_data_exported",
        json!({"invoice":id(&doc),"properties":{"exported_date":START,"s3_bucket":"synthetic","s3_key":"costs/march.jsonl"}}),
    );
    let schedule = |status: &str, end: Option<&str>| json!({"invoice_id":id(&doc),"status":status,"start_time":START,"completion_time":end,"created_at":START,"modified_at":START});
    publish(
        s,
        "invoice.dunning_schedule_reset",
        json!({"invoice":doc,"properties":{"previous_schedule":schedule("canceled",Some(START)),"dunning_schedule":schedule("active",None)}}),
    );
    publish(
        s,
        "invoice.undo_mark_as_paid",
        json!({"invoice":doc,"properties":{}}),
    );
    s.advance(TOMORROW);
    publish(
        s,
        "invoice_due_date_recalculation.canceled",
        json!({"properties":{"started_at":START,"canceled_at":TOMORROW}}),
    );
    // Sending notifications alone must never mutate money, terms or attempts.
    assert_eq!(s.get(&invoice_path(&doc)), doc);
    assert_eq!(s.get(&block_path), block);
}
