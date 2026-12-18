//! Exercise the real SDK, local JSONL exporter and Twin's in-process SQLite
//! transaction boundary. Producer wiring is separate from this adapter suite.
#[path = "../src/offline.rs"]
mod offline;
use orb_twin::{
    events, fixture, rating, runtime,
    telemetry::{
        Attempt, CAPTURE_BYTES, Carrier, Failure, MAX_LINKS, Outcome, QUEUE_CAPACITY, Telemetry,
    },
};
use serde_json::{Value, json};
use std::{
    fs,
    io::{self, Write},
    os::unix::fs::PermissionsExt,
    path::Path,
    process::Command,
    sync::mpsc,
    thread,
    time::Duration,
};

const LIMIT: Duration = Duration::from_secs(5);

fn job(stage: &str, attempt: usize) -> Attempt<'_> {
    Attempt {
        stage,
        cause: "http",
        attempt,
        virtual_wait_ms: 86_401_000,
        virtual_lateness_ms: 1_000,
        delay_seconds: 86_400,
    }
}

fn records(capture: &Telemetry, path: &Path) -> Vec<Value> {
    assert!(capture.flush(LIMIT));
    assert_eq!(capture.dropped(), 0);
    let text = fs::read_to_string(path).unwrap();
    for secret in [
        "secret",
        "private@example.invalid",
        "twin-synthetic-test",
        "idempotency",
        "raw-payload",
        "customer_id",
    ] {
        assert!(!text.contains(secret), "{secret}");
    }
    text.lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

fn point<'a>(records: &'a [Value], name: &str, stage: &str) -> &'a Value {
    let metric = records
        .iter()
        .rev()
        .find(|r| r["name"] == name && r["labels"]["stage"] == stage)
        .unwrap_or_else(|| panic!("missing {name} for {stage}"));
    &metric["value"]
}

#[test]
fn offline_restart_retry_and_cumulative_metrics() {
    // Installing the process-wide policy in a child leaves the test harness
    // and concurrent tests alone. Also inject hostile ambient SDK settings.
    let Some(directory) = std::env::var_os("ORB_TEST_CAPTURE_CHILD") else {
        let dir = tempfile::tempdir().unwrap();
        for _ in 0..2 {
            let status = Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "offline_restart_retry_and_cumulative_metrics"])
                .env("ORB_TEST_CAPTURE_CHILD", dir.path())
                .env("OTEL_RESOURCE_ATTRIBUTES", "customer_id=secret")
                .env("OTEL_SERVICE_NAME", "private@example.invalid")
                .env("OTEL_TRACES_SAMPLER", "always_off")
                .status()
                .unwrap();
            assert!(status.success());
        }
        assert!(dir.path().join("second.jsonl").exists());
        return;
    };
    offline::restrict().unwrap();
    let dir = Path::new(&directory);
    let first = dir.join("first.jsonl");
    let file = dir.join("carrier.json");
    if !first.exists() {
        let capture = Telemetry::local(&first).unwrap();
        assert!(Telemetry::local(&first).is_err());
        assert_eq!(
            fs::metadata(&first).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let work = capture.accept("http");
        fs::write(&file, serde_json::to_vec(&work.enqueue().unwrap()).unwrap()).unwrap();
        work.rows(7, 2);
        work.finish(Outcome::Success);
        let rows = records(&capture, &first);
        assert_eq!(point(&rows, "orb.rows.accepted", "accept"), 7);
        assert_eq!(point(&rows, "orb.rows.duplicate", "accept"), 2);
        return;
    }

    let original = fs::read_to_string(first)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<Value>(line).unwrap())
        .find(|r| r["name"] == "accept")
        .unwrap();
    let second = dir.join("second.jsonl");
    let capture = Telemetry::local(&second).unwrap();
    let mut parent: Carrier = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    assert_eq!(parent.trace_id().unwrap(), original["trace_id"]);
    capture.queue("metering", 3, Some(&parent), 2);
    for stage in [
        "metering", "rating", "ledger", "invoice", "alert", "webhook",
    ] {
        let work = capture.attempt(job(stage, 1), &[parent]);
        parent = work.enqueue().unwrap();
        work.finish(if stage == "webhook" {
            Outcome::Retry(Failure::Timeout)
        } else {
            Outcome::Success
        });
    }
    capture
        .attempt(job("webhook", 2), &[parent])
        .finish(Outcome::Success);
    capture
        .attempt(job("ledger", 3), &[])
        .finish(Outcome::Exhausted(Failure::Transaction));
    let rows = records(&capture, &second);
    let spans: Vec<_> = rows.iter().filter(|r| r["type"] == "span").collect();
    assert_eq!(spans.len(), 8);
    let mut previous = &original;
    for span in &spans[..7] {
        assert_eq!(span["trace_id"], original["trace_id"]);
        assert_eq!(span["parent_span_id"], previous["span_id"]);
        assert_eq!(span["attributes"]["virtual_wait_ms"], 86_401_000);
        assert_eq!(span["attributes"]["virtual_lateness_ms"], 1_000);
        assert_eq!(span["attributes"]["delay_seconds"], 86_400);
        assert_eq!(span["events"][0]["name"], "queue.wait");
        assert!(
            span["events"][0]["attributes"]["elapsed_ms"]
                .as_f64()
                .unwrap()
                < 86_400_000.
        );
        previous = span;
    }
    assert_eq!(spans[5]["events"][1]["name"], "retry");
    assert_eq!(spans[5]["events"][1]["attributes"]["reason"], "timeout");
    assert_eq!(spans[6]["attributes"]["attempt"], 2);
    assert_eq!(spans[7]["events"][0]["name"], "exhausted");
    assert_eq!(spans[7]["events"][0]["attributes"]["reason"], "transaction");
    assert_eq!(point(&rows, "orb.retries", "webhook"), 1);
    assert_eq!(point(&rows, "orb.failures.terminal", "ledger"), 1);
    assert_eq!(point(&rows, "orb.queue.depth", "metering"), 3);
    assert_eq!(point(&rows, "orb.workers.active", "metering"), 2);
    assert!(point(&rows, "orb.queue.oldest", "metering").is_number());
    for (name, count) in [
        ("orb.notification.lag", 1),
        ("orb.queue.wait", 2),
        ("orb.processing", 2),
    ] {
        let histogram = point(&rows, name, "webhook");
        assert_eq!(histogram["count"], count);
        assert_eq!(
            histogram["bucket_counts"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_u64().unwrap())
                .sum::<u64>(),
            count
        );
    }
    capture.queue("metering", 0, None, 0);
    let drained = records(&capture, &second);
    assert_eq!(
        point(&drained, "orb.queue.oldest", "metering").as_f64(),
        Some(0.)
    );
    assert_eq!(point(&drained, "orb.retries", "webhook"), 1);
}

#[test]
fn bounded_batch_links_and_no_untrusted_labels_or_carrier_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("batch.jsonl");
    let capture = Telemetry::local(&path).unwrap();
    let causes: Vec<_> = (0..MAX_LINKS + 2)
        .map(|i| {
            let work = capture.accept(if i % 2 == 0 { "s3" } else { "http" });
            let carrier = work.enqueue().unwrap();
            work.finish(Outcome::Success);
            carrier
        })
        .collect();
    let merged = capture.attempt(job("metering", 1), &causes);
    let batch_id = merged.trace_id().unwrap();
    assert_eq!(batch_id.len(), 32);
    assert_eq!(batch_id, merged.enqueue().unwrap().trace_id().unwrap());
    merged.finish(Outcome::Success);
    let mut bad = serde_json::to_value(&causes[0]).unwrap();
    bad["traceparent"] = json!("twin-synthetic-test");
    bad["tracestate"] = json!("raw-payload");
    bad["baggage"] = json!("idempotency-key=secret");
    bad["enqueued"]["session"] = json!(0);
    bad["enqueued"]["unix_ms"] = json!(u64::MAX);
    let bad: Carrier = serde_json::from_value(bad).unwrap();
    assert!(bad.trace_id().is_none());
    capture
        .attempt(
            Attempt {
                cause: "private@example.invalid",
                ..job("secret", 3)
            },
            &[bad],
        )
        .finish(Outcome::Exhausted(Failure::Rejection));
    let rows = records(&capture, &path);
    let batch = rows.iter().find(|r| r["name"] == "metering").unwrap();
    assert_eq!(batch["trace_id"], batch_id);
    assert!(batch["parent_span_id"].is_null());
    let links = batch["links"].as_array().unwrap();
    assert_eq!(links.len(), MAX_LINKS);
    for (link, cause) in links.iter().zip(&rows) {
        assert_ne!(batch["trace_id"], cause["trace_id"]);
        assert_eq!(link["trace_id"], cause["trace_id"]);
        assert_eq!(link["span_id"], cause["span_id"]);
    }
    let unknown = rows.iter().find(|r| r["name"] == "unknown").unwrap();
    assert!(unknown["parent_span_id"].is_null());
    assert_eq!(unknown["events"][0]["name"], "clock.skew");
    for row in rows.iter().filter(|v| v["type"] == "metric") {
        assert!(
            row["labels"]
                .as_object()
                .unwrap()
                .keys()
                .all(|k| matches!(k.as_str(), "stage" | "source"))
        );
    }
    assert_eq!(point(&rows, "orb.failures.terminal", "unknown"), 1);
}

// Drive the production SQLite, dedup and pricing APIs directly from the usage
// cassette. The instrumentation here deliberately lives at the caller boundary.
fn charge(capture: &Telemetry) -> String {
    let startup = fixture::load(fixture::Options::default()).unwrap();
    let active = runtime::Control::start(startup, String::new(), None, None).unwrap();
    let runtime = active.get().unwrap();
    let tape: Value = serde_json::from_str(include_str!("vcr/usage.json")).unwrap();
    let mut causes = vec![];
    for pair in &tape["interactions"].as_array().unwrap()[1..3] {
        let work = capture.accept("http");
        let batch = pair["request"]["body"]["events"].as_array().unwrap();
        let added = runtime
            .transaction(|state| {
                let before = events::originals(state).count();
                let reply = events::accept(state, batch, 43_200)?;
                assert_eq!(reply.status, 200);
                Ok(events::originals(state).count() - before)
            })
            .unwrap();
        work.rows(added as u64, (batch.len() - added) as u64);
        if added > 0 {
            causes.extend(work.enqueue());
        }
        work.finish(Outcome::Success);
    }
    let pricing = capture.attempt(job("rating", 1), &causes);
    let total = runtime
        .read(|state| {
            let reports: Vec<_> = events::originals(state).collect();
            assert_eq!(reports.len(), 1);
            let units = rating::decimal(&reports[0]["body"]["properties"]["units"])?;
            let price = json!({"model_type":"unit","unit_config":{"unit_amount":"0.25"}});
            Ok(rating::display(&rating::rate(&price, &units)?))
        })
        .unwrap();
    pricing.finish(Outcome::Success);
    total
}

struct Gate {
    entered: mpsc::Sender<()>,
    release: mpsc::Receiver<()>,
}

impl Write for Gate {
    fn write(&mut self, _: &[u8]) -> io::Result<usize> {
        self.entered.send(()).unwrap();
        let _ = self.release.recv();
        Err(io::Error::other("secret IO failure"))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn stalled_then_failed_writer_cannot_hold_up_ingestion_or_pricing() {
    let disabled = Telemetry::default();
    assert!(!disabled.enabled());
    assert!(disabled.accept("http").enqueue().is_none());
    assert!(disabled.attempt(job("rating", 1), &[]).enqueue().is_none());
    let expected = charge(&disabled);
    assert_eq!(expected, "1.75");
    assert_eq!(disabled.dropped(), 0);

    let (entered, waiting) = mpsc::channel();
    let (release, latch) = mpsc::channel();
    let capture = Telemetry::writer(
        Gate {
            entered,
            release: latch,
        },
        CAPTURE_BYTES,
    )
    .unwrap();
    capture.accept("http").finish(Outcome::Success);
    waiting.recv_timeout(LIMIT).unwrap();
    assert!(!capture.flush(Duration::from_millis(20)));
    let (done, completion) = mpsc::channel();
    let worker = capture.clone();
    let handle = thread::spawn(move || {
        for _ in 0..QUEUE_CAPACITY * 3 {
            worker.accept("s3").finish(Outcome::Success);
        }
        done.send(charge(&worker)).unwrap();
    });
    let result = completion.recv_timeout(LIMIT);
    let lost = capture.dropped();
    release.send(()).unwrap();
    assert_eq!(result.unwrap(), expected);
    handle.join().unwrap();
    assert!(lost >= QUEUE_CAPACITY as u64 * 2);
    // The failed writer drains the bounded backlog without attempting new IO.
    assert_eq!(charge(&capture), expected);
    assert!(!capture.flush(LIMIT));
    assert!(capture.dropped() > lost);
}

#[test]
fn byte_limit_stops_at_complete_json_lines() {
    let file = tempfile::NamedTempFile::new().unwrap();
    let capture = Telemetry::writer(file.reopen().unwrap(), 1024).unwrap();
    for _ in 0..20 {
        capture.accept("s3").finish(Outcome::Success);
    }
    assert!(!capture.flush(LIMIT));
    assert!(capture.dropped() > 0);
    let bytes = fs::read_to_string(file.path()).unwrap();
    assert!(bytes.len() <= 1024 && bytes.ends_with('\n'));
    for line in bytes.lines() {
        let _: Value = serde_json::from_str(line).unwrap();
    }
}

#[test]
fn disabled_hooks_skip_capture_and_carriers() {
    // Report cost for comparison across builds without a machine-specific SLA.
    let capture = Telemetry::default();
    let start = std::time::Instant::now();
    for _ in 0..100_000 {
        let off = std::hint::black_box(&capture);
        let work = off.accept("http");
        work.rows(1, 0);
        assert!(work.trace_id().is_none());
        assert!(work.enqueue().is_none());
        work.finish(Outcome::Success);
        off.queue("rating", 1, None, 1);
        let attempt = off.attempt(job("rating", 1), &[]);
        assert!(attempt.enqueue().is_none());
        attempt.finish(Outcome::Success);
    }
    eprintln!(
        "100000 disabled acceptance/queue/attempt cycles in {:?}",
        start.elapsed()
    );
    assert_eq!(capture.dropped(), 0);
    assert!(capture.flush(Duration::ZERO));
}
