//! Synthetic account, seller and metering lifecycles against the compiled twin.
use super::*;

const ALIAS: &str = "/customers/external_customer_id/acme%2Fwest";
const SELLERS: &str = "/account/billing_entities";
const GATEWAYS: &str = "/account/payment_gateway_connections";
const MAPS: &str = "payment_gateway_connections";
const CONNECTION: &str = "payment_gateway_connection_id";

fn id(row: &Value) -> &str {
    row["id"].as_str().expect("resource ID")
}

// Use the actual request target, keeping encoded slashes inside a single segment.
// These scenarios require an unambiguous method and template in the pinned API.
fn operation(method: &str, path: &str) -> &'static str {
    let path = path.split('?').next().unwrap();
    let method = method.to_ascii_lowercase();
    let mut matches = API["paths"]
        .as_object()
        .unwrap()
        .iter()
        .filter_map(|(template, methods)| {
            let op = methods.get(&method)?;
            let mut segments = path.strip_prefix('/')?.split('/');
            for part in template.strip_prefix('/')?.split('/') {
                let actual = segments.next()?;
                if actual.is_empty() || (!part.starts_with('{') && actual != part) {
                    return None;
                }
            }
            segments
                .next()
                .is_none()
                .then(|| op["operationId"].as_str().unwrap())
        });
    let op = matches.next().expect("unmapped request");
    assert!(matches.next().is_none(), "ambiguous request for {op}");
    op
}

struct Run {
    client: control::Client,
    at: &'static str,
    trace: Vec<Value>,
}

impl Run {
    fn request(&mut self, method: &str, path: &str, body: Value, expected: u16) -> Value {
        let op = operation(method, path);
        let reply = self.client.twin.call(
            path,
            common::Options {
                method,
                body: (!body.is_null()).then(|| body.clone()),
                ..Default::default()
            },
        );
        assert_eq!(reply.status, expected, "{op} at {}", self.at);
        if reply.status == 204 {
            assert!(reply.body.is_null());
        } else {
            assert_eq!(reply.headers["content-type"], "application/json");
        }
        let claim = (200..300).contains(&reply.status).then_some("HTTP");
        let data = json!([method, path, body, reply.status, reply.body]);
        self.trace.push(super::step(op, self.at, &data, claim));
        reply.body
    }

    fn get(&mut self, path: &str) -> Value {
        self.request("GET", path, Value::Null, 200)
    }

    fn create(&mut self, path: &str, body: Value) -> Value {
        self.request("POST", path, body, 201)
    }

    fn post(&mut self, path: &str, body: Value) -> Value {
        self.request("POST", path, body, 200)
    }

    fn put(&mut self, path: &str, body: Value) -> Value {
        self.request("PUT", path, body, 200)
    }

    fn advance(&mut self, to: &'static str) {
        let report = self.client.ok(json!({"op":"advance","to":to}));
        self.at = to;
        self.trace.push(super::step("advance", to, &report, None));
    }

    fn drain(&mut self) {
        let report = self.client.ok(json!({"op":"drain","limit":200}));
        self.trace
            .push(super::step("drain", self.at, &report, None));
    }

    fn customer(&mut self) -> Value {
        let customer = self.create(
            "/customers",
            json!({
                "name":"Acme","email":"west@example.invalid","external_customer_id":"acme/west",
                "currency":"USD","metadata":{"region":"west","old":"remove"}
            }),
        );
        assert_eq!(customer["external_customer_id"], "acme/west");
        assert_eq!(customer["balance"], "0.00");
        customer
    }
}

fn repeat(name: &'static str, settings: Value, scenario: impl Fn(&mut Run)) {
    let dir = tempfile::tempdir().unwrap();
    let client = control::Client::launch(
        Some(&dir.path().join("accounts.db")),
        json!({"run":name,"account":"synthetic","mode":"test"}),
    );
    let ready = client.ok(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
    let mut fixture = client.twin.startup["fixture"].clone();
    if settings["providers"].is_object() {
        fixture["settings"] = json!([{}, {}, settings["providers"]]);
    }
    let fingerprint = format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(&fixture).unwrap())
    );
    assert_eq!(ready["fingerprint"], fingerprint);
    client.ok(json!({"op":"checkpoint","label":"empty"}));
    let mut run = Run {
        client,
        at: START,
        trace: Vec::new(),
    };
    let execute = |s: &mut Run| {
        s.at = START;
        s.trace
            .push(super::step("fixture", START, &ready["fingerprint"], None));
        assert_eq!(s.get("/ping"), json!({"response":"pong"}));
        scenario(s);
        std::mem::take(&mut s.trace)
    };
    let first = execute(&mut run);
    run.client.ok(json!({"op":"restore","label":"empty"}));
    audit::compare(name, &first, &execute(&mut run)).unwrap();
    audit::finish(name, &first).unwrap();
}

#[test]
fn portal_rotation_and_customer_cleanup() {
    repeat("accounts_portal", json!({}), |s| {
        let customer = s.customer();
        let path = format!("/customers/{}", id(&customer));
        assert_eq!(s.get(ALIAS), customer);
        let edited = s.put(ALIAS, json!({"metadata":{"old":null,"tier":"plus"}}));
        assert_eq!(edited["metadata"], json!({"region":"west","tier":"plus"}));
        assert_eq!(s.get(&path), edited);

        let mut urls = std::collections::BTreeSet::new();
        let mut check_link = |url: &Value| {
            let url = url.as_str().unwrap();
            assert!(url.starts_with("https://portal.invalid/"));
            assert!(urls.insert(url.to_owned()));
        };
        check_link(&edited["portal_url"]);
        for (target, readback) in [(ALIAS, path.as_str()), (path.as_str(), ALIAS)] {
            let session = s.create(
                &format!("{target}/portal_sessions"),
                json!({"expires_in_minutes":5}),
            );
            assert_eq!(session["customer_id"], customer["id"]);
            assert_eq!(session["created_at"], START);
            assert_eq!(session["expires_at"], "2026-03-01T00:05:00Z");
            check_link(&session["url"]);
            let rotated = s.post(&format!("{target}/reset_portal_url"), Value::Null);
            check_link(&rotated["portal_url"]);
            assert_eq!(rotated["id"], customer["id"]);
            assert_eq!(s.get(readback), rotated);
        }

        assert!(s.request("DELETE", &path, Value::Null, 204).is_null());
        assert_eq!(s.get(ALIAS), json!({"id":customer["id"],"deleted":true}));
        assert_eq!(s.get("/customers")["data"], json!([]));
        s.drain();
        for target in [&path[..], ALIAS] {
            assert_eq!(s.request("GET", target, Value::Null, 404)["status"], 404);
        }
    });
}

#[test]
fn seller_edits_and_archive_through_both_identifiers() {
    repeat("accounts_sellers", json!({}), |s| {
        let alias = "/account/billing_entities/external_billing_entity_id/eu%2Fwest";
        let initial = s.get(SELLERS)["data"].clone();
        assert_eq!(initial[0]["is_default"], true);
        let seller = s.create(
            SELLERS,
            json!({
                "name":"West","legal_name":"West Ltd","external_billing_entity_id":"eu/west",
                "address":{"country":"DE","line1":"Street"},"invoice_settings":{"memo":"Local"}
            }),
        );
        let path = format!("{SELLERS}/{}", id(&seller));
        assert_eq!(seller["status"], "active");
        assert_eq!(s.get(alias), seller);
        let renamed = s.put(alias, json!({"legal_name":"West GmbH"}));
        assert_eq!(renamed["legal_name"], "West GmbH");
        assert_eq!(s.get(&path), renamed);
        let updated = s.put(&path, json!({"invoice_settings":{"memo":"Revised"}}));
        assert_eq!(updated["invoice_settings"]["memo"], "Revised");
        assert_eq!(updated["legal_name"], "West GmbH");
        assert_eq!(s.get(alias), updated);
        for (target, other) in [(alias, path.as_str()), (path.as_str(), alias)] {
            let archived = s.post(&format!("{target}/archive"), Value::Null);
            assert_eq!(archived["status"], "archived");
            assert_eq!(archived["id"], seller["id"]);
            assert_eq!(
                s.get("/account/billing_entities?status=archived")["data"],
                json!([archived])
            );
            assert_eq!(
                s.get("/account/billing_entities?status=active")["data"],
                initial
            );
            let blocked = s.request("PUT", other, json!({"name":"blocked"}), 400);
            assert!(
                blocked["type"]
                    .as_str()
                    .unwrap()
                    .ends_with("#400-constraint-violation")
            );
            assert_eq!(s.get(other), archived);
            assert_eq!(s.post(&format!("{other}/unarchive"), Value::Null), updated);
            assert_eq!(s.get(target), updated);
        }
    });
}

#[test]
fn gateway_selection_sync_and_fallback() {
    let settings = json!({"providers":{"stripe":{"methods":{"acct_a":{"cus_a":[
        {"payment_method_type":"card","external_payment_method_id":"card_a","default":true}
    ]}}}}});
    repeat("accounts_gateways", settings, |s| {
        let customer = s.customer();
        let path = format!("/customers/{}", id(&customer));
        let by_id = format!("{path}/{MAPS}");
        let by_alias = format!("{ALIAS}/{MAPS}");
        let gateways = s.get(&format!("{GATEWAYS}?provider_type=stripe"));
        let rows = gateways["data"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().all(|row| row["provider_type"] == "stripe"));
        let find = |name: &str| {
            rows.iter()
                .find(|row| row["external_account_id"] == name)
                .unwrap()
        };
        let (a, b) = (find("acct_a"), find("acct_b"));
        assert_eq!(s.get(&format!("{GATEWAYS}/{}", id(a))), *a);
        assert_eq!(a["is_default"], true);
        let primary = s.create(&by_id, json!({ CONNECTION:a["id"] }));
        assert_eq!(primary["is_default"], true);
        assert_eq!(primary[CONNECTION], a["id"]);
        let standby = s.create(
            &by_alias,
            json!({CONNECTION:b["id"],"provider_customer_id":"cus_b"}),
        );
        assert_eq!(standby["is_default"], false);
        assert_eq!(
            s.get(&by_id),
            json!({"customer_id":customer["id"],MAPS:[primary,standby]})
        );
        assert_eq!(s.get(ALIAS)["auto_collection"], false);

        let first = format!("{by_id}/{}", id(a));
        let second = format!("{by_alias}/{}", id(b));
        let linked = s.put(&first, json!({"provider_customer_id":"cus_a"}));
        assert_eq!(linked["provider_customer_id"], "cus_a");
        assert_eq!(s.get(ALIAS)["auto_collection"], true);
        let sync = |s: &mut Run, target: &str| {
            assert!(
                s.request(
                    "POST",
                    &format!("{target}/sync_payment_methods_from_gateway"),
                    Value::Null,
                    204
                )
                .is_null()
            );
        };
        sync(s, ALIAS);
        let synced = s.get(&path);
        let card = &synced["default_payment_method"];
        assert_eq!(card["external_payment_method_id"], "card_a");
        assert_eq!(card["customer_id"], customer["id"]);
        assert_eq!(card["default"], true);
        assert_eq!(
            s.put(&path, json!({"auto_collection":false}))["auto_collection"],
            false
        );
        sync(s, &path);
        assert_eq!(s.get(ALIAS)["default_payment_method"], *card);

        let promoted = s.put(&second, json!({"is_default":true}));
        assert_eq!(promoted["is_default"], true);
        assert_eq!(promoted[CONNECTION], b["id"]);
        let switched = s.get(&path);
        assert_eq!(switched["payment_provider_id"], "cus_b");
        assert!(switched["default_payment_method"].is_null());
        assert_eq!(switched["auto_collection"], false);
        assert_eq!(s.request("DELETE", &second, Value::Null, 200), promoted);
        assert_eq!(s.get(&by_alias)[MAPS], json!([linked]));
        let fallback = s.get(ALIAS);
        assert_eq!(fallback["payment_provider_id"], "cus_a");
        assert_eq!(fallback["auto_collection"], false);
        assert_eq!(s.request("DELETE", &first, Value::Null, 200), linked);
        assert_eq!(s.get(&by_id)[MAPS], json!([]));
        assert!(s.get(ALIAS)["payment_provider_id"].is_null());
    });
}

fn report(key: &str, units: u64) -> Value {
    json!({"external_customer_id":"acme/west","timestamp":START,"event_name":"calls",
        "idempotency_key":key,"properties":{"units":units}})
}

fn metered_subscription(s: &mut Run, customer: &Value) -> String {
    let item = s.create("/items", json!({"name":"Calls"}));
    assert_eq!(item["name"], "Calls");
    let draft = s.create(
        "/metrics",
        json!({"name":"Requests","item_id":id(&item),
        "status":"draft","description":null,"sql":"SELECT COUNT(*) FROM events"}),
    );
    let metric = format!("/metrics/{}", id(&draft));
    assert_eq!(draft["status"], "draft");
    let blocked = s.request("POST", &format!("{metric}/archive"), Value::Null, 400);
    assert!(
        blocked["type"]
            .as_str()
            .unwrap()
            .ends_with("#400-constraint-violation")
    );
    assert_eq!(s.get(&metric), draft);
    let sql = "SELECT SUM(units) FROM events WHERE event_name = 'calls'";
    let edited = s.put(&metric, json!({"sql":sql,"description":"Billable calls"}));
    assert_eq!(edited["sql"], sql);
    assert_eq!(s.get(&metric), edited);
    let active = s.post(&format!("{metric}/publish"), Value::Null);
    assert_eq!(active["status"], "active");
    assert_eq!(s.get("/metrics?status=active")["data"], json!([active]));

    let plan = s.create(
        "/plans",
        json!({"name":"Usage","currency":"USD","prices":[{"price":{
        "name":"Calls","cadence":"monthly","item_id":id(&item),"billable_metric_id":id(&active),
        "model_type":"unit","unit_config":{"unit_amount":"0.25"}}}]}),
    );
    assert_eq!(plan["currency"], "USD");
    let sub = s.create(
        "/subscriptions",
        json!({"customer_id":id(customer),"plan_id":id(&plan),
        "start_date":START,"auto_issuance":true}),
    );
    assert_eq!(sub["customer"]["id"], customer["id"]);
    let usage = format!(
        "/subscriptions/{}/usage?timeframe_start={START}&timeframe_end=2026-04-01T00:00:00Z",
        id(&sub)
    );
    let accepted = s.post(
        "/ingest",
        json!({"events":[report("keep",6),report("drop",4)]}),
    );
    assert_eq!(accepted, json!({"validation_failed":[]}));
    s.advance("2026-03-01T01:00:00Z");
    let original = s.get(&usage);
    assert_eq!(original["data"][0]["usage"][0]["quantity"], 10);

    // Archival removes the definition from active listings but preserves the live price.
    let archived = s.post(&format!("{metric}/archive"), Value::Null);
    assert_eq!(archived["status"], "archived");
    assert_eq!(s.get("/metrics?status=active")["data"], json!([]));
    assert_eq!(s.get(&metric), archived);
    assert_eq!(s.get(&usage), original);
    assert_eq!(s.post(&format!("{metric}/unarchive"), Value::Null), active);
    assert_eq!(s.get(&metric), active);
    usage
}

#[test]
fn usage_corrections_and_additive_backfill_flow_to_issuance() {
    repeat("accounts_usage", json!({}), |s| {
        let customer = s.customer();
        let usage = metered_subscription(s, &customer);
        let quantity = |s: &mut Run| s.get(&usage)["data"][0]["usage"][0]["quantity"].clone();
        let mut amendment = report("keep", 8);
        amendment.as_object_mut().unwrap().remove("idempotency_key");
        assert_eq!(s.put("/events/keep", amendment), json!({"amended":"keep"}));
        assert_eq!(quantity(s), 12);
        assert_eq!(
            s.put("/events/drop/deprecate", Value::Null),
            json!({"deprecated":"drop"})
        );
        assert_eq!(quantity(s), 8);
        let found = s.post(
            "/events/search",
            json!({"event_ids":["drop"],"timeframe_start":START,"timeframe_end":s.at}),
        );
        assert_eq!(found["data"][0]["id"], "drop");
        assert_eq!(found["data"][0]["deprecated"], true);
        let volume = format!(
            "/events/volume?timeframe_start={START}&timeframe_end={}",
            s.at
        );
        assert_eq!(
            s.get(&volume)["data"],
            json!([{"timeframe_start":START,"timeframe_end":s.at,"count":2}])
        );

        s.advance("2026-03-03T00:00:00Z");
        let bf = s.post(
            "/events/backfills",
            json!({
                "customer_id":id(&customer),"timeframe_start":START,
                "timeframe_end":"2026-03-02T00:00:00Z","replace_existing_events":false
            }),
        );
        assert_eq!(bf["customer_id"], customer["id"]);
        assert_eq!(bf["status"], "pending");
        assert_eq!(bf["replace_existing_events"], false);
        assert_eq!(
            s.get("/events/backfills?status=pending")["data"],
            json!([bf])
        );
        let path = format!("/events/backfills/{}", id(&bf));
        let staged = s.post(
            &format!("/ingest?backfill_id={}", id(&bf)),
            json!({"events":[report("extra",3)]}),
        );
        assert_eq!(staged, json!({"validation_failed":[]}));
        assert_eq!(quantity(s), 8);
        for (action, pending, status, units) in [
            ("close", "pending", "reflected", 11),
            ("revert", "pending_revert", "reverted", 8),
        ] {
            let queued = s.post(&format!("{path}/{action}"), Value::Null);
            assert_eq!(queued["status"], pending);
            assert_eq!(queued["events_ingested"], 1);
            s.drain();
            let done = s.get(&path);
            assert_eq!(done["status"], status);
            assert_eq!(done["id"], bf["id"]);
            let filter = format!(
                "/events/backfills?customer_id={}&status={status}",
                id(&customer)
            );
            assert_eq!(s.get(&filter)["data"], json!([done]));
            assert_eq!(s.get("/events/backfills?status=pending")["data"], json!([]));
            assert_eq!(quantity(s), units);
        }
        // Volume counts accepted reports even when the additive layer is reverted.
        assert_eq!(s.get(&volume)["data"][0]["count"], 3);
        s.advance("2026-04-02T00:00:00Z");
        let bills = s.get("/invoices");
        assert_eq!(bills["data"].as_array().unwrap().len(), 1);
        let bill = &bills["data"][0];
        assert_eq!(bill["status"], "issued");
        assert_eq!(bill["customer"]["id"], customer["id"]);
        assert_eq!(bill["currency"], "USD");
        assert_eq!(bill["line_items"].as_array().unwrap().len(), 1);
        assert_eq!(bill["line_items"][0]["quantity"], 8);
        assert_eq!(bill["line_items"][0]["amount"], "2.00");
        assert_eq!(bill["total"], "2.00");
        assert_eq!(bill["amount_due"], "2.00");
    });
}
