//! Real offline service, SQLite, private clock and signed webhook transport.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "telemetry_runtime/joined.rs"]
mod joined;
#[path = "../src/offline.rs"]
mod offline;
#[path = "webhooks/receiver.rs"]
mod receiver;

use common::{DEFAULT, Options, Twin, Workspace};
use control::Client;
use receiver::Recorder;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::{fs, path::Path};

const URL: &str = "https://telemetry.example.invalid/private-receiver";

fn launch(db: &Path, path: Option<&Path>) -> Client {
    let root = Workspace::clean();
    let mut command = root.command(&["--control", "private", "--database"]);
    command.arg(db);
    if let Some(path) = path {
        command.arg("--telemetry").arg(path);
    }
    let socket = root.0.path().join("private/control.sock");
    let twin = Twin::start_process(root, &mut command, Some(DEFAULT));
    Client {
        twin,
        socket,
        scope: json!({"run":"a","account":"synthetic","mode":"test"}),
    }
}

fn start(db: &Path, path: Option<&Path>) -> (Client, Value) {
    let client = launch(db, path);
    let ready = client.ok(json!({"op":"initialize","revision":"synthetic-1",
        "settings":{"execution":{"mode":"queued","delay_seconds":{"backfill":2}}}}));
    (client, ready["fingerprint"].clone())
}

fn advance(second: u32) -> Value {
    json!({"op":"advance","to":format!("2026-03-01T00:00:{second:02}Z")})
}

fn records(c: &Client, path: &Path) -> Vec<Value> {
    assert_eq!(
        c.ok(json!({"op":"telemetry_flush"})),
        json!({"enabled":true,"flushed":true,"dropped":0})
    );
    let text = fs::read_to_string(path).unwrap();
    for secret in [
        URL,
        common::KEY,
        "raw-payload",
        "private@example.invalid",
        "private-replay-token",
        "private-event-key",
        "traceparent",
        "customer_id",
        "idempotency",
    ] {
        assert!(!text.contains(secret), "{secret}");
    }
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn point<'a>(rows: &'a [Value], name: &str, stage: &str) -> &'a Value {
    let metric = rows
        .iter()
        .rev()
        .find(|r| r["name"] == name && r["labels"]["stage"] == stage)
        .unwrap_or_else(|| panic!("missing {name} for {stage}"));
    &metric["value"]
}

fn post(c: &Client, target: &str, body: Value, status: u16) -> Value {
    let response = c.twin.call(
        target,
        Options {
            method: "POST",
            body: (!body.is_null()).then_some(body),
            ..Default::default()
        },
    );
    assert_eq!(response.status, status, "{response:?}");
    response.body
}

fn schedule(c: &Client) -> Value {
    post(
        c,
        "/events/backfills",
        json!({
            "timeframe_start":"2026-02-26T00:00:00Z",
            "timeframe_end":"2026-02-27T00:00:00Z",
            "close_time":"2026-03-01T00:00:01Z"
        }),
        200,
    )
}

#[test]
fn retry_and_signed_ack_share_a_trace_across_restart_and_rollback() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("jobs.sqlite");
    let first = dir.path().join("first.jsonl");
    let second = dir.path().join("second.jsonl");
    let (c, fingerprint) = start(&db, Some(&first));
    let endpoint = post(
        &c,
        "/webhook_endpoints",
        json!({"url": URL, "enabled_event_types":["backfill.reflected"]}),
        201,
    );
    let secret = endpoint["secret"].as_str().unwrap();
    schedule(&c);
    c.ok(json!({"op":"arrange","operation":"stage","stage":"backfill","outcomes":["timeout"]}));
    let pending = c.inspect();
    let trace = &pending["pending"][0]["trace_id"];
    assert_eq!(trace.as_str().unwrap().len(), 32);
    assert_eq!(pending["queue"]["events"][0]["job"]["trace_id"], *trace);
    assert!(!pending.to_string().contains("traceparent"));
    let sql = Connection::open(&db).unwrap();
    sql.execute_batch("CREATE TRIGGER reject_update BEFORE UPDATE ON twin_v1 BEGIN SELECT RAISE(ABORT,'rollback'); END;").unwrap();
    assert_eq!(c.call(advance(3))["error"], "control_rejected");
    sql.execute_batch("DROP TRIGGER reject_update").unwrap();
    assert_eq!(c.inspect(), pending);
    let rollback = records(&c, &first);
    assert!(rollback.iter().all(|r| r["name"] != "backfill"));
    assert_eq!(point(&rollback, "orb.queue.depth", "backfill"), 1);
    let age = |rows: &[Value]| {
        point(rows, "orb.queue.oldest", "backfill")
            .as_f64()
            .unwrap()
    };
    assert!(age(&records(&c, &first)) > age(&rollback));
    assert_eq!(c.ok(advance(3))["count"], 1);
    assert_eq!(c.inspect()["pending"][0]["trace_id"], *trace);
    c.ok(json!({"op":"pause","stage":"webhook"}));
    assert_eq!(c.ok(advance(4))["count"], 1);
    assert_eq!(c.ok(advance(9))["count"], 0);
    c.ok(json!({"op":"resume","stage":"webhook"}));
    let receiver = Recorder::attach(&c, URL, [500]);
    assert_eq!(c.ok(json!({"op":"step"}))["count"], 1);
    let request = receiver.next();
    let hook = request.checked(secret);
    let retry = c.inspect();
    assert_eq!(retry["pending"][0]["trace_id"], *trace);
    assert_eq!(retry["pending"][0]["attempt"], 2);
    assert_eq!(retry["pending"][0]["event_id"], hook["id"]);
    let mut rows = records(&c, &first);
    assert_eq!(point(&rows, "orb.queue.wait", "backfill")["count"], 2);
    assert_eq!(point(&rows, "orb.retries", "backfill"), 1);
    assert_eq!(point(&rows, "orb.retries", "webhook"), 1);
    assert_eq!(point(&rows, "orb.queue.depth", "backfill"), 0);
    assert_eq!(point(&rows, "orb.queue.depth", "webhook"), 1);
    drop(receiver);
    drop(c);

    let (c, restored) = start(&db, Some(&second));
    assert_eq!(fingerprint, restored);
    assert_eq!(c.inspect(), retry);
    let receiver = Recorder::attach(&c, URL, [204]);
    assert_eq!(c.ok(advance(13))["count"], 0);
    receiver.empty();
    assert_eq!(c.ok(advance(14))["count"], 1);
    assert_eq!(receiver.next().checked(secret), hook);
    let done = c.inspect();
    assert_eq!(done["pending"], json!([]));
    assert_eq!(done["attempts"].as_array().unwrap().len(), 2);
    assert!(
        done["queue"]["events"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["job"]["trace_id"] == *trace)
    );
    let tail = records(&c, &second);
    for name in ["orb.queue.depth", "orb.workers.active"] {
        assert_eq!(point(&tail, name, "webhook"), 0);
    }
    assert_eq!(
        point(&tail, "orb.queue.oldest", "webhook").as_f64(),
        Some(0.)
    );
    rows.extend(tail);
    assert!(!json!(rows).to_string().contains(secret));
    let spans: Vec<_> = rows.iter().filter(|r| r["type"] == "span").collect();
    assert_eq!(
        spans
            .iter()
            .map(|s| s["name"].as_str().unwrap())
            .collect::<Vec<_>>(),
        ["enqueue", "backfill", "backfill", "webhook", "webhook"]
    );
    for pair in spans.windows(2) {
        assert_eq!(pair[1]["trace_id"], *trace);
        assert_eq!(pair[1]["parent_span_id"], pair[0]["span_id"]);
        assert_eq!(pair[1]["events"][0]["name"], "queue.wait");
    }
    assert_eq!(spans[1]["attributes"]["delay_seconds"], 2);
    assert_eq!(spans[1]["attributes"]["virtual_wait_ms"], 3000);
    assert_eq!(spans[1]["events"][1]["attributes"]["reason"], "timeout");
    assert_eq!(spans[2]["attributes"]["attempt"], 2);
    assert_eq!(spans[3]["attributes"]["virtual_lateness_ms"], 5000);
    assert_eq!(spans[3]["events"][1]["attributes"]["reason"], "rejection");
    assert_eq!(spans[4]["attributes"]["attempt"], 2);
    assert_eq!(spans[4]["attributes"]["outcome"], "success");
    if let Some(output) = std::env::var_os("ORB_TEST_RUNTIME_CAPTURE") {
        let mut file = fs::File::create_new(output).unwrap();
        use std::io::Write;
        for row in rows {
            writeln!(file, "{row}").unwrap();
        }
    }
}

#[test]
fn disabled_and_unwritable_destinations_preserve_outcomes_and_replay() {
    let dir = tempfile::tempdir().unwrap();
    let existing = dir.path().join("existing");
    fs::write(&existing, b"preserve").unwrap();
    let path = dir.path().join("good.jsonl");
    let mut expected = None;
    for (i, output) in [None, Some(existing.as_path()), Some(path.as_path())]
        .into_iter()
        .enumerate()
    {
        let db = dir.path().join(format!("{i}.sqlite"));
        let (c, fingerprint) = start(&db, output);
        let adjustment = json!({"op":"adjust","request":{"customer":"private@example.invalid","key":"private-replay-token","delta":7}});
        c.ok(json!({"op":"arrange","operation":"adjust","outcomes":["timeout"]}));
        assert_eq!(c.call(adjustment.clone())["error"], "transaction_failed");
        let result = c.ok(adjustment.clone());
        assert_eq!(result, c.ok(adjustment));
        assert_eq!(c.ok(json!({"op":"step"}))["count"], 1);
        let report = c.inspect();
        let outcomes = json!([
            fingerprint,
            result,
            report["balance"],
            report["changes"],
            report["callbacks"],
            report["attempts"],
            report["replay_count"]
        ]);
        assert_eq!(expected.get_or_insert(outcomes.clone()), &outcomes);
        if i < 2 {
            assert_eq!(c.ok(json!({"op":"telemetry_flush"}))["enabled"], false);
            let bytes: Vec<u8> = Connection::open(&db)
                .unwrap()
                .query_row("SELECT state FROM twin_v1 WHERE label=''", [], |r| r.get(0))
                .unwrap();
            let text = String::from_utf8(bytes).unwrap();
            for key in ["carrier", "trace_id", "traceparent"] {
                assert!(!text.contains(key));
            }
        } else {
            let rows = records(&c, &path);
            assert_eq!(rows.iter().filter(|r| r["name"] == "enqueue").count(), 1);
            assert_eq!(rows.iter().filter(|r| r["name"] == "deliver").count(), 1);
        }
    }
    assert_eq!(fs::read(existing).unwrap(), b"preserve");
}

#[test]
fn exhaustion_and_checkpoint_recovery_preserve_the_initial_parent() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("exhausted.jsonl");
    let (c, _) = start(&dir.path().join("db"), Some(&path));
    schedule(&c);
    c.ok(json!({"op":"checkpoint","label":"healthy"}));
    c.ok(
        json!({"op":"arrange","operation":"stage","stage":"backfill",
        "outcomes":["rejection","timeout","rejection"]}),
    );
    assert_eq!(c.ok(advance(10))["count"], 3);
    assert_eq!(c.inspect()["queue"]["exhausted"][0]["attempt"], 3);
    c.ok(json!({"op":"restore","label":"healthy"}));
    let before = records(&c, &path);
    assert_eq!(point(&before, "orb.queue.depth", "backfill"), 1);
    assert_eq!(point(&before, "orb.failures.terminal", "backfill"), 1);
    assert_eq!(point(&before, "orb.retries", "backfill"), 2);
    assert_eq!(c.ok(advance(10))["count"], 1);
    let rows = records(&c, &path);
    let spans: Vec<_> = rows.iter().filter(|r| r["name"] == "backfill").collect();
    assert_eq!(spans.len(), 4);
    assert_eq!(spans[2]["events"][1]["name"], "exhausted");
    assert_eq!(spans[3]["attributes"]["outcome"], "success");
    assert_eq!(spans[0]["trace_id"], spans[3]["trace_id"]);
    assert_eq!(spans[0]["parent_span_id"], spans[3]["parent_span_id"]);
    assert_ne!(spans[0]["span_id"], spans[3]["span_id"]);
}

#[test]
fn restore_during_signed_io_fences_the_span_and_keeps_the_job() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("fenced.jsonl");
    let db = dir.path().join("db");
    let (driver, _) = start(&db, Some(&path));
    let (admin, _) = start(&db, None);
    post(
        &driver,
        "/webhook_endpoints",
        json!({"url": URL, "enabled_event_types":["resource_event.test"]}),
        201,
    );
    driver.ok(json!({"op":"webhook","event_type":"resource_event.test","fields":{"properties":{"test":"raw-payload"}}}));
    driver.ok(json!({"op":"checkpoint","label":"before"}));
    let (release, wait) = tokio::sync::oneshot::channel();
    let receiver = Recorder::with_replies(&driver, URL, [async move { wait.await.unwrap() }]);
    std::thread::scope(|s| {
        let drive = s.spawn(|| driver.call(advance(1)));
        receiver.next();
        admin.ok(json!({"op":"restore","label":"before"}));
        release.send(204).unwrap();
        assert_eq!(drive.join().unwrap()["error"], "control_rejected");
    });
    let rows = records(&driver, &path);
    let hook = rows.iter().find(|r| r["name"] == "webhook").unwrap();
    assert_eq!(hook["attributes"]["outcome"], "canceled");
    assert_eq!(point(&rows, "orb.workers.active", "webhook"), 0);
    assert_eq!(driver.inspect()["attempts"], json!([]));
    assert_eq!(driver.inspect()["pending"][0]["trace_id"], hook["trace_id"]);
}

fn upload(endpoint: &str, key: &str, body: &str) {
    use std::{
        io::{Read, Write},
        net::{Ipv4Addr, TcpStream},
        time::Duration,
    };
    let (port, token) = endpoint
        .strip_prefix("http://127.0.0.1:")
        .unwrap()
        .split_once('/')
        .unwrap();
    let mut socket =
        TcpStream::connect((Ipv4Addr::LOCALHOST, port.parse::<u16>().unwrap())).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    write!(socket, "PUT /{token}/source-bucket/{key} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
    let mut response = String::new();
    socket.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"));
}

fn setup() -> Value {
    json!({"op":"initialize","revision":"synthetic-1",
    "settings":{"execution":{"mode":"queued","workers":4},"providers":{"s3":{
        "csv_types":{"units":"number"},
        "bucket":"source-bucket","dead_letter_bucket":"fail-bucket","region":"eu-west-1",
        "queue_arn":"arn:aws:sqs:eu-west-1:000000000000:orb-events",
        "source_access":["s3:ListBucket","s3:GetObject","s3:GetObjectAcl"],
        "dead_letter_access":["s3:ListBucket","s3:GetObject","s3:GetObjectAcl","s3:PutObject","s3:PutObjectAcl"]
    }}}})
}

#[test]
fn http_and_jsonl_count_only_committed_batches_and_parent_metering_and_notifications() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("usage.jsonl");
    let c = launch(&dir.path().join("db"), Some(&path));
    let ready = c.ok(setup());
    let endpoint = post(
        &c,
        "/webhook_endpoints",
        json!({"url": URL, "enabled_event_types":["ingestion.unmatched_customer_ids"]}),
        201,
    );
    let receiver = Recorder::attach(&c, URL, [204, 204]);
    let tape: Value = serde_json::from_str(include_str!("vcr/usage.json")).unwrap();
    let mut row = tape["interactions"][1]["request"]["body"]["events"][0].clone();
    row["idempotency_key"] = json!("private-event-key-http");
    row["external_customer_id"] = json!("private@example.invalid");
    let submit = || {
        c.twin.call(
            "/ingest",
            Options {
                method: "POST",
                headers: &[("Idempotency-Key", "private-replay-token")],
                body: Some(json!({"events":[row,row]})),
                ..Default::default()
            },
        )
    };
    assert_eq!(submit().status, 200);
    assert_eq!(submit().headers["idempotent-replayed"], "true");
    c.ok(json!({"op":"drain","limit":100}));
    let mut file_row = row.clone();
    file_row["idempotency_key"] = json!("private-event-key-s3");
    upload(
        ready["s3"]["endpoint"].as_str().unwrap(),
        "calls.jsonl",
        &format!("{row}\n{file_row}\n"),
    );
    c.ok(json!({"op":"arrange","operation":"stage","stage":"s3","outcomes":["timeout"]}));
    c.ok(json!({"op":"step"}));
    let failed = records(&c, &path);
    assert!(
        !failed
            .iter()
            .any(|r| r["name"] == "accept" && r["attributes"]["source"] == "s3")
    );
    c.ok(advance(1));
    for _ in 0..2 {
        receiver
            .next()
            .checked(endpoint["secret"].as_str().unwrap());
    }
    let rows = records(&c, &path);
    let spans: Vec<_> = rows.iter().filter(|r| r["type"] == "span").collect();
    for source in ["http", "s3"] {
        let producers: Vec<_> = spans
            .iter()
            .filter(|s| s["name"] == "accept" && s["attributes"]["source"] == source)
            .collect();
        assert_eq!(producers.len(), 1);
        let accept = producers[0];
        assert_eq!(accept["attributes"]["accepted"], 1);
        assert_eq!(accept["attributes"]["duplicate"], 1);
        for name in ["orb.rows.accepted", "orb.rows.duplicate"] {
            assert_eq!(
                rows.iter()
                    .rev()
                    .find(|r| r["name"] == name && r["labels"]["source"] == source)
                    .unwrap()["value"],
                1
            );
        }
        for stage in ["metering", "webhook"] {
            let child = spans
                .iter()
                .find(|s| s["name"] == stage && s["parent_span_id"] == accept["span_id"])
                .unwrap();
            assert_eq!(child["trace_id"], accept["trace_id"]);
            if stage == "webhook" {
                assert!(child["attributes"]["notification_lag_ms"].is_number());
            }
        }
        if source == "s3" {
            assert!(spans.iter().any(|s| s["name"] == "s3"
                && s["attributes"]["outcome"] == "success"
                && s["span_id"] == accept["parent_span_id"]));
        }
    }
    assert_eq!(point(&rows, "orb.queue.depth", "metering"), 0);
}
