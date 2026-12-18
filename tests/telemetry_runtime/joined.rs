use super::*;
use orb_twin::telemetry::MAX_LINKS;
use std::time::{Duration, Instant};

const DROP: &str = "customer.credit_balance_dropped";
const CREDITS: &str = "/customers/external_customer_id/sample/credits";

fn event(i: u32, units: u32) -> Value {
    json!({"idempotency_key":format!("private-event-key-{i}"), "event_name":"calls",
        "timestamp":"2026-03-01T00:00:00Z","external_customer_id":"sample",
        "properties":{"units":units}})
}

fn plan(c: &Client) {
    let create = |path: &str, body| post(c, path, body, 201);
    create(
        "/customers",
        json!({"name":"Synthetic","external_customer_id":"sample",
        "email":"private@example.invalid","currency":"USD"}),
    );
    create(
        &format!("{CREDITS}/ledger_entry"),
        json!({"entry_type":"increment","currency":"credits","amount":100}),
    );
    let item = create("/items", json!({"name":"Calls"}));
    let metric = create(
        "/metrics",
        json!({"name":"Calls","item_id":item["id"],"status":"active","description":null,
        "sql":"SELECT SUM(units) FROM events WHERE event_name = 'calls'"}),
    );
    let plan = create(
        "/plans",
        json!({"name":"Calls","currency":"USD","prices":[{"price":{
        "name":"Calls","currency":"credits","cadence":"monthly","item_id":item["id"],"billable_metric_id":metric["id"],
        "model_type":"unit","unit_config":{"unit_amount":"2"},"conversion_rate":0.25}}]}),
    );
    create(
        "/subscriptions",
        json!({"external_customer_id":"sample","plan_id":plan["id"],"auto_issuance":true}),
    );
    c.ok(advance(1));
}

fn book(c: &Client) -> Value {
    let get = |path: &str| {
        let reply = c.twin.get(path);
        assert_eq!(reply.status, 200, "{reply:?}");
        reply.body
    };
    let balance = get(&format!("{CREDITS}/balance?currency=credits"));
    let debits = get(&format!(
        "{CREDITS}/ledger?currency=credits&entry_type=decrement"
    ));
    assert_eq!(balance["balance"], 0);
    assert_eq!(debits["data"].as_array().unwrap().len(), 1);
    assert_eq!(debits["data"][0]["amount"], 100);
    c.ok(json!({"op":"advance","to":"2026-04-01T12:01:00Z"}));
    let bills = get("/invoices");
    assert_eq!(bills["data"].as_array().unwrap().len(), 1);
    let bill = &bills["data"][0];
    assert_eq!(bill["status"], "issued");
    assert_eq!(bill["amount_due"], "5.00");
    assert_eq!(bill["line_items"][0]["quantity"], 60);
    assert_eq!(bill["line_items"][0]["credits_applied"], "100.00");
    json!([balance, debits, bills])
}

fn until(mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(6),
            "worker did not reach test boundary"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn drain() -> Value {
    json!({"op":"drain","limit":200})
}

fn by_source<'a>(rows: &'a [Value], name: &str, stage: &str, source: &str) -> &'a Value {
    &rows
        .iter()
        .rev()
        .find(|r| r["name"] == name && r["labels"] == json!({"stage":stage,"source":source}))
        .unwrap_or_else(|| panic!("missing {name} for {stage} {source}"))["value"]
}

fn verify_metrics(rows: &[Value], inspect: &Value) {
    let spans: Vec<_> = rows.iter().filter(|r| r["type"] == "span").collect();
    for row in rows.iter().filter(|r| r["type"] == "metric") {
        assert!(
            row["labels"]
                .as_object()
                .unwrap()
                .keys()
                .all(|k| matches!(k.as_str(), "stage" | "source"))
        );
    }
    for (source, count) in [("http", 3), ("s3", 2)] {
        assert_eq!(
            by_source(rows, "orb.rows.accepted", "accept", source),
            count
        );
        assert_eq!(by_source(rows, "orb.rows.duplicate", "accept", source), 1);
        for stage in ["metering", "rating", "ledger", "invoice", "alert"] {
            let committed: Vec<_> = spans
                .iter()
                .copied()
                .filter(|s| s["name"] == stage && s["attributes"]["source"] == source)
                .collect();
            assert_eq!(
                committed
                    .iter()
                    .filter(|s| s["attributes"]["outcome"] == "success")
                    .count(),
                count as usize
            );
            for (name, values) in [
                (
                    "orb.processing",
                    committed
                        .iter()
                        .map(|s| s["attributes"]["processing_ms"].as_f64().unwrap())
                        .collect::<Vec<_>>(),
                ),
                (
                    "orb.queue.wait",
                    committed
                        .iter()
                        .map(|s| s["events"][0]["attributes"]["elapsed_ms"].as_f64().unwrap())
                        .collect(),
                ),
            ] {
                let histogram = by_source(rows, name, stage, source);
                let sum: f64 = values.iter().sum();
                assert_eq!(histogram["count"], values.len());
                assert!((histogram["sum"].as_f64().unwrap() - sum).abs() < 0.00001);
                assert_eq!(
                    histogram["bucket_counts"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|n| n.as_u64().unwrap())
                        .sum::<u64>(),
                    values.len() as u64
                );
            }
        }
    }
    for stage in [
        "metering", "rating", "ledger", "invoice", "alert", "webhook", "s3",
    ] {
        let depth = inspect["pending"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|j| j["stage"] == stage)
            .count();
        assert_eq!(point(rows, "orb.queue.depth", stage), depth);
        assert_eq!(point(rows, "orb.workers.active", stage), 0);
        if depth == 0 {
            assert_eq!(point(rows, "orb.queue.oldest", stage).as_f64(), Some(0.));
        }
    }
    for stage in ["metering", "rating"] {
        let publications: Vec<_> = spans
            .iter()
            .copied()
            .filter(|s| s["name"] == stage && s["attributes"]["outcome"] == "success")
            .collect();
        assert_eq!(publications.len(), 5);
        assert_eq!(publications[0]["links"], json!([]));
        for w in publications.windows(2) {
            assert_eq!(
                w[1]["links"],
                json!([{"trace_id":w[0]["trace_id"],"span_id":w[0]["span_id"]}])
            );
        }
    }
    assert_eq!(by_source(rows, "orb.retries", "rating", "http"), 1);
    assert_eq!(by_source(rows, "orb.retries", "webhook", "s3"), 1);
    let hooks: Vec<_> = spans
        .iter()
        .copied()
        .filter(|s| s["name"] == "webhook")
        .collect();
    assert_eq!(hooks.len(), 2);
    assert_eq!(hooks[0]["events"][1]["name"], "retry");
    assert_eq!(hooks[1]["parent_span_id"], hooks[0]["span_id"]);
    assert!(hooks[0]["attributes"].get("notification_lag_ms").is_none());
    let lag = by_source(rows, "orb.notification.lag", "webhook", "s3");
    assert_eq!(lag["count"], 1);
    assert_eq!(lag["sum"], hooks[1]["attributes"]["notification_lag_ms"]);
    for s in spans.iter().filter(|s| !s["parent_span_id"].is_null()) {
        let parent = spans
            .iter()
            .find(|p| p["span_id"] == s["parent_span_id"])
            .unwrap();
        assert_eq!(s["trace_id"], parent["trace_id"]);
        if matches!(
            s["name"].as_str(),
            Some("metering" | "rating" | "ledger" | "invoice" | "alert" | "webhook")
        ) && matches!(s["attributes"]["source"].as_str(), Some("http" | "s3"))
        {
            let expected = match s["name"].as_str().unwrap() {
                name if s["attributes"]["attempt"] == 2 => name,
                "metering" => "accept",
                "rating" => "metering",
                "ledger" => "rating",
                "invoice" | "alert" => "ledger",
                "webhook" => "alert",
                _ => unreachable!(),
            };
            assert_eq!(parent["name"], expected, "{s}");
        }
    }
}

#[test]
fn pooled_http_jsonl_csv_and_signed_retry_match_disabled_billing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("pooled.jsonl");
    let mut reference = None;
    for enabled in [false, true] {
        let db = dir.path().join(format!("{enabled}.db"));
        let c = launch(&db, enabled.then_some(&path));
        let ready = c.ok(setup());
        plan(&c);
        post(
            &c,
            "/alerts/external_customer_id/sample",
            json!({"type":"credit_balance_dropped","currency":"credits","thresholds":[{"value":20}]}),
            201,
        );
        let endpoint = post(
            &c,
            "/webhook_endpoints",
            json!({"url":URL,"enabled_event_types":[DROP]}),
            201,
        );
        let receiver = Recorder::attach(&c, URL, [500, 204]);
        c.ok(json!({"op":"pause","stage":"metering"}));
        let base = ready["s3"]["endpoint"].as_str().unwrap();
        let start = Instant::now();
        for (i, n) in [(1, 20), (2, 10), (3, 10), (3, 10)] {
            post(&c, "/ingest", json!({"events":[event(i,n)]}), 200);
        }
        upload(
            base,
            "input.jsonl",
            &format!("{}\n{}\n", event(3, 10), event(4, 5)),
        );
        upload(
            base,
            "input.csv",
            "idempotency_key,event_name,external_customer_id,timestamp,units\r\nprivate-event-key-5,calls,sample,2026-03-01T00:00:00Z,15\r\n",
        );
        assert_eq!(c.ok(drain())["count"], 2);
        let acceptance = start.elapsed();
        c.ok(json!({"op":"hold","stage":"metering"}));
        c.ok(json!({"op":"resume","stage":"metering"}));
        std::thread::scope(|s| {
            let drive = s.spawn(|| c.ok(drain()));
            until(|| {
                let w = c.ok(json!({"op":"workers"}));
                w["active"]["metering"] == 4
                    && w["claims"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .all(|j| j["phase"] == "calculated")
            });
            if enabled {
                let held = records(&c, &path);
                assert_eq!(point(&held, "orb.workers.active", "metering"), 4);
                assert_eq!(point(&held, "orb.queue.depth", "metering"), 5);
                assert!(held.iter().all(|r| r["name"] != "metering"));
            }
            // Invalidate all four speculative computations before publication.
            c.ok(json!({"op":"pause","stage":"metering"}));
            c.ok(json!({"op":"release"}));
            assert_eq!(drive.join().unwrap()["count"], 0);
        });
        if enabled {
            let canceled = records(&c, &path);
            assert_eq!(point(&canceled, "orb.workers.active", "metering"), 0);
            assert!(canceled.iter().all(|r| r["name"] != "metering"));
        }
        c.ok(json!({"op":"arrange","operation":"stage","stage":"rating","outcomes":["timeout"]}));
        c.ok(json!({"op":"resume","stage":"metering"}));
        let start = Instant::now();
        c.ok(advance(9));
        eprintln!(
            "capture={enabled} pooled acceptance={acceptance:?} billing and signed retry={:?}",
            start.elapsed()
        );
        let first = receiver.next();
        let hook = first.checked(endpoint["secret"].as_str().unwrap());
        assert_eq!(hook["type"], DROP);
        assert_eq!(first.raw, receiver.next().raw);
        receiver.empty();
        let inspection = c.inspect();
        assert_eq!(
            inspection["queue"]["revisions"],
            json!({"metering":5,"rating":5,"ledger":5,"invoice":5,"alert":5})
        );
        if enabled {
            let rows = records(&c, &path);
            assert!(
                !fs::read_to_string(&path)
                    .unwrap()
                    .contains(endpoint["secret"].as_str().unwrap())
            );
            verify_metrics(&rows, &inspection);
            if let Some(output) = std::env::var_os("ORB_TEST_JOINED_CAPTURE") {
                assert!(!Path::new(&output).exists());
                fs::copy(&path, output).unwrap();
            }
        } else {
            assert!(!path.exists());
            let bytes: Vec<u8> = Connection::open(&db)
                .unwrap()
                .query_row("SELECT state FROM twin_v1 WHERE label=''", [], |r| r.get(0))
                .unwrap();
            let text = String::from_utf8(bytes).unwrap();
            for key in ["carrier", "trace_id", "traceparent"] {
                assert!(!text.contains(key));
            }
        }
        let result = json!([book(&c), hook, inspection["attempts"], ready["fingerprint"]]);
        assert_eq!(reference.get_or_insert(result.clone()), &result);
    }
}

#[test]
fn staged_requests_link_to_one_reflection_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let path = dir.path().join("stage.jsonl");
    let (c, _) = start(&db, Some(&path));
    let endpoint = post(
        &c,
        "/webhook_endpoints",
        json!({"url":URL,"enabled_event_types":["backfill.reflected"]}),
        201,
    );
    let doc = schedule(&c);
    let target = format!("/ingest?backfill_id={}", doc["id"].as_str().unwrap());
    for i in 0..MAX_LINKS + 2 {
        let mut row = event(i as u32, 1);
        row["timestamp"] = json!("2026-02-26T01:00:00Z");
        post(&c, &target, json!({"events":[row,row]}), 200);
    }
    let rows = records(&c, &path);
    let accepted: Vec<_> = rows.iter().filter(|s| s["name"] == "accept").collect();
    assert_eq!(accepted.len(), MAX_LINKS + 2);
    for counter in ["orb.rows.accepted", "orb.rows.duplicate"] {
        assert_eq!(by_source(&rows, counter, "accept", "http"), MAX_LINKS + 2);
    }
    assert!(
        c.inspect()["queue"]["revisions"]
            .as_object()
            .unwrap()
            .is_empty()
    );
    drop(c);
    let path = dir.path().join("reflect.jsonl");
    let (c, _) = start(&db, Some(&path));
    let receiver = Recorder::attach(&c, URL, [204]);
    // Explicit close replaces the timer, retaining the staged causes.
    post(
        &c,
        &format!("/events/backfills/{}/close", doc["id"].as_str().unwrap()),
        Value::Null,
        200,
    );
    c.ok(advance(3));
    receiver
        .next()
        .checked(endpoint["secret"].as_str().unwrap());
    let tail = records(&c, &path);
    let reflected = tail.iter().find(|r| r["name"] == "backfill").unwrap();
    let links = reflected["links"].as_array().unwrap();
    assert_eq!(links.len(), MAX_LINKS);
    for (link, input) in links.iter().zip(accepted) {
        assert_eq!(link["trace_id"], input["trace_id"]);
        assert_eq!(link["span_id"], input["span_id"]);
    }
    let hook = tail.iter().find(|r| r["name"] == "webhook").unwrap();
    assert_eq!(hook["parent_span_id"], reflected["span_id"]);
    assert!(hook["attributes"]["notification_lag_ms"].is_number());
    assert!(!c.inspect().to_string().contains("traceparent"));
}

#[test]
fn storage_failures_retry_the_worker_without_recounting_the_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("files.jsonl");
    let c = launch(&dir.path().join("db"), Some(&path));
    let ready = c.ok(setup());
    c.ok(json!({"op":"arrange","operation":"s3_read","outcomes":["timeout"]}));
    c.ok(json!({"op":"arrange","operation":"s3_ack","outcomes":["rejection"]}));
    upload(
        ready["s3"]["endpoint"].as_str().unwrap(),
        "input.jsonl",
        &event(1, 1).to_string(),
    );
    c.ok(advance(10));
    let rows = records(&c, &path);
    let attempts: Vec<_> = rows.iter().filter(|r| r["name"] == "s3").collect();
    assert_eq!(attempts.len(), 3);
    for (i, reason) in ["timeout", "rejection"].into_iter().enumerate() {
        assert_eq!(attempts[i]["events"][1]["name"], "retry");
        assert_eq!(attempts[i]["events"][1]["attributes"]["reason"], reason);
        assert_eq!(attempts[i + 1]["parent_span_id"], attempts[i]["span_id"]);
        assert_eq!(attempts[i + 1]["trace_id"], attempts[i]["trace_id"]);
    }
    assert_eq!(attempts[2]["attributes"]["outcome"], "success");
    assert_eq!(point(&rows, "orb.retries", "s3"), 2);
    assert_eq!(point(&rows, "orb.rows.accepted", "accept"), 1);
    assert_eq!(point(&rows, "orb.processing", "metering")["count"], 1);
    assert_eq!(point(&rows, "orb.rows.duplicate", "accept"), 0);
}

#[test]
fn failed_ack_commit_cancels_the_attempt_without_counting_a_retry() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let path = dir.path().join("ack.jsonl");
    let (c, _) = start(&db, Some(&path));
    post(
        &c,
        "/webhook_endpoints",
        json!({"url": URL, "enabled_event_types":["resource_event.test"]}),
        201,
    );
    c.ok(json!({"op":"webhook","event_type":"resource_event.test","fields":{"properties":{"test":"raw-payload"}}}));
    let sql = Connection::open(&db).unwrap();
    let (release, wait) = tokio::sync::oneshot::channel();
    let receiver = Recorder::with_replies(&c, URL, [async move { wait.await.unwrap() }]);
    std::thread::scope(|s| {
        let drive = s.spawn(|| c.call(drain()));
        receiver.next();
        assert_eq!(
            point(&records(&c, &path), "orb.workers.active", "webhook"),
            1
        );
        sql.execute_batch("CREATE TRIGGER reject_ack BEFORE UPDATE ON twin_v1 BEGIN SELECT RAISE(ABORT,'rollback'); END;").unwrap();
        release.send(500).unwrap();
        assert_eq!(drive.join().unwrap()["error"], "control_rejected");
        sql.execute_batch("DROP TRIGGER reject_ack").unwrap();
    });
    let pending = c.inspect();
    assert_eq!(pending["attempts"], json!([]));
    assert_eq!(pending["pending"][0]["attempt"], 1);
    let rows = records(&c, &path);
    assert_eq!(point(&rows, "orb.workers.active", "webhook"), 0);
    assert_eq!(
        rows.iter().find(|r| r["name"] == "webhook").unwrap()["attributes"]["outcome"],
        "canceled"
    );
    assert!(rows.iter().all(|r| r["name"] != "orb.retries"));
    drop(receiver);
    let receiver = Recorder::attach(&c, URL, [204]);
    c.ok(drain());
    receiver.next();
    assert_eq!(c.inspect()["pending"], json!([]));
    let rows = records(&c, &path);
    assert_eq!(
        rows.iter()
            .filter(|r| r["name"] == "webhook" && r["attributes"]["outcome"] == "success")
            .count(),
        1
    );
    assert!(rows.iter().all(|r| r["name"] != "orb.retries"));
}

// This child serves the actual private control and file listeners, SQLite
// store and queued workers. Only the local writer is replaced. No production
// test flags or allowances in the network policy.
fn gated_service(root: &Path) {
    use orb_twin::{
        fixture,
        runtime::Control,
        telemetry::{CAPTURE_BYTES, QUEUE_CAPACITY, Telemetry},
    };
    use std::{io, path::PathBuf};
    struct Gate(PathBuf);
    impl io::Write for Gate {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            fs::write(self.0.join("blocked"), [])?;
            until(|| self.0.join("release").exists());
            Err(io::Error::other("test sink failed"))
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            let path = root.to_owned();
            let active = Control::start_with_exporter(
                fixture::load(fixture::Options::default()).unwrap(),
                String::new(),
                Some(&root.join("socket")),
                Some(&root.join("db")),
                move || {
                    let capture = Telemetry::writer(Gate(path.clone()), CAPTURE_BYTES).unwrap();
                    let sdk = capture.clone();
                    let path = path.clone();
                    std::thread::spawn(move || {
                        until(|| path.join("blocked").exists());
                        // Fill the queue with real cumulative snapshots while the
                        // first object enqueue span is stuck in write().
                        for _ in 0..=QUEUE_CAPACITY {
                            sdk.flush(Duration::ZERO);
                            if sdk.dropped() > 0 {
                                break;
                            }
                        }
                        assert!(sdk.dropped() > 0);
                        fs::write(path.join("full"), []).unwrap();
                    });
                    capture
                },
            )
            .unwrap();
            offline::restrict().unwrap();
            // The same blocking pool runs billing computations. Demand an
            // actual policy denial, since a refused connection proves nothing.
            tokio::task::spawn_blocking(|| {
                use std::net::{TcpStream, UdpSocket};
                let local = "127.0.0.1:1";
                let tcp = TcpStream::connect(local).unwrap_err();
                let udp = UdpSocket::bind("127.0.0.1:0")
                    .and_then(|socket| socket.connect(local))
                    .unwrap_err();
                assert_eq!(tcp.kind(), io::ErrorKind::PermissionDenied);
                assert_eq!(udp.kind(), io::ErrorKind::PermissionDenied);
            })
            .await
            .unwrap();
            let start = Instant::now();
            while !root.join("done").exists() {
                assert!(start.elapsed() < Duration::from_secs(18));
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            active.get().unwrap().shutdown().await;
        });
}

#[test]
fn blocked_and_failed_export_do_not_stop_the_service() {
    use orb_twin::telemetry::QUEUE_CAPACITY;
    if let Some(dir) = std::env::var_os("ORB_TEST_GATED_SERVICE") {
        return gated_service(Path::new(&dir));
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let db = root.join("db");
    let c = launch(&db, None);
    c.ok(setup());
    plan(&c);
    for i in 0..3 {
        post(&c, "/ingest", json!({"events":[event(i,10)]}), 200);
    }
    let scope = c.scope.clone();
    drop(c);
    let mut child = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "joined::blocked_and_failed_export_do_not_stop_the_service",
        ])
        .env_clear()
        .env("ORB_TEST_GATED_SERVICE", root)
        .spawn()
        .unwrap();
    let socket = root.join("socket/control.sock");
    until(|| socket.exists());
    let call = |command: Value| {
        let result = control::exchange(&socket, json!({"scope":scope,"command":command}));
        assert!(result.get("error").is_none(), "{result}");
        result
    };
    let ready = call(setup());
    let base = ready["s3"]["endpoint"].as_str().unwrap();
    upload(base, "blocked.jsonl", &event(3, 10).to_string());
    until(|| root.join("full").exists());
    let flush = || call(json!({"op":"telemetry_flush"}));
    let before = flush();
    assert_eq!(before["flushed"], false);
    assert!(before["dropped"].as_u64().unwrap() > 0);
    call(drain());
    assert_eq!(
        call(json!({"op":"inspect"}))["queue"]["revisions"]["ledger"],
        4
    );
    let blocked = flush();
    assert!(blocked["dropped"].as_u64().unwrap() > before["dropped"].as_u64().unwrap());
    assert!(!root.join("release").exists());
    fs::write(root.join("release"), []).unwrap();
    until(|| flush()["dropped"].as_u64().unwrap() >= QUEUE_CAPACITY as u64);
    upload(base, "failed.jsonl", &event(4, 20).to_string());
    call(drain());
    assert_eq!(
        call(json!({"op":"inspect"}))["queue"]["revisions"]["ledger"],
        5
    );
    let failed = flush();
    assert_eq!(failed["flushed"], false);
    eprintln!(
        "gated capacity={QUEUE_CAPACITY} full={before} after billing={blocked} after failure={failed}"
    );
    fs::write(root.join("done"), []).unwrap();
    assert!(child.wait().unwrap().success());
    let c = launch(&db, None);
    c.ok(setup());
    book(&c);
}

#[test]
fn opt_in_mid_queue_and_failed_http_commit_do_not_invent_samples() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("db");
    let path = dir.path().join("opt-in.jsonl");
    let c = launch(&db, None);
    c.ok(setup());
    post(&c, "/ingest", json!({"events":[event(1,1)]}), 200);
    drop(c);

    let c = launch(&db, Some(&path));
    c.ok(setup());
    let before = c.inspect();
    assert!(before["pending"][0].get("trace_id").is_none());
    let sql = Connection::open(&db).unwrap();
    sql.execute_batch("CREATE TRIGGER reject_accept BEFORE UPDATE ON twin_v1 BEGIN SELECT RAISE(ABORT,'rollback'); END;").unwrap();
    post(
        &c,
        "/ingest",
        json!({"events":[event(2,1),event(2,1)]}),
        500,
    );
    sql.execute_batch("DROP TRIGGER reject_accept").unwrap();
    post(
        &c,
        "/ingest",
        json!({"events":[event(2,1),event(2,2)]}),
        400,
    );
    assert_eq!(c.inspect(), before);
    let initial = records(&c, &path);
    assert_eq!(point(&initial, "orb.queue.depth", "metering"), 1);
    assert!(initial.iter().all(|r| r["name"] != "orb.queue.oldest"
        && r["type"] != "span"
        && !r["name"].as_str().unwrap().starts_with("orb.rows.")));
    c.ok(drain());
    let rows = records(&c, &path);
    let root = rows.iter().find(|r| r["name"] == "metering").unwrap();
    assert_eq!(root["parent_span_id"], Value::Null);
    assert_eq!(root["events"], json!([]));
    assert!(
        rows.iter()
            .all(|r| r["name"] != "orb.queue.wait" || r["labels"]["stage"] != "metering")
    );
    let inspection = c.inspect();
    for e in inspection["queue"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .skip(1)
    {
        assert_eq!(e["job"]["trace_id"], root["trace_id"]);
    }
    post(
        &c,
        "/ingest",
        json!({"events":[event(2,1),event(2,1)]}),
        200,
    );
    let rows = records(&c, &path);
    for counter in ["orb.rows.accepted", "orb.rows.duplicate"] {
        assert_eq!(by_source(&rows, counter, "accept", "http"), 1);
    }
}
