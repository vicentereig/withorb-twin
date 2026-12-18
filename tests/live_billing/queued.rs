//! Replay the authenticated wire alongside REST and the local span exporter.
use super::*;

#[path = "timeline.rs"]
mod timeline;

const DROP: &str = "customer.credit_balance_dropped";
const BALANCE: &str = "/customers/external_customer_id/sample/credits/balance?currency=credits";

fn job<'a>(snapshot: &'a Value, stage: &str) -> &'a Value {
    snapshot["entities"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| {
            e["type"] == "job"
                && e["stage"] == stage
                && (matches!(stage, "metering" | "webhook" | "s3") || e["usage_revision"].is_u64())
        })
        .unwrap_or_else(|| panic!("missing {stage} in {}", snapshot["entities"]))
}

fn advance(c: &Client, second: u32) {
    c.ok(json!({"op":"advance","to":format!("2026-03-01T00:00:{second:02}Z")}));
}

#[test]
fn http_and_s3_commits_match_rest_replay_and_local_spans() {
    journey(1);
}

#[test]
fn four_worker_billing_timeline() {
    journey(4);
}

fn journey(workers: usize) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.jsonl");
    let root = common::Workspace::clean();
    let mut command = root.command(&["--control", "private", "--telemetry"]);
    command.arg(&path);
    let socket = root.0.path().join("private/control.sock");
    let c = Client {
        twin: Twin::start_process(root, &mut command, Some(common::DEFAULT)),
        socket,
        scope: json!({"run":"stages","account":"synthetic","mode":"test"}),
    };
    let ready = c.ok(json!({"op":"initialize","revision":"synthetic-1",
        "settings":{"execution":{"mode":"queued","workers":workers},"providers":{"s3":{
            "bucket":"source-bucket","dead_letter_bucket":"fail-bucket","region":"eu-west-1",
            "queue_arn":"arn:aws:sqs:eu-west-1:000000000000:orb-events",
            "source_access":["s3:ListBucket","s3:GetObject","s3:GetObjectAcl"],
            "dead_letter_access":["s3:ListBucket","s3:GetObject","s3:GetObjectAcl","s3:PutObject","s3:PutObjectAcl"]
        }}}}));
    let t = &c.twin;
    let (owner, metric, sub, alert, endpoint) = metered_plan(t);
    let secret = endpoint["secret"].as_str().unwrap();
    // Timestamp the receiver after reading the body, before replying. This
    // excludes the time to publish the acknowledgement and read it back.
    let origin = Instant::now();
    let (send, received) = std::sync::mpsc::channel();
    let receiver = Recorder::with_replies(
        &c,
        URL,
        [503, 204].map(|status| {
            let send = send.clone();
            async move {
                send.send(origin.elapsed().as_secs_f64() * 1000.).unwrap();
                status
            }
        }),
    );
    let sid = sub["id"].as_str().unwrap();
    let usage = format!("/subscriptions/{sid}/usage");
    let upcoming = format!("/invoices/upcoming?subscription_id={sid}");
    let rule = format!("/alerts/{}", alert["id"].as_str().unwrap());
    advance(&c, 1);
    for stage in [
        "metering", "rating", "ledger", "invoice", "alert", "webhook",
    ] {
        c.ok(json!({"op":"delay","stage":stage,"seconds":if stage == "alert" {2} else {1}}));
    }
    let initial = connect(t).1;
    assert_eq!(entity(&initial, "queue")["workers"]["capacity"], workers);
    let mut timeline = timeline::Timeline::new(t, workers, origin);
    let mut traces = Vec::new();
    let mut checkpoints = Vec::new();
    let mut check = |stage: &str, qty: u32, balance: u32, invoiced: u32, in_alert: bool| {
        let snap = connect(t).1;
        assert_eq!(
            entity(&snap, "queue")["revisions"],
            c.inspect()["queue"]["revisions"]
        );
        let meter = snap["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["metric_id"] == metric["id"])
            .unwrap();
        assert_eq!(meter["quantity"], qty.to_string());
        assert_eq!(current(t, &usage)["data"][0]["usage"][0]["quantity"], qty);
        assert_eq!(entity(&snap, "credit")["balance"], balance.to_string());
        assert_eq!(current(t, BALANCE)["balance"], balance);
        assert_eq!(entity(&snap, "threshold")["in_alert"], in_alert);
        assert_eq!(
            current(t, &rule)["balance_alert_status"][0]["in_alert"],
            in_alert
        );
        let line = &current(t, &upcoming)["line_items"][0];
        assert_eq!(line["quantity"], invoiced);
        assert_eq!(line["amount"], if invoiced == 60 { "5.00" } else { "0.00" });
        if invoiced < 60 {
            assert!(
                snap["entities"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|e| e["type"] != "overage" || e["amount"] == "0.00")
            );
        } else {
            let preview = entity(&snap, "overage");
            assert!(preview["invoice_id"].is_null());
            assert_eq!(preview["status"], "upcoming");
            assert_eq!(preview["subscription_id"], sub["id"]);
            for key in ["amount", "credits_applied", "adjusted_subtotal"] {
                assert_eq!(preview[key], line[key]);
            }
        }
        timeline.observe(stage, &snap, qty, balance, &line["amount"], in_alert);
        snap
    };
    check("grant", 0, 100, 0, false);
    let mut receipts = vec![];
    for (index, (key, n, before, after, old, new)) in [
        ("first", 40, 0, 40, 100, 20),
        ("cross", 5, 40, 45, 20, 10),
        ("overage", 15, 45, 60, 10, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let revision = index + 1;
        let base = 1 + index as u32 * 12;
        advance(&c, base);
        let event = upload(key, json!(n));
        let body = json!({"events":[event]});
        let file = index == 1;
        if file {
            let (addr, token) = ready["s3"]["endpoint"]
                .as_str()
                .unwrap()
                .strip_prefix("http://")
                .unwrap()
                .split_once('/')
                .unwrap();
            assert!(
                raw(
                    addr,
                    "PUT",
                    &format!("/{token}/source-bucket/secret-fixture.jsonl"),
                    &event.to_string()
                )
                .starts_with("HTTP/1.1 200")
            );
            let uploaded = check("put", before, old, before, false);
            assert!(job(&uploaded, "s3")["customer_id"].is_null());
            assert_eq!(c.ok(json!({"op":"step"}))["count"], 1);
        } else {
            for _ in 0..2 {
                call(
                    t,
                    "POST",
                    "/ingest",
                    body.clone(),
                    &[("Idempotency-Key", &format!("secret-fixture-{key}"))],
                    200,
                );
            }
        }
        let accepted = check("accept", before, old, before, index == 2);
        let source = if file { "s3" } else { "http" };
        let meter = job(&accepted, "metering");
        let trace = &meter["trace_id"];
        assert_eq!(trace.as_str().unwrap().len(), 32);
        assert!(!traces.contains(trace));
        traces.push(trace.clone());
        assert!(
            accepted["entities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|e| e["type"] == "usage" && e["id"] == key && e["input_revision"] == revision)
        );
        let verify = |snap: &Value, stage: &str, parent: &Value| {
            let j = job(snap, stage);
            assert_eq!(j["customer_id"], owner["id"], "{j}");
            assert_eq!(j["input_revision"], revision);
            assert_eq!(j["trace_id"], *trace);
            assert_eq!(j["cause"], source);
            if stage != "metering" {
                assert_eq!(j["parent"], parent["id"]);
                if stage != "webhook" {
                    assert_eq!(j["usage_revision"], revision);
                    assert_eq!(j["correlation_id"], meter["correlation_id"]);
                }
            }
        };
        verify(&accepted, "metering", &Value::Null);
        let already = index == 2;
        advance(&c, base + 1);
        let metered = check("metering", after, old, before, already);
        verify(&metered, "rating", meter);
        advance(&c, base + 2);
        let rated = check("rating", after, old, before, already);
        verify(&rated, "ledger", job(&metered, "rating"));
        advance(&c, base + 3);
        let posted = check("ledger", after, new, before, already);
        // Calendar wakes may inherit the same cause, input and parent.
        // They are not another usage posting for this customer.
        for wake in posted["entities"].as_array().unwrap().iter().filter(|e| {
            e["type"] == "job" && e["stage"] == "ledger" && e["usage_revision"].is_null()
        }) {
            assert!(wake["customer_id"].is_null());
        }
        for stage in ["invoice", "alert"] {
            verify(&posted, stage, job(&rated, "ledger"));
        }
        let evaluation = job(&posted, "alert");
        assert!(evaluation["observation"].is_u64());
        advance(&c, base + 4);
        let invoiced = check("invoice", after, new, after, already);
        advance(&c, base + 5);
        let evaluated = check("alert", after, new, after, index > 0);
        for state in [&accepted, &metered, &rated, &posted, &invoiced, &evaluated] {
            checkpoints.push(cursor(state));
        }
        if file {
            verify(&evaluated, "webhook", evaluation);
            for row in [entity(&evaluated, "delivery"), job(&evaluated, "webhook")] {
                assert_eq!(row["event_type"], DROP);
                assert_eq!(row["customer_id"], owner["id"]);
                assert_eq!(row["trace_id"], *trace);
            }
            assert_eq!(entity(&evaluated, "delivery")["status"], "pending");
            receiver.empty();
            advance(&c, base + 6);
            let initial_receipt = receiver.next();
            let first = initial_receipt.checked(secret);
            receipts.push((initial_receipt.timestamp.clone(), received.recv().unwrap()));
            assert_eq!(first["type"], DROP);
            let retry = check("retry", after, new, after, true);
            assert_eq!(entity(&retry, "delivery")["status"], "retrying");
            assert_eq!(entity(&retry, "delivery")["http_status"], 503);
            assert_eq!(job(&retry, "webhook")["attempt"], 2);
            let seq = entity(&retry, "queue")["event_sequence"].clone();
            call(t, "POST", "/ingest", body, &[], 200);
            let duplicate = check("duplicate", after, new, after, true);
            assert_eq!(entity(&duplicate, "queue")["event_sequence"], seq);
            advance(&c, base + 11);
            let resent = receiver.next();
            assert_eq!(resent.checked(secret), first);
            assert!(
                resent.raw == initial_receipt.raw && resent.signature != initial_receipt.signature
            );
            receipts.push((resent.timestamp, received.recv().unwrap()));
            let ack = check("delivered", after, new, after, true);
            let delivered = entity(&ack, "delivery");
            assert_eq!(delivered["event_id"], first["id"]);
            assert_eq!(delivered["endpoint_id"], endpoint["id"]);
            assert_eq!(delivered["event_type"], DROP);
            assert_eq!(delivered["status"], "delivered");
            assert_eq!(delivered["http_status"], 204);
            assert_eq!(delivered["trace_id"], *trace);
            assert_eq!(delivered["customer_id"], owner["id"]);
            checkpoints.extend([cursor(&retry), cursor(&duplicate), cursor(&ack)]);
        }
    }
    c.ok(json!({"op":"advance","to":"2026-04-01T12:00:01Z"}));
    let end = connect(t).1;
    let overage = entity(&end, "overage");
    let invoice = &current(t, "/invoices")["data"][0];
    assert_eq!(overage["invoice_id"], invoice["id"]);
    assert_eq!(overage["status"], "issued");
    assert_eq!(overage["amount"], "5.00");
    assert_eq!(overage["amount"], invoice["amount_due"]);
    let quantity = invoice["line_items"][0]["quantity"].as_u64().unwrap();
    assert_eq!(quantity, 60);
    assert_eq!(current(t, BALANCE)["balance"], 0);
    assert_eq!(
        current(t, &rule)["balance_alert_status"][0]["in_alert"],
        true
    );
    timeline.observe("issued", &end, 60, 0, &invoice["amount_due"], true);
    receiver.empty();
    let all = replay(t, &initial);
    let wire = serde_json::to_string(&all).unwrap();
    for token in [
        secret,
        "traceparent",
        "carrier",
        "span_id",
        "source-bucket",
        "secret-fixture",
    ] {
        assert!(!wire.contains(token));
    }
    let count = |kind: &str| all.iter().filter(|e| e["kind"] == kind).count();
    assert_eq!(count("request.replayed"), 2);
    assert_eq!(count("request.duplicate"), 1);
    assert_eq!(count("usage.accepted"), 3);
    assert_eq!(count("credit.consumed"), 3);
    assert_eq!(count("delivery.delivered"), 1);
    for (i, key) in ["first", "cross", "overage"].iter().enumerate() {
        let find = |kind: &str| {
            all.iter()
                .find(|f| f["kind"] == kind && f["trace_id"] == traces[i])
                .unwrap_or_else(|| panic!("missing {kind} for {key}"))
        };
        let accepted = find("usage.accepted");
        assert_eq!(accepted["entity"]["id"], *key);
        let request = find("request.accepted");
        assert_eq!(accepted["causation_id"], request["entity"]["id"]);
        let work = all
            .iter()
            .find(|e| {
                e["kind"] == "job.enqueued"
                    && e["entity"]["stage"] == "metering"
                    && e["trace_id"] == traces[i]
            })
            .unwrap();
        if i == 1 {
            assert_eq!(work["causation_id"], request["causation_id"]);
            assert_eq!(work["causation_id"], find("job.started")["entity"]["id"]);
        } else {
            assert_eq!(work["causation_id"], request["entity"]["id"]);
        }
        let debit = find("credit.consumed");
        assert!(all.iter().any(|e| e["kind"] == "job.completed"
            && e["entity"]["id"] == debit["causation_id"]
            && e["entity"]["stage"] == "ledger"));
    }
    let slice = all.iter().position(|f| f["kind"] == "job.retry").unwrap();
    assert_eq!(replay(t, &all[slice]), all[slice + 1..]);
    timeline.verify(&c, &end, &all, &receipts, &path, secret);
    capture(
        if workers == 1 {
            "queued-stages.json"
        } else {
            "queued-stages-4.json"
        },
        &json!({"snapshot":initial,"events":all,"checkpoints":checkpoints,"final":end["entities"]}),
    );
}

#[test]
fn attribution_uses_the_whole_revision_and_verified_signed_intent() {
    let c = client(
        "owners",
        json!({"execution":{"mode":"queued","paused":["rating","webhook"]}}),
    );
    let t = &c.twin;
    let endpoint = post(
        t,
        "/webhook_endpoints",
        json!({"url":URL,"enabled_event_types":["customer.created","resource_event.test"]}),
    );
    let a = customer(t);
    let b = post(
        t,
        "/customers",
        json!({"name":"Other","email":"other@example.invalid","external_customer_id":"other"}),
    );
    let mut unverified = b.clone();
    unverified["id"] = json!("secret-fixture");
    let fake = c.ok(json!({"op":"webhook","event_type":"customer.created","fields":{"customer":unverified,"properties":{}}}));
    let generic = c.ok(json!({"op":"webhook","event_type":"resource_event.test","fields":{"properties":{"customer_id":a["id"]}}}));
    let state = connect(t).1;
    let intents = c.inspect();
    for ty in ["job", "delivery"] {
        let signed: Vec<_> = state["entities"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == ty && e["endpoint_id"] == endpoint["id"])
            .collect();
        assert_eq!(signed.len(), 4);
        for row in signed {
            let intent = intents["outbox"]
                .as_array()
                .unwrap()
                .iter()
                .find(|i| i["id"] == row["event_id"])
                .unwrap();
            assert_eq!(row["event_type"], intent["event_type"]);
            assert_eq!(row["customer_id"], intent["customer_id"]);
            if row["event_id"] == fake["event_id"] || row["event_id"] == generic["event_id"] {
                assert!(row["customer_id"].is_null());
            } else {
                assert!(row["customer_id"] == a["id"] || row["customer_id"] == b["id"]);
            }
        }
    }

    let report = |key: &str, alias: &str| {
        let mut row = upload(key, json!(1));
        row["external_customer_id"] = json!(alias);
        row
    };
    let ingest = |events: Value| call(t, "POST", "/ingest", json!({"events":events}), &[], 200);
    ingest(json!([report("a", "sample"), report("b", "other")]));
    ingest(json!([report("c", "sample"), report("d", "sample")]));
    ingest(json!([report("e", "other")]));
    ingest(json!([report("f", "later")]));
    ingest(json!([report("collision", a["id"].as_str().unwrap())]));
    let before = connect(t).1;
    let collision = replay(t, &state);
    for kind in ["request.accepted", "usage.accepted"] {
        let frame = collision
            .iter()
            .find(|f| f["kind"] == kind && f["entity"]["event_id"] == "collision")
            .unwrap();
        assert!(frame["entity"]["customer_id"].is_null());
    }
    let jobs = |snap: &Value, stage: &str| {
        snap["entities"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|e| e["type"] == "job" && e["stage"] == stage)
            .map(|j| {
                (
                    j["input_revision"].as_u64().unwrap(),
                    j["customer_id"].clone(),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>()
    };
    let mut owners = std::collections::BTreeMap::from([
        (2, Value::Null),
        (4, a["id"].clone()),
        (5, b["id"].clone()),
        (6, Value::Null),
        (7, Value::Null),
    ]);
    assert_eq!(jobs(&before, "metering"), owners);
    let later = post(
        t,
        "/customers",
        json!({"name":"Later","email":"later@example.invalid","external_customer_id":"later"}),
    );
    owners.insert(6, later["id"].clone());
    let resolved = connect(t).1;
    assert_eq!(jobs(&resolved, "metering"), owners);
    let frames = replay(t, &before);
    let change = frames
        .iter()
        .find(|f| f["kind"] == "job.attribution")
        .unwrap();
    assert_eq!(change["entity"]["customer_id"], later["id"]);
    assert!(change["previous"]["customer_id"].is_null());
    assert!(change.get("event_sequence").is_none());
    c.ok(json!({"op":"drain","limit":100}));
    let rated = connect(t).1;
    assert_eq!(jobs(&rated, "rating"), owners);
    c.ok(json!({"op":"resume","stage":"rating"}));
    assert_eq!(entity(&connect(t).1, "queue")["ready"], 1);
    c.ok(json!({"op":"checkpoint","label":"after"}));
    c.ok(json!({"op":"restore","label":"after"}));
    assert_eq!(jobs(&connect(t).1, "rating"), owners);
}
