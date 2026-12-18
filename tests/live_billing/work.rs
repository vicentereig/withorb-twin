use super::*;
use receiver::Recorder;

const URL: &str = "https://receiver.example.invalid/secret-fixture";

// Optional handoff of the actual authenticated wire frames. Never save the
// subscription, HTTP headers, private inspection or signed receiver capture.
fn capture(name: &str, data: &Value) {
    if let Some(dir) = std::env::var_os("ORB_LIVE_CAPTURE_DIR") {
        let path = std::path::Path::new(&dir).join(name);
        let mut file = std::fs::File::create_new(path).unwrap();
        serde_json::to_writer_pretty(&mut file, data).unwrap();
    }
}

fn entity<'a>(snapshot: &'a Value, ty: &str) -> &'a Value {
    snapshot["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["type"] == ty)
        .unwrap_or_else(|| panic!("missing {ty}"))
}

fn replay(t: &Twin, before: &Value) -> Vec<Value> {
    let mut ws = resume(t, before);
    let mut frames = vec![];
    let mut sequence = before["sequence"].as_u64().unwrap();
    loop {
        let frame = receive(&mut ws);
        assert_eq!(frame["generation"], before["generation"]);
        if frame["type"] == "resumed" {
            assert_eq!(frame["sequence"], sequence);
            return frames;
        }
        assert_eq!(frame["type"], "event");
        sequence += 1;
        assert_eq!(frame["sequence"], sequence);
        frames.push(frame);
    }
}

#[test]
fn paused_signed_webhook_resumes_through_retry_and_restores_pending_state() {
    let c = client(
        "work",
        json!({"execution":{"mode":"queued","paused":["webhook"],"delay_seconds":{"webhook":2}}}),
    );
    let t = &c.twin;
    let endpoint = post(
        t,
        "/webhook_endpoints",
        json!({"url":URL,"enabled_event_types":["resource_event.test"]}),
    );
    let secret = endpoint["secret"].as_str().unwrap();
    let receiver = Recorder::attach(&c, URL, [503, 204]);
    let initial = connect(t).1;
    let emitted = c.ok(json!({"op":"webhook","event_type":"resource_event.test",
        "fields":{"properties":{"message":"secret-fixture","key":KEY}}}));
    c.ok(json!({"op":"advance","to":"2026-03-01T00:00:09Z"}));
    c.ok(json!({"op":"checkpoint","label":"stalled"}));
    let stalled = connect(t).1;
    assert_eq!(entity(&stalled, "queue")["paused"], json!(["webhook"]));
    assert_eq!(entity(&stalled, "queue")["pending"], 1);
    assert_eq!(entity(&stalled, "queue")["ready"], 0);
    assert_eq!(entity(&stalled, "job")["due"], "2026-03-01T00:00:02Z");
    assert_eq!(entity(&stalled, "delivery")["status"], "pending");
    for ty in ["job", "delivery"] {
        let row = entity(&stalled, ty);
        assert_eq!(row["event_type"], "resource_event.test");
        assert!(row["customer_id"].is_null());
        assert!(row["trace_id"].is_null());
    }
    receiver.empty();
    c.ok(json!({"op":"resume","stage":"webhook"}));
    c.ok(json!({"op":"step"}));
    let first = receiver.next().checked(secret);
    assert_eq!(first["id"], emitted["event_id"]);
    let retry = connect(t).1;
    let delivery = entity(&retry, "delivery");
    assert_eq!(delivery["status"], "retrying");
    assert_eq!(delivery["attempt"], 1);
    assert_eq!(delivery["http_status"], 503);
    assert_eq!(delivery["outcome"], "rejection");
    assert_eq!(delivery["next_attempt"], 2);
    assert_eq!(delivery["due"], "2026-03-01T00:00:14Z");
    assert_eq!(entity(&retry, "job")["attempt"], 2);
    c.ok(json!({"op":"advance","to":"2026-03-01T00:00:14Z"}));
    assert_eq!(receiver.next().checked(secret), first);
    let all = replay(t, &initial);
    let transitions: Vec<_> = all
        .iter()
        .filter(|e| e["entity"]["type"] == "job")
        .collect();
    let inspected = c.inspect();
    let log = inspected["queue"]["events"].as_array().unwrap();
    assert_eq!(transitions.len(), 6);
    assert_eq!(transitions.len(), log.len());
    for (event, expected) in transitions.iter().zip(log) {
        assert_eq!(event["event_sequence"], expected["event_sequence"]);
        let job = &event["entity"];
        assert_eq!(job["transition"], expected["transition"]);
        assert_eq!(job["outcome"], expected["outcome"]);
        assert_eq!(job["attempt"], expected["job"]["attempt"]);
        assert_eq!(job["id"], entity(&stalled, "job")["id"]);
        assert_eq!(job["stage"], "webhook");
        assert_eq!(event["correlation_type"], "job_correlation");
        assert_eq!(event["correlation_id"], transitions[0]["correlation_id"]);
        assert_ne!(event["correlation_id"], emitted["correlation"]);
    }
    assert_eq!(transitions[1]["entity"]["lag_ms"], 7000);
    assert_eq!(transitions[1]["entity"]["wait_ms"], 9000);
    assert_eq!(transitions[4]["entity"]["lag_ms"], 0);
    assert_eq!(transitions[4]["entity"]["wait_ms"], 5000);
    // A fast reply may finish before the projection samples the worker.
    // The held-receipt test covers an observed in-flight claim.
    for q in all
        .iter()
        .map(|e| &e["entity"])
        .filter(|e| e["type"] == "queue")
    {
        assert_eq!(
            q["active"],
            q["workers"]["claims"].as_array().unwrap().len()
        );
    }
    assert_eq!(
        replay(t, transitions[2]),
        all.iter()
            .skip_while(|e| e["sequence"] != transitions[2]["sequence"])
            .skip(1)
            .cloned()
            .collect::<Vec<_>>()
    );
    assert!(!serde_json::to_string(&all).unwrap().contains(secret));
    assert!(
        !serde_json::to_string(&all)
            .unwrap()
            .contains(emitted["correlation"].as_str().unwrap())
    );
    let (mut ws, done) = connect(t);
    assert_eq!(entity(&done, "delivery")["status"], "delivered");
    assert_eq!(entity(&done, "delivery")["http_status"], 204);
    assert_eq!(entity(&done, "queue")["active"], 0);
    assert_eq!(entity(&done, "queue")["pending"], 0);
    assert!(
        done["entities"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["type"] != "job")
    );
    c.ok(json!({"op":"restore","label":"stalled"}));
    assert_eq!(receive(&mut ws)["reason"], "generation");
    let (mut ws, restored) = connect(t);
    assert_eq!(restored["activity"], json!([]));
    assert_eq!(entity(&restored, "queue"), entity(&stalled, "queue"));
    assert_eq!(entity(&restored, "delivery"), entity(&stalled, "delivery"));
    assert_eq!(entity(&restored, "job")["attempt"], 1);
    assert_ne!(
        entity(&restored, "job")["correlation_id"],
        entity(&stalled, "job")["correlation_id"]
    );
    c.ok(json!({"op":"reset","revision":"synthetic-1"}));
    assert_eq!(receive(&mut ws)["reason"], "generation");
    let (mut ws, reset) = connect(t);
    assert_eq!(reset["entities"].as_array().unwrap().len(), 2);
    assert_eq!(entity(&reset, "queue")["event_sequence"], 0);
    c.ok(json!({"op":"revoke","key":KEY}));
    assert_eq!(receive(&mut ws)["reason"], "unauthorized");
    assert_eq!(receive(&mut resume(t, &reset))["reason"], "unauthorized");
    capture(
        "queue-retry.json",
        &json!({"snapshot":initial,"events":all,"restored":restored,"reset":reset}),
    );
}

#[test]
fn shared_scope_replacement_invalidates_reused_job_and_sequence_on_next_commit() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("live.sqlite");
    let launch = || {
        let c = Client::launch(
            Some(&db),
            json!({"run":"replace","account":"synthetic","mode":"test"}),
        );
        c.ok(json!({"op":"initialize","revision":"synthetic-1",
            "settings":{"execution":{"mode":"queued","paused":["deliver"]}}}));
        c
    };
    let request = json!({"op":"adjust","request":{"key":"secret-fixture","customer":"hidden@example.invalid","delta":3}});
    let c = launch();
    let (mut ws, initial) = connect(&c.twin);
    c.ok(json!({"op":"arrange","operation":"adjust","outcomes":["rejection","success"]}));
    assert_eq!(c.call(request.clone())["error"], "transaction_failed");
    assert!(replay(&c.twin, &initial).is_empty());
    c.ok(request.clone());
    let enqueued = receive(&mut ws);
    assert_eq!(enqueued["kind"], "job.enqueued");
    let queued = receive(&mut ws);
    assert_eq!(queued["entity"]["pending"], 1);
    let other = launch();
    other.ok(json!({"op":"reset","revision":"synthetic-1"}));
    other.ok(request);
    // The local observer learns about the replacement at its next write.
    c.ok(json!({"op":"resume","stage":"deliver"}));
    assert_eq!(receive(&mut ws)["reason"], "generation");
    assert_eq!(
        receive(&mut resume(&c.twin, &queued))["reason"],
        "generation"
    );
    let fresh = connect(&c.twin).1;
    assert_eq!(fresh["activity"], json!([]));
    assert_eq!(entity(&fresh, "job")["id"], enqueued["entity"]["id"]);
    assert_eq!(
        entity(&fresh, "queue")["event_sequence"],
        queued["entity"]["event_sequence"]
    );
    assert_eq!(entity(&fresh, "queue")["ready"], 1);
}

fn metered_plan(t: &Twin) -> (Value, Value, Value, Value, Value) {
    let owner = customer(t);
    let credit_path = "/customers/external_customer_id/sample/credits";
    post(
        t,
        &format!("{credit_path}/ledger_entry"),
        json!({"entry_type":"increment","currency":"credits","amount":100}),
    );
    let item = post(t, "/items", json!({"name":"Calls"}));
    let metric = post(
        t,
        "/metrics",
        json!({"name":"Calls","item_id":item["id"],"status":"active","description":null,
        "sql":"SELECT SUM(units) FROM events WHERE event_name = 'calls'"}),
    );
    let plan = post(
        t,
        "/plans",
        json!({"name":"Metered","currency":"USD","prices":[{"price":{
        "name":"Calls","currency":"credits","cadence":"monthly","item_id":item["id"],"billable_metric_id":metric["id"],
        "model_type":"unit","unit_config":{"unit_amount":"2"},"conversion_rate":0.25}}]}),
    );
    let sub = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"sample","plan_id":plan["id"],"auto_issuance":true}),
    );
    let alert = post(
        t,
        "/alerts/external_customer_id/sample",
        json!({"type":"credit_balance_dropped",
        "currency":"credits","thresholds":[{"value":20}]}),
    );
    let endpoint = post(
        t,
        "/webhook_endpoints",
        json!({"url":URL,"enabled_event_types":["customer.credit_balance_dropped"],"payload_style":"expanded"}),
    );
    (owner, metric, sub, alert, endpoint)
}

#[test]
fn committed_threshold_delivery_and_converted_usage_match_rest() {
    let c = client("converted", json!({}));
    let t = &c.twin;
    let (owner, metric, sub, alert, endpoint) = metered_plan(t);
    let balance = "/customers/external_customer_id/sample/credits/balance?currency=credits";
    let receiver = Recorder::attach(&c, URL, [503, 204]);
    c.ok(json!({"op":"advance","to":"2026-03-01T00:00:01Z"}));
    let initial = connect(t).1;
    assert_eq!(entity(&initial, "credit")["balance"], "100");
    assert_eq!(entity(&initial, "threshold")["threshold"], "20");
    assert_eq!(entity(&initial, "threshold")["alert_id"], alert["id"]);
    let usage_path = format!("/subscriptions/{}/usage", sub["id"].as_str().unwrap());
    for (key, n, remaining) in [
        ("first", 40, 20),
        ("cross", 5, 10),
        ("cross", 5, 10),
        ("overage", 15, 0),
    ] {
        call(
            t,
            "POST",
            "/ingest",
            json!({"events":[upload(key,json!(n))]}),
            &[],
            200,
        );
        c.ok(json!({"op":"drain","limit":200}));
        let snap = connect(t).1;
        let available = current(t, balance)["balance"].clone();
        assert_eq!(available, remaining);
        assert_eq!(entity(&snap, "credit")["balance"], available.to_string());
        assert_eq!(entity(&snap, "threshold")["in_alert"], remaining < 20);
        let meter = snap["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["metric_id"] == metric["id"])
            .unwrap();
        assert_eq!(
            meter["quantity"],
            current(t, &usage_path)["data"][0]["usage"][0]["quantity"].to_string()
        );
    }
    let payload = receiver
        .next()
        .checked(endpoint["secret"].as_str().unwrap());
    assert_eq!(payload["properties"]["balance_threshold"], "20");
    let pending = connect(t).1;
    let delivery = entity(&pending, "delivery");
    assert_eq!(delivery["customer_id"], owner["id"]);
    assert_eq!(delivery["event_id"], payload["id"]);
    assert_eq!(delivery["event_type"], "customer.credit_balance_dropped");
    assert_eq!(delivery["event_type"], payload["type"]);
    assert!(
        c.inspect()["outbox"]
            .as_array()
            .unwrap()
            .iter()
            .all(|row| row.get("event_type").is_none() && row.get("customer_id").is_none())
    );
    assert_eq!(delivery["status"], "retrying");
    c.ok(json!({"op":"advance","to":"2026-03-01T00:00:06Z"}));
    assert_eq!(
        receiver
            .next()
            .checked(endpoint["secret"].as_str().unwrap()),
        payload
    );
    let applied = replay(t, &initial);
    assert_eq!(
        applied
            .iter()
            .filter(|f| f["kind"] == "credit.consumed")
            .count(),
        3
    );
    assert_eq!(
        applied
            .iter()
            .filter(|f| f["kind"] == "request.duplicate")
            .count(),
        1
    );
    assert_eq!(
        applied
            .iter()
            .filter(|f| f["kind"] == "delivery.delivered")
            .count(),
        1
    );
    c.ok(json!({"op":"advance","to":"2026-04-01T12:00:01Z"}));
    let invoice = &current(t, "/invoices")["data"][0];
    let line = &invoice["line_items"][0];
    let final_state = connect(t).1;
    let overage = entity(&final_state, "overage");
    assert_eq!(overage["invoice_id"], invoice["id"]);
    assert_eq!(overage["status"], "issued");
    assert_eq!(overage["amount"], "5.00");
    assert_eq!(overage["currency"], "USD");
    assert_eq!(overage["pricing_unit"], "credits");
    for key in ["amount", "credits_applied", "adjusted_subtotal"] {
        assert_eq!(overage[key], line[key]);
    }
    receiver.empty();
    capture("inline-overage.json", &final_state);
}

#[path = "queued.rs"]
mod queued;

#[path = "workers.rs"]
mod workers;

#[test]
fn signed_test_and_fixture_fields_never_establish_ownership_or_trace_context() {
    for mode in ["inline", "queued"] {
        let c = client("untrusted", json!({"execution":{"mode":mode}}));
        let t = &c.twin;
        let customer = customer(t);
        c.ok(json!({"op":"webhook_type","name":"fixture.secret-fixture"}));
        post(
            t,
            "/webhook_endpoints",
            json!({"url":URL,"enabled_event_types":["resource_event.test","fixture.secret-fixture","customer.created"]}),
        );
        let initial = connect(t).1;
        for wire in [
            "resource_event.test",
            "fixture.secret-fixture",
            "customer.created",
        ] {
            let mut reference = customer.clone();
            if wire == "customer.created" {
                reference["id"] = json!("secret-fixture");
            }
            c.ok(json!({"op":"webhook","event_type":wire,"fields":{
                "customer":reference, "properties":{"trace_id":"11111111111111111111111111111111"}
            }}));
        }
        let frames = replay(t, &initial);
        let mut types = vec![];
        for frame in &frames {
            let e = &frame["entity"];
            if e["type"] == "job" || e["type"] == "delivery" {
                assert!(e["customer_id"].is_null(), "{e}");
                assert!(e["trace_id"].is_null());
                assert!(frame["trace_id"].is_null());
                if e["type"] == "delivery" {
                    types.push(e["event_type"].clone());
                }
            }
        }
        assert_eq!(
            types,
            vec![
                json!("resource_event.test"),
                Value::Null,
                json!("customer.created")
            ]
        );
        assert!(
            !serde_json::to_string(&frames)
                .unwrap()
                .contains("11111111111111111111111111111111")
        );
    }
}
