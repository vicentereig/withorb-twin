//! Offline billing and alert evidence from the public loopback API.
use super::*;
use control::Client;
use receiver::Recorder;

const HOOKS: &str = "/webhook_endpoints";
const URL: &str = "https://billing.example.invalid/alerts";
const DROP: &str = "customer.credit_balance_dropped";
const USAGE: &str = "subscription.usage_exceeded";

fn id(v: &Value) -> &str {
    v["id"].as_str().expect("resource ID")
}

// Resolve the actual method and path against the pin. In particular, literal
// /invoices/summary and /invoices/upcoming take precedence over an invoice ID.
fn operation(method: &str, path: &str) -> &'static str {
    let path = path.split('?').next().unwrap();
    let method = method.to_ascii_lowercase();
    let paths = API["paths"].as_object().unwrap();
    if let Some(op) = paths.get(path).and_then(|v| v.get(&method)) {
        return op["operationId"].as_str().unwrap();
    }
    let mut matched = paths.iter().filter_map(|(template, methods)| {
        let op = methods.get(&method)?;
        let mut parts = path.split('/');
        for part in template.split('/') {
            let actual = parts.next()?;
            if !part.starts_with('{') && actual != part {
                return None;
            }
        }
        parts
            .next()
            .is_none()
            .then(|| op["operationId"].as_str().unwrap())
    });
    let op = matched.next().expect("unknown route");
    assert!(matched.next().is_none(), "ambiguous route");
    op
}

struct Run {
    client: Client,
    trace: Vec<Value>,
}

fn repeat(name: &'static str, settings: Value, scenario: impl Fn(&mut Run)) {
    let client = Client::launch(
        None,
        json!({"run":name,"account":"synthetic","mode":"test"}),
    );
    let ready = client.ok(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
    let mut fixture = client.twin.startup["fixture"].clone();
    if settings["providers"].is_object() {
        fixture["settings"] = json!([{}, {}, settings["providers"]]);
    }
    let digest = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&fixture).unwrap())
    );
    assert_eq!(ready["fingerprint"], digest);
    client.ok(json!({"op":"checkpoint","label":"clean"}));
    let mut s = Run {
        client,
        trace: vec![],
    };
    let execute = |s: &mut Run| {
        s.trace
            .push(super::step("fixture", START, &ready["fingerprint"], None));
        assert_eq!(s.get("/ping")["response"], "pong");
        scenario(s);
        std::mem::take(&mut s.trace)
    };
    let first = execute(&mut s);
    s.client.ok(json!({"op":"restore","label":"clean"}));
    audit::compare(name, &first, &execute(&mut s)).unwrap();
    audit::finish(name, &first).unwrap();
}

impl Run {
    fn call(
        &mut self,
        method: &str,
        path: &str,
        body: Value,
        headers: &[(&str, &str)],
        status: u16,
    ) -> common::Reply {
        let op = operation(method, path);
        let reply = self.client.twin.call(
            path,
            common::Options {
                method,
                headers,
                body: (!body.is_null()).then(|| body.clone()),
                ..Default::default()
            },
        );
        assert_eq!(reply.status, status, "{op}");
        if status == 204 {
            assert!(reply.body.is_null());
        }
        let mut normalized = reply.body.clone();
        if op == "create-webhook-endpoint" && status == 201 {
            assert!(
                normalized
                    .as_object_mut()
                    .unwrap()
                    .remove("secret")
                    .is_some_and(|s| s.is_string())
            );
        } else {
            assert!(normalized.get("secret").is_none());
        }
        let replay = reply.headers.contains_key("idempotent-replayed");
        let data = json!([method, path, body, status, normalized, replay]);
        self.trace.push(super::step(
            op,
            START,
            &data,
            (200..300).contains(&reply.status).then_some("HTTP"),
        ));
        reply
    }

    fn get(&mut self, path: &str) -> Value {
        self.call("GET", path, Value::Null, &[], 200).body
    }
    fn create(&mut self, path: &str, body: Value) -> Value {
        self.call("POST", path, body, &[], 201).body
    }
    fn post(&mut self, path: &str, body: Value) -> Value {
        self.call("POST", path, body, &[], 200).body
    }
    fn update(&mut self, path: &str, body: Value) -> Value {
        self.call("PUT", path, body, &[], 200).body
    }
    fn delete(&mut self, path: &str) {
        self.call("DELETE", path, Value::Null, &[], 204);
    }
    fn customer(&mut self) -> Value {
        let customer = self.create(
            "/customers",
            json!({"name":"Billing","email":"a@example.invalid",
            "currency":"USD","external_customer_id":"payer"}),
        );
        assert_eq!(customer["external_customer_id"], "payer");
        customer
    }
    fn invoice(&mut self, auto_issue: bool) -> Value {
        let item = self.create("/items", json!({"name":"Seats"}));
        assert_eq!(item["name"], "Seats");
        let doc = self.create("/invoices",json!({"external_customer_id":"payer","currency":"USD",
            "invoice_date":"2026-03-01","net_terms":30,"will_auto_issue":auto_issue,"auto_collection":false,
            "line_items":[{"item_id":id(&item),"name":"Seats","quantity":2,"start_date":"2026-03-01",
            "end_date":"2026-04-01","model_type":"unit","unit_config":{"unit_amount":"6"}}]}));
        assert_eq!(doc["status"], if auto_issue { "issued" } else { "draft" });
        assert_eq!(doc["currency"], "USD");
        assert_eq!(doc["total"], "12.00");
        assert_eq!(doc["line_items"][0]["quantity"], 2);
        doc
    }

    fn drain(&self) {
        self.client.ok(json!({"op":"drain","limit":200}));
    }

    fn reporting(&mut self, action: Value) -> Value {
        let reply = self.client.ok(json!({"op":"reporting","action":action}));
        // Private journal observations participate in replay, never HTTP coverage.
        self.trace.push(super::step(
            action["kind"].as_str().unwrap(),
            START,
            &json!([action, reply]),
            None,
        ));
        reply
    }

    // Only HTTP operations are claimed here. Bind the economic assertions to
    // real, independently signature-checked bytes without saving signing data.
    fn delivery(&mut self, recorder: &Recorder, endpoint: &Value, event: &str) -> Value {
        self.drain();
        let capture = recorder.next();
        let payload = capture.checked(endpoint["secret"].as_str().unwrap());
        assert_eq!(capture.timestamp, "2026-03-01T00:00:00.000Z");
        assert_eq!(payload["type"], event);
        assert_eq!(payload["payload_style"], "expanded");
        assert!(payload["id"].is_string());
        recorder.empty();
        let inspect = self.client.inspect();
        let mut attempts = inspect["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["endpoint_id"] == endpoint["id"] && a["id"] == payload["id"]);
        let attempt = attempts.next().expect("missing delivery attempt");
        assert!(attempts.next().is_none());
        assert_eq!(attempt["number"], 1);
        assert_eq!(attempt["outcome"], "success");
        assert_eq!(attempt["status"], 204);
        self.trace.push(super::step(
            event,
            START,
            &json!([capture.timestamp, payload, attempt["status"]]),
            None,
        ));
        payload
    }
}

#[test]
fn billing_documents() {
    repeat("billing_documents", json!({}), |s| {
        let customer = s.customer();
        let payer = format!("/customers/{}", id(&customer));
        let draft = s.invoice(false);
        let path = format!("/invoices/{}", id(&draft));
        let line = s.create(
            "/invoice_line_items",
            json!({"invoice_id":id(&draft),"name":"Extra",
            "amount":"3","quantity":2,"start_date":"2026-03-01","end_date":"2026-04-01"}),
        );
        assert_eq!(line["amount"], "3.00");
        let edited = s.get(&path);
        assert_eq!(edited["total"], "15.00");
        assert_eq!(edited["line_items"][1], line);
        s.delete(&format!("{path}/invoice_line_items/{}", id(&line)));
        assert_eq!(s.get(&path), draft);

        let summary = s.post(
            &format!("/invoices/summary/{}/issue", id(&draft)),
            json!({"synchronous":true}),
        );
        assert_eq!(summary["id"], draft["id"]);
        assert_eq!(summary["status"], "issued");
        assert_eq!(summary["amount_due"], "12.00");
        assert_eq!(summary["due_date"], "2026-03-30T00:00:00Z");
        assert!(summary.get("line_items").is_none());
        assert_eq!(s.get("/invoices/summary")["data"], json!([summary]));
        let updated = s.update(&path, json!({"metadata":{"batch":"march"}}));
        assert_eq!(updated["metadata"]["batch"], "march");
        let reset = s.post(&format!("{path}/reset_hosted_invoice_url"), Value::Null);
        assert!(reset["hosted_invoice_url"].is_string());
        assert_ne!(reset["hosted_invoice_url"], updated["hosted_invoice_url"]);
        let pdf = s.post(&format!("{path}/regenerate_invoice_pdf"), Value::Null);
        assert!(pdf["invoice_pdf"].is_string());
        assert_ne!(pdf["invoice_pdf"], reset["invoice_pdf"]);
        assert_eq!(pdf["hosted_invoice_url"], reset["hosted_invoice_url"]);
        assert_eq!(pdf["issued_at"], summary["issued_at"]);
        assert_eq!(pdf["metadata"], updated["metadata"]);
        assert_eq!(s.get(&path), pdf);

        let paid = s.post(
            &format!("{path}/mark_paid"),
            json!({"payment_received_date":"2026-03-01"}),
        );
        assert_eq!(paid["status"], "paid");
        assert_eq!(paid["payment_received_at"], START);
        assert_eq!(paid["paid_at"], START);
        assert_eq!(paid["payment_attempts"], json!([]));
        assert_eq!(s.get(&path), paid);
        let note = json!({"reason":"order_change","line_items":[{
            "invoice_line_item_id":id(&paid["line_items"][0]),"amount":"4"}]});
        let key = &[("Idempotency-Key", "refund")];
        let first = s.call("POST", "/credit_notes", note.clone(), key, 201);
        assert!(!first.headers.contains_key("idempotent-replayed"));
        let refund = first.body;
        assert_eq!(refund["type"], "refund");
        assert_eq!(refund["total"], "4.00");
        let replay = s.call("POST", "/credit_notes", note, key, 201);
        assert_eq!(replay.headers["idempotent-replayed"], "true");
        assert_eq!(replay.body, refund);
        assert_eq!(s.get(&format!("/credit_notes/{}", id(&refund))), refund);
        assert_eq!(s.get("/credit_notes")["data"], json!([refund]));
        assert_eq!(s.get(&payer)["balance"], "4.00");
        let history = format!("{payer}/balance_transactions");
        let credit = s.get(&history);
        assert_eq!(credit["data"].as_array().unwrap().len(), 1);
        assert_eq!(credit["data"][0]["credit_note"]["id"], refund["id"]);
        assert_eq!(credit["data"][0]["amount"], "4.00");

        let next = s.invoice(true);
        assert_eq!(next["amount_due"], "8.00");
        assert_eq!(s.get(&payer)["balance"], "0.00");
        let void = format!("/invoices/{}/void", id(&next));
        let voided = s.post(&void, Value::Null);
        assert_eq!(voided["status"], "void");
        assert_eq!(voided["voided_at"], START);
        s.call("POST", &void, Value::Null, &[], 400);
        assert_eq!(s.get(&payer)["balance"], "4.00");
        let transactions = s.get(&history);
        assert_eq!(transactions["data"].as_array().unwrap().len(), 3);
        assert_eq!(transactions["data"][0]["action"], "return_from_voiding");
        for i in 0..2 {
            let tx = &transactions["data"][i];
            assert_eq!(tx["amount"], "4.00");
            assert_eq!(tx["invoice"]["id"], next["id"]);
            assert_eq!(*tx, voided["customer_balance_transactions"][1 - i]);
        }
    });
}

#[test]
fn billing_receipt() {
    let settings = json!({"providers":{"payments":{"outcomes":{"once":["succeeded"]}}}});
    repeat("billing_receipt", settings, |s| {
        s.customer();
        let draft = s.invoice(false);
        let path = format!("/invoices/{}", id(&draft));
        let issued = s.post(&format!("{path}/issue"), Value::Null);
        assert_eq!(issued["status"], "issued");
        let regenerate = format!("{path}/regenerate_receipt_pdf");
        s.call("POST", &regenerate, Value::Null, &[], 400);
        let mut paid = s.post(
            &format!("{path}/pay"),
            json!({"shared_payment_token_id":"once"}),
        );
        assert_eq!(paid["status"], "paid");
        assert_eq!(paid["payment_attempts"].as_array().unwrap().len(), 1);
        let attempt = &paid["payment_attempts"][0];
        assert_eq!(attempt["succeeded"], true);
        assert_eq!(attempt["amount"], "12.00");
        assert!(attempt["receipt_pdf"].is_string());
        let refreshed = s.post(&regenerate, Value::Null);
        let receipt = &refreshed["payment_attempts"][0]["receipt_pdf"];
        assert!(receipt.is_string());
        assert_ne!(receipt, &attempt["receipt_pdf"]);
        paid["payment_attempts"][0]["receipt_pdf"] = receipt.clone();
        assert_eq!(refreshed, paid);
        assert_eq!(s.get(&path), refreshed);
        assert_eq!(s.get("/invoices")["data"], json!([refreshed]));
    });
}

#[test]
fn billing_reporting() {
    let settings = json!({"providers":{"invoices":{"tax_fraction":"0.10"},
        "payments":{"outcomes":{"once":["succeeded"]}}}});
    repeat("billing_reporting", settings, |s| {
        let payer = s.customer();
        let item = s.create("/items", json!({"name":"Setup"}));
        let draft = s.create("/invoices",json!({"external_customer_id":"payer","currency":"USD",
            "invoice_date":"2026-03-01","net_terms":30,"will_auto_issue":false,"auto_collection":false,
            "line_items":[{"item_id":id(&item),"name":"Setup","quantity":2,"start_date":"2026-03-01",
            "end_date":"2026-04-01","model_type":"unit","unit_config":{"unit_amount":"6"}}]}));
        let path = format!("/invoices/{}", id(&draft));
        let age = json!({"kind":"aging","currency":"USD","as_of":"2026-03-01"});
        assert_eq!(s.reporting(age.clone())["rows"], json!([]));
        let issued = s.post(&format!("{path}/issue"), Value::Null);
        assert_eq!(issued["status"], "issued");
        assert_eq!(issued["amount_due"], "13.20");
        let open = s.reporting(age.clone());
        assert_eq!(open["totals"], json!({"current":"13.20"}));
        assert_eq!(open["rows"][0]["invoice"], id(&issued));
        assert_eq!(open["rows"][0]["customer"], id(&payer));

        let import = json!({"kind":"invoice_line","source":"issue","invoice":id(&issued),
            "line":id(&issued["line_items"][0]),"implementation":true});
        assert_eq!(s.reporting(import.clone())["recorded"], true);
        assert_eq!(s.reporting(import)["recorded"], false);
        let query =
            json!({"kind":"report","currency":"USD","start":"2026-03-01","end":"2026-03-02"});
        let revenue = s.reporting(query.clone());
        assert_eq!(
            revenue["totals"],
            json!({"billed":"12.00","recognized":"12.00",
            "deferred":"0.00","unbilled":"0.00"})
        );

        let paid = s.post(
            &format!("{path}/pay"),
            json!({"shared_payment_token_id":"once"}),
        );
        assert_eq!(paid["status"], "paid");
        assert_eq!(paid["payment_attempts"].as_array().unwrap().len(), 1);
        assert_eq!(paid["payment_attempts"][0]["amount"], "13.20");
        assert_eq!(paid["payment_attempts"][0]["succeeded"], true);
        assert_eq!(s.get(&path), paid);
        assert_eq!(s.reporting(age)["rows"], json!([]));
        assert_eq!(s.reporting(query), revenue);
    });
}

#[test]
fn billing_balance_alerts() {
    repeat("billing_balance_alerts", json!({}), |s| {
        let customer = s.customer();
        let entry = format!("/customers/{}/credits/ledger_entry", id(&customer));
        let balance = format!("/customers/{}/credits/balance", id(&customer));
        let change = |s: &mut Run, kind: &str, amount: u64, expected: u64| {
            let tx = s.create(
                &entry,
                json!({"entry_type":kind,"currency":"credits","amount":amount}),
            );
            assert_eq!(tx["ending_balance"], expected);
            assert_eq!(s.get(&balance)["balance"], expected);
        };
        change(s, "increment", 11, 11);
        let dropped = s.create(
            "/alerts/external_customer_id/payer",
            json!({
            "type":"credit_balance_dropped","currency":"credits","thresholds":[{"value":10}]}),
        );
        assert_eq!(dropped["customer"]["id"], customer["id"]);
        let alert = format!("/alerts/{}", id(&dropped));
        let depleted = s.create(
            &format!("/alerts/customer_id/{}", id(&customer)),
            json!({"type":"credit_balance_depleted","currency":"credits"}),
        );
        assert_eq!(depleted["customer"]["external_customer_id"], "payer");
        let list = "/alerts?external_customer_id=payer";
        let alerts = s.get(list);
        let rows = alerts["data"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.contains(&dropped) && rows.contains(&depleted));

        let endpoint = s.create(HOOKS, json!({"url":URL,"enabled_event_types":[DROP]}));
        assert_eq!(endpoint["payload_style"], "standard");
        let hook = format!("{HOOKS}/{}", id(&endpoint));
        let recorder = Recorder::attach(&s.client, URL, [204, 204]);
        let edited = s.update(
            &hook,
            json!({"payload_style":"expanded",
            "enabled_event_types":[DROP,"customer.credit_balance_depleted"]}),
        );
        assert_eq!(edited["id"], endpoint["id"]);
        assert_eq!(
            edited["enabled_event_types"],
            json!([DROP, "customer.credit_balance_depleted"])
        );
        assert_eq!(edited["payload_style"], "expanded");
        assert_eq!(s.get(&hook), edited);
        assert_eq!(s.get(HOOKS)["data"], json!([edited]));

        // Equality does not trigger a drop. Only the next debit crosses it.
        change(s, "decrement", 1, 10);
        s.drain();
        recorder.empty();
        assert_eq!(s.get(&alert)["balance_alert_status"][0]["in_alert"], false);
        change(s, "decrement", 1, 9);
        let payload = s.delivery(&recorder, &endpoint, DROP);
        assert_eq!(payload["customer"]["id"], customer["id"]);
        assert_eq!(
            payload["properties"]["alert_configuration"]["id"],
            dropped["id"]
        );
        assert_eq!(payload["properties"]["balance_threshold"], "10");
        assert_eq!(s.get(&alert)["balance_alert_status"][0]["in_alert"], true);

        let disabled = s.post(&format!("{hook}/disable"), Value::Null);
        assert_eq!(disabled["enabled"], false);
        assert_eq!(s.get(&hook), disabled);
        change(s, "decrement", 9, 0);
        s.drain();
        recorder.empty();
        let depleted_path = format!("/alerts/{}", id(&depleted));
        assert_eq!(
            s.get(&depleted_path)["balance_alert_status"][0]["in_alert"],
            true
        );
        assert_eq!(s.post(&format!("{hook}/enable"), Value::Null), edited);
        s.delete(&alert);
        s.call("GET", &alert, Value::Null, &[], 404);
        change(s, "increment", 11, 11);
        change(s, "decrement", 11, 0);
        let payload = s.delivery(&recorder, &endpoint, "customer.credit_balance_depleted");
        assert_eq!(payload["customer"]["id"], customer["id"]);
        assert_eq!(
            payload["properties"]["alert_configuration"]["id"],
            depleted["id"]
        );
        assert_eq!(s.get(list)["data"], json!([s.get(&depleted_path)]));
        s.delete(&hook);
        s.call("GET", &hook, Value::Null, &[], 404);
        assert_eq!(s.get(HOOKS)["data"], json!([]));
        change(s, "increment", 1, 1);
        change(s, "decrement", 1, 0);
        s.drain();
        recorder.empty();
        let inspect = s.client.inspect();
        let attempts = inspect["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["endpoint_id"] == endpoint["id"]);
        assert_eq!(attempts.count(), 2);
    });
}

#[test]
fn billing_usage_alerts() {
    repeat("billing_usage_alerts", json!({}), |s| {
        let customer = s.customer();
        let item = s.create("/items", json!({"name":"Requests"}));
        let metric = s.create(
            "/metrics",
            json!({"name":"Calls","item_id":id(&item),"description":null,
            "sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
        );
        let plan = s.create(
            "/plans",
            json!({"name":"Metered","currency":"USD","prices":[{"price":{
            "name":"Calls","cadence":"monthly","item_id":id(&item),"model_type":"unit",
            "billable_metric_id":id(&metric),"unit_config":{"unit_amount":"1"}}}]}),
        );
        let sub = s.create(
            "/subscriptions",
            json!({"plan_id":id(&plan),"external_customer_id":"payer"}),
        );
        assert_eq!(sub["customer"]["id"], customer["id"]);
        let rule = s.create(
            &format!("/alerts/plan_id/{}", id(&plan)),
            json!({"type":"usage_exceeded",
            "metric_id":id(&metric),"thresholds":[{"value":10}]}),
        );
        assert_eq!(rule["plan"]["id"], plan["id"]);
        assert_eq!(rule["plan"]["plan_version"], "1");
        let path = format!("/alerts/{}", id(&rule));
        let toggle = |action: &str| format!("{path}/{action}?subscription_id={}", id(&sub));
        let list = format!("/alerts?subscription_id={}", id(&sub));
        let disabled = s.post(&toggle("disable"), Value::Null);
        assert_eq!(disabled["enabled"], false);
        assert_eq!(s.get(&list)["data"], json!([disabled]));
        assert_eq!(s.get(&path), rule);
        let cost = s.create(
            &format!("/alerts/subscription_id/{}", id(&sub)),
            json!({
            "type":"cost_exceeded","thresholds":[{"value":25}]}),
        );
        assert_eq!(cost["subscription"]["id"], sub["id"]);
        let endpoint = s.create(
            HOOKS,
            json!({"url":URL,"payload_style":"expanded",
            "enabled_event_types":[USAGE,"subscription.cost_exceeded"]}),
        );
        let recorder = Recorder::attach(&s.client, URL, [204, 204]);
        let events = json!({"events":[{"event_name":"calls","timestamp":START,"external_customer_id":"payer",
            "properties":{"units":21},"idempotency_key":"batch"}]});
        for _ in 0..2 {
            assert_eq!(
                s.post("/ingest", events.clone())["validation_failed"],
                json!([])
            );
        }
        s.drain();
        recorder.empty();
        assert_eq!(s.post(&toggle("enable"), Value::Null), rule);
        let payload = s.delivery(&recorder, &endpoint, USAGE);
        assert_eq!(payload["subscription"]["id"], sub["id"]);
        let props = &payload["properties"];
        assert_eq!(props["alert_configuration"]["id"], rule["id"]);
        assert_eq!(props["billable_metric_id"], metric["id"]);
        assert_eq!(props["quantity_threshold"], 10);
        assert_eq!(props["evaluated_quantity"], 21);

        let cost_path = format!("/alerts/{}", id(&cost));
        let updated = s.update(&cost_path, json!({"thresholds":[{"value":20}]}));
        assert_eq!(updated["thresholds"][0]["value"], 20);
        assert_eq!(s.get(&cost_path), updated);
        let payload = s.delivery(&recorder, &endpoint, "subscription.cost_exceeded");
        assert_eq!(payload["subscription"]["id"], sub["id"]);
        let props = &payload["properties"];
        assert_eq!(props["alert_configuration"]["id"], cost["id"]);
        assert_eq!(props["amount_threshold"], "20");
        assert_eq!(props["evaluated_amount"], "21");
        let upcoming = s.get(&format!("/invoices/upcoming?subscription_id={}", id(&sub)));
        assert_eq!(upcoming["line_items"][0]["quantity"], 21);
        assert_eq!(upcoming["currency"], "USD");
        assert_eq!(upcoming["total"], "21.00");
    });
}
