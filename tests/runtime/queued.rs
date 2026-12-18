use super::*;
use orb_twin::runtime::State;
use rusqlite::Connection;
use std::path::Path;
#[path = "../webhooks/receiver.rs"]
mod receiver;
use receiver::Recorder;

const URL: &str = "https://scheduler.example.invalid/webhooks";
#[path = "workers.rs"]
mod workers;

const START: &str = "2026-03-01T00:00:00Z";

fn setup(execution: Value) -> Value {
    let mut command = init();
    command["settings"] = json!({"execution":execution});
    command
}

fn queued(path: Option<&Path>, execution: Value) -> Client {
    let c = Client::launch(path, scope());
    let ready = c.ok(setup(execution));
    assert_ne!(ready["fingerprint"], DEFAULT);
    assert_eq!(ready["execution"]["mode"], "queued");
    c
}

fn step() -> Value {
    json!({"op":"step"})
}

fn post(c: &Client, url: &str, body: Value, status: u16) -> Value {
    let reply = c.twin.call(
        url,
        Options {
            method: "POST",
            body: Some(body),
            ..Default::default()
        },
    );
    assert_eq!(reply.status, status, "{reply:?}");
    reply.body
}

fn register(c: &Client, wire: &str) -> String {
    post(
        c,
        "/webhook_endpoints",
        json!({"url": URL, "enabled_event_types":[wire]}),
        201,
    )["secret"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn bytes(db: &Connection) -> Vec<u8> {
    db.query_row("SELECT state FROM twin_v1 WHERE label=''", [], |row| {
        row.get(0)
    })
    .unwrap()
}

fn check_snapshot(path: &Path, expected: &Value) {
    let db = Connection::open(path).unwrap();
    let state: State = serde_json::from_slice(&bytes(&db)).unwrap();
    assert!(state.is_queued());
    assert_eq!(json!(state.pending_jobs()), expected["pending"]);
    assert_eq!(state.queue_snapshot().unwrap(), expected["queue"]);
    for (index, event) in state.stage_events().enumerate() {
        assert_eq!(event.event_sequence, index as u64 + 1);
        assert_eq!(json!(event), expected["queue"]["events"][index]);
    }
}

#[test]
fn old_inline_row_and_job_load_without_queue_fields_or_new_fingerprint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("legacy.sqlite");
    let before = {
        let c = Client::start(Some(&path), scope());
        c.ok(adjustment("existing", 3));
        c.inspect()
    };
    {
        let db = Connection::open(&path).unwrap();
        let mut row: Value = serde_json::from_slice(&bytes(&db)).unwrap();
        row.as_object_mut().unwrap().remove("generation");
        assert!(row.get("queue").is_none());
        assert!(row["jobs"][0].get("metadata").is_none());
        db.execute(
            "UPDATE twin_v1 SET state=?1",
            [serde_json::to_vec(&row).unwrap()],
        )
        .unwrap();
    }
    let c = Client::launch(Some(&path), scope());
    for invalid in [
        json!({"mode":"unknown"}),
        json!({"mode":"inline","paused":["rating"]}),
        json!({"mode":"queued","delay_seconds":{"unknown":1}}),
        json!({"mode":"queued","delay_seconds":{"s3":-1}}),
        json!({"mode":"queued"}),
    ] {
        assert!(c.call(setup(invalid))["error"].is_string());
    }
    assert_eq!(
        c.ok(setup(json!({"mode":"inline"})))["fingerprint"],
        DEFAULT
    );
    assert_eq!(c.inspect(), before);
    assert!(before.get("queue").is_none());
    for cmd in [
        step(),
        json!({"op":"pause","stage":"ledger"}),
        json!({"op":"delay","stage":"rating","seconds":1}),
    ] {
        assert_eq!(c.call(cmd)["error"], "control_rejected");
    }
    assert_eq!(c.ok(drain(1))["count"], 1);
    assert_eq!(c.inspect()["balance"], 3);
}

#[test]
fn paused_work_keeps_priority_sequence_and_limit_across_restart_and_replay() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("jobs.sqlite");
    let config = json!({"mode":"queued","paused":["deliver"],"delay_seconds":{"follow_up":2}});
    let c = queued(Some(&path), config.clone());
    let initial = c.inspect();
    let mut causes = vec![];
    for (key, priority) in [("A", 3), ("B", -1), ("C", -1)] {
        let mut request = adjustment(key, 1);
        request["request"]["steps"] = json!([{"delay_seconds":1,"priority":priority}]);
        causes.push(c.ok(request)["correlation"].clone());
    }
    let pending = c.inspect();
    let first = &pending["pending"][3];
    assert_eq!(first["stage"], "follow_up");
    assert_eq!(first["scope"], scope());
    assert_eq!(first["cause"], "fixture");
    assert_eq!(first["input_revision"], 0);
    assert_eq!(first["attempt"], 1);
    assert_eq!(first["delay_seconds"], 2);
    assert_eq!(first["enqueued_at"], START);
    assert_eq!(first["due"], "2026-03-01T00:00:03Z");
    assert_eq!(first["correlation"], causes[1]);
    assert_eq!(c.ok(step())["count"], 0);
    assert_eq!(c.ok(drain(100))["now"], START);
    assert_eq!(c.ok(advance(2))["count"], 0);
    c.ok(json!({"op":"delay","stage":"follow_up","seconds":0}));
    c.ok(json!({"op":"pause","stage":"follow_up"}));
    assert_eq!(
        c.ok(advance(5)),
        json!({"count":0,"now":"2026-03-01T00:00:05Z","next_due":null})
    );
    let saved = c.inspect();
    assert_eq!(saved["pending"], pending["pending"]);
    c.ok(json!({"op":"checkpoint","label":"paused"}));
    drop(c);

    let c = queued(Some(&path), config);
    assert_eq!(c.inspect(), saved);
    check_snapshot(&path, &saved);
    c.ok(json!({"op":"resume","stage":"follow_up"}));
    assert_eq!(c.call(drain(0))["error"], "job_limit");
    assert_eq!(c.call(drain(100001))["error"], "control_rejected");
    assert_eq!(c.ok(step())["count"], 1);
    let limited = c.call(drain(1));
    assert_eq!(limited["error"], "job_limit");
    assert_eq!(limited["count"], 1);
    assert_eq!(limited["now"], saved["now"]);
    assert_eq!(limited["pending"], c.inspect()["pending"]);
    assert_eq!(c.ok(drain(1))["count"], 1);
    let children = c.inspect();
    for (i, index) in [1, 2, 0].into_iter().enumerate() {
        assert_eq!(children["executed"][i]["correlation"], causes[index]);
        assert_eq!(
            children["pending"][i + 3]["parent"],
            children["executed"][i]["id"]
        );
        assert_eq!(children["pending"][i + 3]["due"], saved["now"]);
    }
    c.ok(json!({"op":"resume","stage":"deliver"}));
    assert_eq!(c.ok(drain(6))["count"], 6);
    let done = c.inspect();
    assert_eq!(done["pending"], json!([]));
    assert_eq!(done["now"], saved["now"]);
    assert_eq!(done["callbacks"].as_array().unwrap().len(), 6);
    assert!(
        done["callbacks"]
            .as_array()
            .unwrap()
            .iter()
            .all(|e| e["at"] == saved["now"])
    );
    assert!(!done.to_string().contains("private@example.invalid"));
    let filtered =
        c.ok(json!({"op":"inspect","query":{"correlation":causes[0],"from":saved["now"]}}));
    let events = filtered["queue"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 7);
    assert!(
        events
            .iter()
            .all(|event| event["job"]["correlation"] == causes[0] && event["at"] == saved["now"])
    );
    c.ok(json!({"op":"restore","label":"paused"}));
    assert_eq!(c.inspect(), saved);
    c.ok(json!({"op":"resume","stage":"follow_up"}));
    assert_eq!(c.ok(advance(5))["count"], 3);
    c.ok(json!({"op":"resume","stage":"deliver"}));
    assert_eq!(c.ok(advance(5))["count"], 6);
    assert_eq!(c.inspect(), done);
    c.ok(json!({"op":"reset","revision":"synthetic-1"}));
    assert_eq!(c.inspect(), initial);
}

fn schedule_backfill(c: &Client) -> String {
    let doc = post(
        c,
        "/events/backfills",
        json!({
            "timeframe_start":"2026-02-26T00:00:00Z",
            "timeframe_end":"2026-02-27T00:00:00Z",
            "close_time":"2026-03-01T00:00:01Z"
        }),
        200,
    );
    format!("/events/backfills/{}", doc["id"].as_str().unwrap())
}

#[test]
fn reflection_commits_with_signed_successor_and_retries_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reflection.sqlite");
    let config = json!({"mode":"queued","delay_seconds":{"backfill":2}});
    let c = queued(Some(&path), config.clone());
    let secret = register(&c, "backfill.reflected");
    let url = schedule_backfill(&c);
    c.ok(json!({"op":"delay","stage":"webhook","seconds":2}));
    c.ok(json!({"op":"arrange","operation":"stage","stage":"backfill","outcomes":["timeout"]}));
    let job = c.inspect()["pending"][0].clone();
    assert_eq!(job["due"], "2026-03-01T00:00:03Z");
    assert_eq!(c.ok(advance(2))["count"], 0);
    assert_eq!(c.ok(drain(10))["now"], "2026-03-01T00:00:02Z");
    assert_eq!(c.twin.get(&url).body["status"], "pending");
    assert_eq!(c.ok(advance(3))["count"], 1);
    let failed = c.inspect();
    assert_eq!(failed["executed"], json!([]));
    assert_eq!(failed["outbox"], json!([]));
    assert_eq!(failed["pending"].as_array().unwrap().len(), 1);
    assert_eq!(failed["pending"][0]["id"], job["id"]);
    assert_eq!(failed["pending"][0]["attempt"], 2);
    assert_eq!(failed["pending"][0]["due"], "2026-03-01T00:00:04Z");
    assert_eq!(failed["queue"]["events"][2]["transition"], "retry");
    assert_eq!(failed["queue"]["events"][2]["outcome"], "timeout");
    assert_eq!(c.twin.get(&url).body["status"], "pending");
    c.ok(json!({"op":"checkpoint","label":"retry"}));
    drop(c);

    let c = queued(Some(&path), config.clone());
    assert_eq!(c.inspect(), failed);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("CREATE TRIGGER reject_commit BEFORE UPDATE ON twin_v1 BEGIN SELECT RAISE(ABORT,'rollback'); END;").unwrap();
    assert_eq!(c.call(advance(4))["error"], "control_rejected");
    db.execute_batch("DROP TRIGGER reject_commit").unwrap();
    assert_eq!(c.inspect(), failed);
    assert_eq!(c.twin.get(&url).body["status"], "pending");
    assert_eq!(c.ok(advance(4))["count"], 1);
    let reflected = c.twin.get(&url).body;
    assert_eq!(reflected["status"], "reflected");
    let committed = c.inspect();
    assert_eq!(committed["executed"].as_array().unwrap().len(), 1);
    assert_eq!(committed["outbox"].as_array().unwrap().len(), 1);
    assert_eq!(committed["outbox"][0]["event_type"], "backfill.reflected");
    let hook = &committed["pending"][0];
    assert_eq!(hook["stage"], "webhook");
    assert_eq!(hook["event_id"], committed["outbox"][0]["id"]);
    assert_eq!(hook["parent"], job["id"]);
    assert_eq!(hook["input_revision"], job["input_revision"]);
    assert_eq!(hook["due"], "2026-03-01T00:00:06Z");
    check_snapshot(&path, &committed);
    c.ok(json!({"op":"restore","label":"retry"}));
    c.ok(advance(4));
    assert_eq!(c.inspect(), committed);
    let receiver = Recorder::attach(&c, URL, [500]);
    assert_eq!(c.ok(advance(5))["count"], 0);
    assert_eq!(c.ok(step())["count"], 0);
    c.ok(json!({"op":"pause","stage":"webhook"}));
    assert_eq!(c.ok(advance(8))["count"], 0);
    receiver.empty();
    c.ok(json!({"op":"resume","stage":"webhook"}));
    let dispatched = c.ok(step());
    assert_eq!(dispatched["now"], "2026-03-01T00:00:08Z");
    assert_eq!(dispatched["next_due"], "2026-03-01T00:00:13Z");
    let first = receiver.next();
    assert_eq!(first.timestamp, "2026-03-01T00:00:08.000Z");
    assert_eq!(first.checked(&secret)["backfill"], reflected);
    let retry = c.inspect();
    assert_eq!(retry["attempts"][0]["at"], dispatched["now"]);
    assert_eq!(retry["pending"][0]["attempt"], 2);
    assert_eq!(retry["pending"][0]["id"], hook["id"]);
    assert_ne!(retry["pending"][0]["sequence"], hook["sequence"]);
    assert_eq!(retry["pending"][0]["delay_seconds"], 0);
    assert!(!retry.to_string().contains(&secret));
    drop(receiver);
    drop(c);
    let c = queued(Some(&path), config);
    let receiver = Recorder::attach(&c, URL, [204]);
    assert_eq!(c.inspect(), retry);
    assert_eq!(c.ok(advance(12))["count"], 0);
    receiver.empty();
    assert_eq!(c.ok(advance(13))["count"], 1);
    let second = receiver.next();
    assert_eq!(first.raw, second.raw);
    assert_ne!(first.signature, second.signature);
    assert_eq!(second.checked(&secret)["id"], hook["event_id"]);
    let done = c.inspect();
    assert_eq!(done["pending"], json!([]));
    assert_eq!(done["attempts"][1]["outcome"], "success");
    assert_eq!(done["outbox"].as_array().unwrap().len(), 1);
    assert_eq!(
        done["queue"]["events"].as_array().unwrap().last().unwrap()["transition"],
        "completed"
    );
}

#[test]
fn exhausted_stage_has_no_effects_and_can_recover_from_a_checkpoint() {
    let c = queued(None, json!({"mode":"queued"}));
    let url = schedule_backfill(&c);
    c.ok(json!({"op":"checkpoint","label":"healthy"}));
    c.ok(json!({"op":"arrange","operation":"stage","stage":"backfill","outcomes":["rejection","timeout","rejection"]}));
    assert_eq!(c.ok(advance(1))["next_due"], "2026-03-01T00:00:02Z");
    assert_eq!(c.ok(advance(2))["next_due"], "2026-03-01T00:00:04Z");
    assert_eq!(c.ok(advance(3))["count"], 0);
    assert_eq!(c.ok(advance(20))["count"], 1);
    let done = c.inspect();
    assert_eq!(done["pending"], json!([]));
    assert_eq!(done["outbox"], json!([]));
    assert_eq!(c.twin.get(&url).body["status"], "pending");
    assert_eq!(done["queue"]["exhausted"][0]["attempt"], 3);
    assert_eq!(done["queue"]["events"][8]["transition"], "exhausted");
    assert_eq!(
        done["queue"]["events"][8]["job"],
        done["queue"]["exhausted"][0]
    );
    c.ok(adjustment("still healthy", 1));
    assert_eq!(c.ok(drain(1))["count"], 1);
    c.ok(json!({"op":"restore","label":"healthy"}));
    assert_eq!(c.ok(advance(1))["count"], 1);
    assert_eq!(c.twin.get(&url).body["status"], "reflected");
    assert_eq!(c.inspect()["queue"]["exhausted"], json!([]));
}

#[test]
fn replacement_fences_in_flight_ack_even_when_identity_and_sequence_repeat() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stale.sqlite");
    let cfg = json!({"mode":"queued"});
    let driver = queued(Some(&path), cfg.clone());
    let admin = queued(Some(&path), cfg);
    let publish = || {
        let secret = register(&admin, "resource_event.test");
        admin.ok(
            json!({"op":"webhook","event_type":"resource_event.test","fields":{"properties":{}}}),
        );
        secret
    };
    let mut secret = publish();
    admin.ok(json!({"op":"checkpoint","label":"before"}));
    let before = admin.inspect();
    for reset in [false, true] {
        let (release, wait) = tokio::sync::oneshot::channel();
        let receiver = Recorder::with_replies(&driver, URL, [async move { wait.await.unwrap() }]);
        std::thread::scope(|s| {
            let drive = s.spawn(|| driver.call(advance(30)));
            let capture = receiver.next();
            assert_eq!(
                capture.checked(&secret)["id"],
                before["pending"][0]["event_id"]
            );
            assert_eq!(
                admin.inspect()["queue"]["events"][1]["transition"],
                "started"
            );
            assert_eq!(admin.call(step())["error"], "control_rejected");
            if reset {
                admin.ok(json!({"op":"reset","revision":"synthetic-1"}));
                secret = publish();
            } else {
                admin.ok(json!({"op":"restore","label":"before"}));
            }
            assert_eq!(admin.inspect(), before);
            release.send(500).unwrap();
            assert_eq!(drive.join().unwrap()["error"], "control_rejected");
            assert_eq!(driver.inspect(), before);
        });
    }
    let receiver = Recorder::attach(&driver, URL, [204]);
    assert_eq!(driver.ok(step())["count"], 1);
    receiver.next().checked(&secret);
    let done = admin.inspect();
    assert_eq!(done["pending"], json!([]));
    assert_eq!(done["attempts"].as_array().unwrap().len(), 1);
    assert_eq!(done["attempts"][0]["status"], 204);
    assert_eq!(done["now"], START);
}

#[test]
fn signed_attempts_stop_at_eight_and_disabling_cancels_pending_delivery() {
    let c = queued(None, json!({"mode":"queued","delay_seconds":{"webhook":1}}));
    let wire = "resource_event.test";
    register(&c, wire);
    let send = || c.ok(json!({"op":"webhook","event_type":wire,"fields":{"properties":{}}}));
    let event = send();
    let pending = c.inspect()["pending"][0].clone();
    assert_eq!(
        c.call(
            json!({"op":"arrange","operation":"stage","stage":"webhook","outcomes":["success"]})
        )["error"],
        "control_rejected"
    );
    assert_eq!(c.ok(drain(10))["count"], 0);
    // No receiver is attached. All of these are real transport timeouts.
    let report = c.ok(json!({"op":"advance","to":"2026-03-03T00:00:00Z"}));
    assert_eq!(report["count"], 8);
    assert_eq!(report["next_due"], Value::Null);
    let done = c.inspect();
    assert_eq!(done["pending"], json!([]));
    let failed = &done["queue"]["exhausted"][0];
    assert_eq!(failed["id"], pending["id"]);
    assert_eq!(failed["attempt"], 8);
    assert_eq!(failed["event_id"], event["event_id"]);
    assert_eq!(done["queue"]["event_sequence"], 24);
    let mut time = "2026-03-01T00:00:01Z"
        .parse::<orb_twin::runtime::Instant>()
        .unwrap();
    let mut sequence = 0;
    for (index, wait) in [0, 5, 300, 1800, 7200, 18000, 36000, 36000]
        .into_iter()
        .enumerate()
    {
        time += chrono::TimeDelta::seconds(wait);
        let attempt = &done["attempts"][index];
        let executed = &done["executed"][index];
        assert_eq!(attempt["at"], json!(time));
        assert_eq!(attempt["outcome"], "timeout");
        assert_eq!(attempt["number"], index + 1);
        assert_eq!(executed["id"], failed["id"]);
        assert_eq!(executed["attempt"], attempt["number"]);
        assert!(executed["sequence"].as_u64().unwrap() > sequence);
        sequence = executed["sequence"].as_u64().unwrap();
    }
    let canceled = send();
    let url = format!(
        "/webhook_endpoints/{}/disable",
        pending["endpoint_id"].as_str().unwrap()
    );
    let reply = c.twin.call(
        &url,
        Options {
            method: "POST",
            ..Default::default()
        },
    );
    assert_eq!(reply.status, 200);
    let state = c.inspect();
    assert_eq!(state["pending"], json!([]));
    assert_eq!(state["queue"]["events"][25]["transition"], "canceled");
    assert_eq!(
        state["queue"]["events"][25]["job"]["event_id"],
        canceled["event_id"]
    );
    assert_eq!(state["queue"]["exhausted"], done["queue"]["exhausted"]);
    assert_eq!(state["attempts"], done["attempts"]);
}

#[test]
fn process_death_after_receipt_recovers_the_intent_without_repeating_reflection() {
    use std::{io::Write, os::unix::net::UnixStream};

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("unacknowledged.sqlite");
    let config = json!({"mode":"queued"});
    let c = queued(Some(&path), config.clone());
    let secret = register(&c, "backfill.reflected");
    let url = schedule_backfill(&c);
    // Status zero makes the loopback recorder accept the bytes but withhold
    // the response. Leave this command open while killing the service.
    let receiver = Recorder::attach(&c, URL, [0]);
    let mut command = UnixStream::connect(&c.socket).unwrap();
    writeln!(
        command,
        "{}",
        json!({"scope":scope(),"command":advance(10)})
    )
    .unwrap();
    let original = receiver.next();
    let body = original.checked(&secret);
    drop(c);
    drop(command);
    drop(receiver);

    let c = queued(Some(&path), config);
    let interrupted = c.inspect();
    assert_eq!(interrupted["now"], "2026-03-01T00:00:01Z");
    assert_eq!(interrupted["attempts"], json!([]));
    assert_eq!(interrupted["executed"].as_array().unwrap().len(), 1);
    assert_eq!(interrupted["executed"][0]["stage"], "backfill");
    assert_eq!(interrupted["pending"].as_array().unwrap().len(), 1);
    assert_eq!(interrupted["pending"][0]["event_id"], body["id"]);
    assert_eq!(c.twin.get(&url).body, body["backfill"]);
    let receiver = Recorder::attach(&c, URL, [204]);
    assert_eq!(c.ok(drain(10))["count"], 1);
    let replay = receiver.next();
    assert_eq!(replay.checked(&secret), body);
    assert_eq!(replay.raw, original.raw);
    let done = c.inspect();
    assert_eq!(done["pending"], json!([]));
    assert_eq!(done["outbox"], interrupted["outbox"]);
    assert_eq!(done["attempts"].as_array().unwrap().len(), 1);
    assert_eq!(done["attempts"][0]["status"], 204);
    assert_eq!(done["executed"][1], interrupted["pending"][0]);
}

#[test]
fn queued_intents_only_expose_catalog_types_and_verified_customer_ids() {
    let c = queued(None, json!({"mode":"queued","paused":["webhook"]}));
    let secret = register(&c, "customer.created");
    let mut customer = post(
        &c,
        "/customers",
        json!({
            "name":"private-name","email":"private@example.invalid",
            "external_customer_id":"private-alias"
        }),
        201,
    );
    let state = c.inspect();
    assert_eq!(state["outbox"][0]["event_type"], "customer.created");
    assert_eq!(state["outbox"][0]["customer_id"], customer["id"]);
    assert_eq!(state["outbox"][0]["id"], state["pending"][0]["event_id"]);
    customer["id"] = json!("private-unverified");
    c.ok(json!({"op":"webhook","event_type":"customer.created",
        "fields":{"customer":customer,"properties":{}}}));
    c.ok(json!({"op":"webhook_type","name":"fixture.private-name"}));
    c.ok(json!({"op":"webhook","event_type":"fixture.private-name",
        "fields":{"properties":{"key":"private-property"}}}));
    let state = c.inspect();
    assert_eq!(state["outbox"][1]["event_type"], "customer.created");
    assert!(state["outbox"][1].get("customer_id").is_none());
    assert!(state["outbox"][2].get("event_type").is_none());
    let trace = state.to_string();
    for sensitive in [secret.as_str(), URL, "private-", "private@example.invalid"] {
        assert!(!trace.contains(sensitive));
    }
}
