use super::*;
use std::{
    io::Write,
    os::unix::net::UnixStream,
    time::{Duration, Instant},
};

fn launch(db: &Path, workers: usize) -> Run {
    Run::configured(
        db,
        "overlap",
        START,
        json!({"execution":{"mode":"queued","workers":workers},"flags":{"customer_hierarchy":true}}),
    )
}

fn status(s: &Run) -> Value {
    s.c.ok(json!({"op":"workers"}))
}

fn stalled(s: &Run, stage: &str, width: u64) -> UnixStream {
    s.c.ok(json!({"op":"hold","stage":stage}));
    let mut socket = UnixStream::connect(&s.c.socket).unwrap();
    writeln!(
        socket,
        "{}",
        json!({"scope":s.c.scope,"command":{"op":"drain","limit":200}})
    )
    .unwrap();
    let start = Instant::now();
    loop {
        let w = status(s);
        if w["active"][stage] == width
            && w["claims"]
                .as_array()
                .unwrap()
                .iter()
                .all(|c| c["phase"] == "calculated")
        {
            return socket;
        }
        assert!(start.elapsed() < Duration::from_secs(8), "{w}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn release(s: &Run, mut socket: UnixStream) -> Value {
    use std::io::Read;
    s.c.ok(json!({"op":"release"}));
    socket
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut line = Vec::new();
    socket.read_to_end(&mut line).unwrap();
    serde_json::from_slice(&line).unwrap()
}

fn competing(s: &Run, payer: &str, sub: &str) {
    let owner = s.get(payer);
    let children = ["north", "south"].map(|alias| {
        s.post(
            "/customers",
            json!({
                "name":alias, "external_customer_id":alias,"email":"child@example.invalid",
                "hierarchy":{"parent_customer_id":owner["id"]}
            }),
        )
    });
    let interval = s.get(sub)["price_intervals"][0]["id"].clone();
    s.ok(
        &format!("{sub}/price_intervals"),
        json!({"edit":[{
            "price_interval_id":interval,
            "usage_customer_ids":[children[0]["id"],children[1]["id"]]
        }]}),
    );
    s.drain();
    // Each batch is independently accepted. The first two compete for 70
    // and 50 credits. Other reports force a second dispatch under pressure.
    for (batch, n) in [35, 25, 0, 0, 0].into_iter().enumerate() {
        let mut input = event(&format!("batch{batch}"), n);
        input["external_customer_id"] = children[batch % 2]["external_customer_id"].clone();
        let mut events = vec![input];
        for i in 0..15 {
            let mut independent = event(&format!("extra{batch}-{i}"), 1);
            independent["external_customer_id"] = json!(format!("independent-{batch}"));
            events.push(independent);
        }
        s.report(json!(events));
    }
}

fn book(s: &Run, payer: &str, sub: &str) -> Value {
    assert_eq!(s.usage(sub), 60);
    assert_eq!(balance(s, payer), 0);
    let debits = debits(s, payer);
    assert_eq!(debits.as_array().unwrap().len(), 1);
    assert_eq!(debits[0]["amount"], 100);
    let line = upcoming(s, sub);
    assert_eq!(line["credits_applied"], "100.00");
    assert_eq!(line["amount"], "5.00");
    json!([debits, line, s.c.inspect()])
}

#[test]
fn actual_overlap_saturates_four_slots_and_matches_one_worker_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let mut reference = None;
    for n in [1, 4] {
        let s = launch(&dir.path().join(format!("{n}.db")), n);
        let (payer, sub, _) = subscribe(&s, true);
        competing(&s, &payer, &sub);
        let socket = stalled(&s, "metering", n as u64);
        let w = status(&s);
        assert_eq!(w["capacity"], n);
        assert_eq!(w["claims"].as_array().unwrap().len(), n);
        assert!(w["saturated"].as_u64().unwrap() > 0);
        assert_eq!(s.c.inspect()["now"], START);
        assert_eq!(s.c.call(json!({"op":"step"}))["error"], "control_rejected");
        assert!(release(&s, socket).get("error").is_none());
        let w = status(&s);
        eprintln!("workers={n} after drain {w}");
        assert_eq!(w["claims"], json!([]));
        assert_eq!(w["active"], json!({}));
        for stage in ["metering", "rating"] {
            let peak = w["peak_computing"][stage].as_u64().unwrap();
            assert!(
                peak <= n as u64 && peak >= if n == 1 { 1 } else { 2 },
                "{w}"
            );
        }
        let actual = book(&s, &payer, &sub);
        s.readback(reference.get_or_insert(actual.clone()), &actual);
    }
}

#[test]
fn process_death_between_ledger_calculation_and_commit_restarts_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("killed.db");
    let s = launch(&db, 4);
    let (payer, sub, _) = subscribe(&s, true);
    competing(&s, &payer, &sub);
    let socket = stalled(&s, "ledger", 1);
    let pending = s.c.inspect();
    assert_eq!(pending["pending"][0]["stage"], "ledger");
    assert_eq!(pending["queue"]["revisions"]["rating"], 5);
    assert_eq!(balance(&s, &payer), 100);
    let other = launch(&db, 1);
    assert_eq!(
        other.c.call(json!({"op":"step"}))["error"],
        "control_rejected"
    );
    assert_eq!(other.c.inspect(), pending);
    // Twin's Drop kills and waits for this actual child process.
    drop(s);
    drop(socket);
    drop(other);
    let s = launch(&db, 1);
    assert_eq!(status(&s)["claims"], json!([]));
    assert_eq!(s.c.inspect(), pending);
    for (remaining, spent) in [(30, 70), (0, 100)] {
        assert_eq!(s.c.ok(json!({"op":"step"}))["count"], 1);
        assert_eq!(balance(&s, &payer), remaining);
        let entries = debits(&s, &payer);
        assert_eq!(entries.as_array().unwrap().len(), 1);
        assert_eq!(entries[0]["amount"], spent);
    }
    s.drain();
    let result = book(&s, &payer, &sub);
    drop(s);
    let s = launch(&db, 4);
    s.drain();
    s.readback(&result, &book(&s, &payer, &sub));
}

#[test]
fn intervening_write_invalidates_the_wave_and_failed_prefix_replans() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("retry.db");
    let s = launch(&db, 4);
    let (payer, sub, _) = subscribe(&s, true);
    s.report(json!([event("first", 35)]));
    s.report(json!([event("second", 25)]));
    let socket = stalled(&s, "metering", 2);
    // Prove the writer is available and that the stale result cannot
    // overwrite a paused queue or a concurrently accepted HTTP input.
    s.c.ok(json!({"op":"pause","stage":"metering"}));
    s.report(json!([event("third", 1)]));
    assert_eq!(release(&s, socket)["count"], 0);
    assert_eq!(s.usage(&sub), 0);
    retry(&s, "metering");
    s.c.ok(json!({"op":"resume","stage":"metering"}));
    s.drain();
    assert_eq!(s.usage(&sub), 26);
    assert_eq!(balance(&s, &payer), 48);
    set_time(&s, 1, false);
    assert_eq!(s.usage(&sub), 61);
    assert_eq!(balance(&s, &payer), 0);
    assert_eq!(upcoming(&s, &sub)["amount"], "5.50");
    assert_eq!(s.c.inspect()["queue"]["exhausted"], json!([]));

    s.report(json!([event("fourth", 2)]));
    s.checkpoint("same");
    let before = s.c.inspect();
    let socket = stalled(&s, "ledger", 1);
    s.c.ok(json!({"op":"restore","label":"same"}));
    assert_eq!(release(&s, socket)["error"], "control_rejected");
    assert_eq!(s.c.inspect(), before);
    s.drain();
    assert_eq!(upcoming(&s, &sub)["amount"], "6.50");
}
