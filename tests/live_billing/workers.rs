//! Hold the private driver at a real calculation or signed receipt. A durable
//! attempt and a process-local claim have different lifetimes.
use super::*;
use std::os::unix::net::UnixStream;

fn launch(db: &std::path::Path, workers: usize) -> Client {
    let c = Client::launch(
        Some(db),
        json!({"run":"claims","account":"synthetic","mode":"test"}),
    );
    c.ok(json!({"op":"initialize","revision":"synthetic-1",
        "settings":{"execution":{"mode":"queued","workers":workers}}}));
    c
}

fn drive(c: &Client) -> UnixStream {
    let mut socket = UnixStream::connect(&c.socket).unwrap();
    writeln!(
        socket,
        "{}",
        json!({"scope":c.scope,"command":{"op":"drain","limit":200}})
    )
    .unwrap();
    socket
}

#[test]
fn held_claims_refresh_independently_of_commits_then_restart_unclaimed() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("held.sqlite");
    let c = launch(&db, 4);
    let t = &c.twin;
    customer(t);
    c.ok(json!({"op":"drain","limit":200}));
    for i in 0..6 {
        call(
            t,
            "POST",
            "/ingest",
            json!({"events":[upload(&format!("row{i}"),json!(1))]}),
            &[],
            200,
        );
    }
    let (mut socket, initial) = connect(t);
    let before = entity(&initial, "queue");
    assert_eq!(before["pending"], 6);
    assert_eq!(before["ready"], 6);
    c.ok(json!({"op":"hold","stage":"metering"}));
    let driver = drive(&c);
    loop {
        let frame = receive(&mut socket);
        assert_eq!(frame["kind"], "queue.updated");
        let q = &frame["entity"];
        assert_eq!(q["event_sequence"], before["event_sequence"]);
        assert_eq!(q["revisions"], before["revisions"]);
        assert_eq!(q["workers"]["held"], "metering");
        if q["active"] == 4
            && q["workers"]["claims"]
                .as_array()
                .unwrap()
                .iter()
                .all(|v| v["phase"] == "calculated")
        {
            break;
        }
    }
    let held = connect(t).1;
    let queue = entity(&held, "queue");
    assert_eq!(queue["pending"], 2);
    assert_eq!(queue["ready"], 2);
    assert_eq!(queue["active"], 4);
    let workers = &queue["workers"];
    assert_eq!(workers["capacity"], 4);
    assert_eq!(workers["active"], json!({"metering":4}));
    let private = c.ok(json!({"op":"workers"}));
    assert_eq!(workers["active"], private["active"]);
    assert_eq!(workers["claims"].as_array().unwrap().len(), 4);
    for claim in workers["claims"].as_array().unwrap() {
        assert_eq!(claim.as_object().unwrap().len(), 3);
        assert!(private["claims"].as_array().unwrap().iter().any(|w| {
            ["stage", "phase", "sequence"]
                .iter()
                .all(|&field| claim[field] == w[field])
        }));
        assert!(
            held["entities"]
                .as_array()
                .unwrap()
                .iter()
                .any(|j| j["type"] == "job"
                    && j["sequence"] == claim["sequence"]
                    && j["transition"] == "enqueued")
        );
    }
    let updates = replay(t, &initial);
    assert_eq!(updates.last().unwrap()["entity"], *queue);
    drop(c);
    drop(driver);

    let c = launch(&db, 1);
    let t = &c.twin;
    assert_eq!(receive(&mut resume(t, &held))["reason"], "generation");
    let recovered = connect(t).1;
    let queue = entity(&recovered, "queue");
    assert_eq!(queue["event_sequence"], before["event_sequence"]);
    assert_eq!(queue["ready"], 6);
    assert_eq!(queue["active"], 0);
    assert_eq!(queue["workers"]["capacity"], 1);
    assert_eq!(queue["workers"]["claims"], json!([]));
    assert!(queue["workers"]["held"].is_null());
    assert_eq!(recovered["activity"], json!([]));
    c.ok(json!({"op":"drain","limit":200}));
    let done = connect(t).1;
    assert_eq!(entity(&done, "queue")["revisions"]["ledger"], 6);
    assert_eq!(entity(&done, "queue")["pending"], 0);
    assert_eq!(entity(&done, "queue")["active"], 0);
    let frames = replay(t, &recovered);
    assert_eq!(
        frames
            .iter()
            .filter(|e| e["kind"] == "job.completed" && e["entity"]["stage"] == "metering")
            .count(),
        6
    );
    capture(
        "worker-claims.json",
        &json!({"snapshot":initial,"events":updates,"held":held,"recovered":recovered}),
    );
}

#[test]
fn interrupted_webhook_start_is_no_longer_active_after_process_death() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("signed.sqlite");
    let c = launch(&db, 1);
    let endpoint = post(
        &c.twin,
        "/webhook_endpoints",
        json!({"url":URL,"enabled_event_types":["resource_event.test"]}),
    );
    let secret = endpoint["secret"].as_str().unwrap();
    let receiver = Recorder::attach(&c, URL, [0]);
    c.ok(json!({"op":"webhook","event_type":"resource_event.test","fields":{"properties":{}}}));
    let driver = drive(&c);
    let body = receiver.next().checked(secret);
    let sending = connect(&c.twin).1;
    let queue = entity(&sending, "queue");
    assert_eq!(queue["active"], 1);
    assert_eq!(queue["workers"]["claims"][0]["phase"], "sending");
    assert_eq!(queue["pending"], 0);
    assert_eq!(entity(&sending, "delivery")["status"], "pending");
    drop(c);
    drop(driver);
    drop(receiver);
    let c = launch(&db, 1);
    let fresh = connect(&c.twin).1;
    let q = entity(&fresh, "queue");
    assert_eq!(q["event_sequence"], queue["event_sequence"]);
    assert_eq!(q["active"], 0);
    assert_eq!(q["pending"], 1);
    assert_eq!(q["ready"], 1);
    assert_eq!(entity(&fresh, "job")["transition"], "started");
    assert_eq!(entity(&fresh, "delivery")["attempt"], 0);
    let receiver = Recorder::attach(&c, URL, [204]);
    c.ok(json!({"op":"step"}));
    assert_eq!(receiver.next().checked(secret), body);
    let done = connect(&c.twin).1;
    assert_eq!(entity(&done, "delivery")["attempt"], 1);
    assert_eq!(entity(&done, "delivery")["status"], "delivered");
    let events = replay(&c.twin, &fresh);
    let jobs: Vec<_> = events
        .iter()
        .filter_map(|f| f["event_sequence"].as_u64())
        .collect();
    let high = q["event_sequence"].as_u64().unwrap();
    assert_eq!(jobs, vec![high + 1, high + 2]);
}
