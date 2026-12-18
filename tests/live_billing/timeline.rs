//! Join one synthetic journey across independent observers. Keep private
//! inspection, credentials and signed bodies out of the capture directory.
use super::*;
use std::{io::IsTerminal, path::Path};

pub(super) struct Timeline {
    workers: usize,
    origin: Instant,
    steps: Vec<Value>,
    interactive: bool,
}

impl Timeline {
    pub(super) fn new(t: &Twin, workers: usize, origin: Instant) -> Self {
        let interactive = workers == 4 && std::env::var("ORB_BILLING_STEP").as_deref() == Ok("1");
        if interactive {
            println!("\nOpen http://{}/monitor/", address(t));
            println!(
                "Press Enter at each reading to continue. EOF finishes without further pauses."
            );
        }
        Self {
            workers,
            origin,
            steps: vec![],
            interactive,
        }
    }

    pub(super) fn observe(
        &mut self,
        stage: &str,
        snap: &Value,
        units: u32,
        balance: u32,
        usd: &Value,
        in_alert: bool,
    ) {
        let queue = entity(snap, "queue");
        self.steps.push(json!({
            "stage":stage, "time":snap["time"], "observed_ms":self.origin.elapsed().as_secs_f64()*1000.,
            "cursor":cursor(snap), "event_sequence":queue["event_sequence"],
            "rest":{"units":units,"credits":balance,"usd":usd,"in_alert":in_alert}
        }));
        if self.interactive {
            if std::io::stdin().is_terminal() {
                println!(
                    "{}  {stage:<10}  {units:>2} calls   {balance:>3} credits   USD {}   {}",
                    snap["time"].as_str().unwrap(),
                    usd.as_str().unwrap(),
                    if in_alert { "In alert" } else { "Armed" }
                );
            } else {
                println!("Reading {}", self.steps.last().unwrap());
            }
            self.interactive = std::io::stdin().read_line(&mut String::new()).unwrap() != 0;
        }
    }

    pub(super) fn verify(
        mut self,
        c: &Client,
        end: &Value,
        frames: &[Value],
        receipts: &[(String, f64)],
        path: &Path,
        secret: &str,
    ) {
        let inspection = c.inspect();
        let log = &inspection["queue"]["events"];
        let high = entity(end, "queue");
        assert_eq!(
            inspection["queue"]["event_sequence"],
            high["event_sequence"]
        );
        assert_eq!(high["exhausted"], 0);
        let start = self.steps[0]["event_sequence"].as_u64().unwrap();
        let mut seq = start;
        let mut transitions = vec![];
        for f in frames.iter().filter(|f| f["entity"]["type"] == "job") {
            seq += 1;
            let event = &log[seq as usize - 1];
            let j = &f["entity"];
            assert_eq!(f["event_sequence"], seq);
            assert_eq!(f["event_sequence"], event["event_sequence"]);
            for key in ["at", "transition", "outcome"] {
                assert_eq!(j[key], event[key], "{key} at {seq}");
            }
            for key in [
                "id",
                "sequence",
                "parent",
                "stage",
                "attempt",
                "cause",
                "input_revision",
                "usage_revision",
                "enqueued_at",
                "delay_seconds",
                "due",
                "trace_id",
                "event_id",
                "endpoint_id",
            ] {
                assert_eq!(j[key], event["job"][key], "{key} at {seq}");
            }
            transitions.push(
                json!({"event_sequence":seq, "at":event["at"], "transition":event["transition"],
                "outcome":event["outcome"], "id":event["job"]["id"],"stage":event["job"]["stage"],
                "attempt":event["job"]["attempt"],"frame":f["sequence"]}),
            );
            assert_eq!(f["trace_id"], j["trace_id"]);
            assert_eq!(f["correlation_id"], j["correlation_id"]);
        }
        assert_eq!(high["event_sequence"], seq);
        assert_eq!(
            c.ok(json!({"op":"telemetry_flush"})),
            json!({"enabled":true,"flushed":true,"dropped":0})
        );
        let jsonl = std::fs::read_to_string(path).unwrap();
        for token in [
            secret,
            KEY,
            "traceparent",
            "source-bucket",
            "secret-fixture",
            "@example.invalid",
        ] {
            assert!(!jsonl.contains(token));
        }
        let spans: Vec<Value> = jsonl
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .filter(|s| s["type"] == "span")
            .collect();
        // Include calendar wakes and file admission as well as customer work.
        for f in frames.iter().filter(|f| f["kind"] == "job.completed") {
            let j = &f["entity"];
            assert!(
                spans.iter().any(|s| s["name"] == j["stage"]
                    && s["trace_id"] == j["trace_id"]
                    && s["attributes"]["attempt"] == j["attempt"]
                    && s["attributes"]["virtual_wait_ms"] == j["wait_ms"]),
                "{j}"
            );
        }
        let mut cursor = self.steps[0]["cursor"]["sequence"].as_u64().unwrap();
        for step in self.steps.iter_mut().skip(1) {
            assert_eq!(step["cursor"]["generation"], end["generation"]);
            let next = step["cursor"]["sequence"].as_u64().unwrap();
            let between = frames
                .iter()
                .filter(|f| (cursor + 1..=next).contains(&f["sequence"].as_u64().unwrap()));
            let stage = step["stage"].as_str().unwrap();
            let (kind, name) = match stage {
                "put" => ("job.enqueued", "s3"),
                "accept" => ("usage.accepted", "accept"),
                "duplicate" => ("request.duplicate", "duplicate"),
                "retry" => ("job.retry", "webhook"),
                "delivered" => ("job.completed", "webhook"),
                "issued" => ("invoice.issued", "issued"),
                _ => ("job.completed", stage),
            };
            let mut matching = between.filter(|f| {
                f["kind"] == kind && (!kind.starts_with("job.") || f["entity"]["stage"] == name)
            });
            let frame = matching
                .next()
                .unwrap_or_else(|| panic!("missing {kind} for {step}"));
            assert!(matching.next().is_none(), "multiple {kind} at {step}");
            assert_eq!(frame["time"], step["time"]);
            cursor = next;
            let evidence = match stage {
                "put" | "issued" | "duplicate" => json!({}),
                _ => join_span(&spans, frame, name),
            };
            step["evidence"] = evidence;
            step["evidence"]["frame"] = frame["sequence"].clone();
            step["evidence"]["trace_id"] = frame["trace_id"].clone();
            if frame["entity"]["stage"] == "webhook" {
                let j = &frame["entity"];
                let i = j["attempt"].as_u64().unwrap() as usize - 1;
                let delivery = entity(end, "delivery");
                assert_eq!(delivery["event_id"], j["event_id"]);
                assert_eq!(delivery["endpoint_id"], j["endpoint_id"]);
                let attempt = inspection["attempts"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|a| {
                        a["id"] == j["event_id"]
                            && a["endpoint_id"] == j["endpoint_id"]
                            && a["number"] == j["attempt"]
                    })
                    .unwrap();
                assert_eq!(attempt["status"], [503, 204][i]);
                assert_eq!(attempt["at"], j["at"]);
                assert_eq!(
                    attempt["at"]
                        .as_str()
                        .unwrap()
                        .parse::<orb_twin::runtime::Instant>()
                        .unwrap(),
                    receipts[i].0.parse::<orb_twin::runtime::Instant>().unwrap()
                );
                assert!(receipts[i].1 <= step["observed_ms"].as_f64().unwrap());
                step["receipt"] = json!({"event":attempt["id"],"endpoint":attempt["endpoint_id"],"attempt":i+1,
                    "status":attempt["status"],"signed_at":receipts[i].0,"received_ms":receipts[i].1});
            }
        }
        assert_eq!(receipts.len(), 2);
        let n = self.workers;
        let result = json!({"workers":n,"interactive":std::env::var("ORB_BILLING_STEP").as_deref()==Ok("1") && n==4,
            "steps":self.steps, "transitions":transitions});
        eprintln!(
            "workers={n} {} readings, {} frames, {} scheduler transitions through {}",
            self.steps.len(),
            frames.len(),
            seq - start,
            end["time"]
        );
        capture(&format!("timeline-{n}.json"), &result);
        if let Some(dir) = std::env::var_os("ORB_LIVE_CAPTURE_DIR") {
            let path = Path::new(&dir).join(format!("telemetry-{n}.jsonl"));
            std::fs::File::create_new(path)
                .unwrap()
                .write_all(jsonl.as_bytes())
                .unwrap();
        }
    }
}

fn join_span(spans: &[Value], frame: &Value, stage: &str) -> Value {
    let j = &frame["entity"];
    // Calendar work can share a ledger trace and attempt. In this fixture
    // the virtual wait distinguishes it from the immediate posting.
    let mut matching = spans.iter().filter(|s| {
        s["trace_id"] == frame["trace_id"]
            && s["name"] == stage
            && s["attributes"]["attempt"] == j["attempt"]
            && s["attributes"]["virtual_wait_ms"] == j["wait_ms"]
    });
    let span = matching
        .next()
        .unwrap_or_else(|| panic!("missing span for {frame}"));
    assert!(matching.next().is_none(), "ambiguous {stage} for {frame}");
    let a = &span["attributes"];
    let mut result = json!({"span_id":span["span_id"],"processing_ms":a["processing_ms"],
        "source":a["source"],"input_revision":j["input_revision"]});
    assert!(a["processing_ms"].as_f64().unwrap() >= 0.);
    let parent = match stage {
        "accept" if a["source"] == "s3" => "s3",
        "accept" => "",
        "metering" => "accept",
        "rating" => "metering",
        "ledger" => "rating",
        "alert" | "invoice" => "ledger",
        "webhook" if j["attempt"] == 2 => "webhook",
        "webhook" => "alert",
        _ => unreachable!(),
    };
    if parent.is_empty() {
        assert!(span["parent_span_id"].is_null());
    } else {
        assert!(spans.iter().any(|s| s["trace_id"] == span["trace_id"]
            && s["span_id"] == span["parent_span_id"]
            && s["name"] == parent));
    }
    if stage == "accept" {
        assert_eq!(a["accepted"], 1);
        assert_eq!(a["duplicate"], 0);
    } else {
        assert_eq!(a["source"], j["cause"]);
        assert_eq!(a["delay_seconds"], j["delay_seconds"]);
        assert_eq!(a["virtual_wait_ms"], j["wait_ms"]);
        assert_eq!(a["virtual_lateness_ms"], j["lag_ms"]);
        assert_eq!(j["lag_ms"], 0);
        assert_eq!(
            j["wait_ms"],
            match (stage, j["attempt"].as_u64()) {
                ("alert", _) => 2000,
                ("webhook", Some(2)) => 5000,
                _ => 1000,
            }
        );
        if frame["kind"] == "job.retry" {
            assert_eq!(a["outcome"], "retry");
            assert_eq!(span["events"][1]["attributes"]["reason"], j["outcome"]);
        } else {
            assert_eq!(a["outcome"], "success");
        }
        if stage == "webhook" && j["attempt"] == 2 {
            assert!(a["notification_lag_ms"].as_f64().unwrap() >= 0.);
            result["notification_lag_ms"] = a["notification_lag_ms"].clone();
        }
        result["job"] = j["id"].clone();
        result["virtual_wait_ms"] = j["wait_ms"].clone();
        result["event_sequence"] = frame["event_sequence"].clone();
    }
    result
}
