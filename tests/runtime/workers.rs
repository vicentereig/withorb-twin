use super::*;
use std::{
    io::Write,
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};

fn until(mut ready: impl FnMut() -> bool) {
    let start = Instant::now();
    while !ready() {
        assert!(
            start.elapsed() < Duration::from_secs(5),
            "worker condition never reached"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn bounds_auto_clock_pause_and_exclusive_driver_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("auto.db");
    let c = Client::launch(Some(&db), scope());
    for invalid in [
        json!({"mode":"inline","workers":2}),
        json!({"mode":"queued","workers":0}),
        json!({"mode":"queued","workers":9}),
        json!({"mode":"queued","auto_tick_ms":1}),
        json!({"mode":"queued","auto_tick_ms":60001}),
    ] {
        assert_eq!(c.call(setup(invalid))["error"], "control_rejected");
    }
    let automatic = json!({"mode":"queued","workers":4,"auto_tick_ms":50});
    let fingerprint = c.ok(setup(automatic.clone()))["fingerprint"].clone();
    c.ok(json!({"op":"pause","stage":"deliver"}));
    c.ok(adjustment("automatic", 9));
    until(|| c.inspect()["now"] != START);
    assert_eq!(c.inspect()["callbacks"], json!([]));
    let other = Client::launch(Some(&db), scope());
    assert_eq!(other.call(setup(automatic))["error"], "control_rejected");
    assert_eq!(
        other.ok(setup(json!({"mode":"queued","workers":1})))["fingerprint"],
        fingerprint
    );
    assert_eq!(other.call(advance(10))["error"], "control_rejected");
    c.ok(json!({"op":"resume","stage":"deliver"}));
    until(|| c.inspect()["callbacks"].as_array().unwrap().len() == 1);
    drop(c);
    let at = other.inspect();
    assert_eq!(at["pending"], json!([]));
    std::thread::sleep(Duration::from_millis(110));
    assert_eq!(other.inspect(), at);
    other.ok(adjustment("manual", 1));
    assert_eq!(other.ok(drain(10))["count"], 1);
    assert_eq!(other.inspect()["now"], at["now"]);
}

#[test]
fn term_unblocks_held_workers_flushes_active_gauges_and_leaves_durable_inputs() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("term.db");
    let path = dir.path().join("telemetry.jsonl");
    let root = Workspace::clean();
    let mut cmd = root.command(&["--control", "private", "--database"]);
    cmd.arg(&db).arg("--telemetry").arg(&path);
    let socket = root.0.path().join("private/control.sock");
    let twin = Twin::start_process(root, &mut cmd, Some(DEFAULT));
    let mut c = Client {
        twin,
        socket,
        scope: scope(),
    };
    c.ok(setup(json!({"mode":"queued","workers":4})));
    for i in 0..6 {
        post(
            &c,
            "/ingest",
            json!({"events":[{
                "event_name":"calls", "timestamp":START, "external_customer_id":format!("c{i}"),
                "idempotency_key":format!("e{i}"),"properties":{}
            }]}),
            200,
        );
    }
    let before = c.inspect();
    c.ok(json!({"op":"hold","stage":"metering"}));
    let mut socket = UnixStream::connect(&c.socket).unwrap();
    writeln!(socket, "{}", json!({"scope":scope(),"command":drain(100)})).unwrap();
    until(|| {
        let status = c.ok(json!({"op":"workers"}));
        status["active"]["metering"] == 4
            && status["claims"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c["phase"] == "calculated")
    });
    let last = || {
        std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<Value>(line).unwrap())
            .rfind(|r| r["name"] == "orb.workers.active" && r["labels"]["stage"] == "metering")
            .unwrap()["value"]
            .clone()
    };
    assert_eq!(c.ok(json!({"op":"telemetry_flush"}))["flushed"], true);
    assert_eq!(last(), 4);
    c.twin.terminate();
    assert_eq!(last(), 0);
    drop(c);
    let c = queued(Some(&db), json!({"mode":"queued","workers":1}));
    assert_eq!(c.inspect(), before);
    c.ok(drain(100));
    let done = c.inspect();
    assert_eq!(done["pending"], json!([]));
    assert_eq!(done["queue"]["revisions"]["ledger"], 6);
}
