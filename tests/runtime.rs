mod common;
use common::{DEFAULT, KEY, Options, Twin, Workspace, rejected};
use serde_json::{Value, json};
#[path = "common/control.rs"]
mod control;
#[path = "runtime/queued.rs"]
mod queued;
use control::Client;

fn scope() -> Value {
    json!({"run":"a","account":"synthetic","mode":"test"})
}

fn init() -> Value {
    json!({"op":"initialize","revision":"synthetic-1"})
}

fn adjustment(key: &str, delta: i64) -> Value {
    json!({"op":"adjust","request":{"key":key,"customer":"private@example.invalid","delta":delta}})
}

fn advance(second: u32) -> Value {
    json!({"op":"advance","to":format!("2026-03-01T00:00:{second:02}Z")})
}

fn drain(limit: u32) -> Value {
    json!({"op":"drain","limit":limit})
}

#[test]
fn injected_failure_rolls_back_the_whole_adjustment_and_id_allocator() {
    let c = Client::start(None, scope());
    c.ok(adjustment("first", 7));
    c.ok(drain(1));
    let before = c.inspect();
    c.ok(json!({"op":"checkpoint","label":"clean"}));
    c.ok(json!({"op":"arrange","operation":"adjust","outcomes":["rejection","success"]}));
    let mut request = adjustment("private-replay-token", 10);
    request["request"]["steps"] = json!([{"delay_seconds":3,"priority":1}]);
    assert_eq!(c.call(request.clone())["error"], "transaction_failed");
    assert_eq!(c.inspect(), before);
    let response = c.ok(request.clone());
    assert_eq!(response["balance"], 17);
    let committed = c.inspect();
    assert_eq!(committed["replay_count"], 2);
    assert_eq!(committed["pending"].as_array().unwrap().len(), 2);
    assert_eq!(committed["outbox"].as_array().unwrap().len(), 2);
    assert_eq!(c.ok(request.clone()), response);
    assert!(c.call(adjustment("private-replay-token", 11))["error"].is_string());
    assert_eq!(c.inspect(), committed);
    c.ok(json!({"op":"restore","label":"clean"}));
    assert_eq!(c.ok(request), response);
    assert_eq!(c.inspect(), committed);
}

#[test]
fn restored_jump_and_incremental_advances_match_including_child_jobs_and_callbacks() {
    let c = Client::start(None, scope());
    let mut ids = Vec::new();
    for (key, priority) in [("A", 2), ("B", -1), ("C", -1)] {
        let mut req = adjustment(key, 2);
        req["request"]["steps"] = json!([{"delay_seconds":2,"priority":priority},
            {"delay_seconds":3,"priority":1}]);
        ids.push(c.ok(req)["correlation"].clone());
    }
    let limited = c.call(drain(1));
    assert_eq!(limited["error"], "job_limit");
    assert_eq!(limited["count"], 1);
    assert_eq!(limited["pending"], c.inspect()["pending"]);
    assert_eq!(limited["pending"].as_array().unwrap().len(), 5);
    assert_eq!(c.ok(drain(2))["next_due"], "2026-03-01T00:00:02Z");
    c.ok(json!({"op":"arrange","operation":"deliver","outcomes":["timeout","success"]}));
    c.ok(json!({"op":"checkpoint","label":"branch"}));
    let checkpoint = c.inspect();
    let jump = c.ok(advance(10));
    assert_eq!(jump["count"], 13);
    assert_eq!(jump["next_due"], Value::Null);
    let expected = c.inspect();
    let executed = expected["executed"].as_array().unwrap();
    let jobs: Vec<_> = executed
        .iter()
        .filter(|j| j["kind"] == "follow_up")
        .collect();
    assert_eq!(jobs.len(), 6);
    for (index, id) in [1, 2, 0].into_iter().enumerate() {
        assert_eq!(jobs[index]["correlation"], ids[id]);
        assert_eq!(jobs[index]["due"], "2026-03-01T00:00:02Z");
        assert_eq!(jobs[index + 3]["parent"], jobs[index]["id"]);
        assert_eq!(jobs[index + 3]["due"], "2026-03-01T00:00:05Z");
    }
    assert_eq!(expected["attempts"].as_array().unwrap().len(), 10);
    assert_eq!(expected["attempts"][9]["at"], "2026-03-01T00:00:07Z");
    assert_eq!(expected["attempts"][9]["id"], expected["attempts"][3]["id"]);
    assert_eq!(expected["attempts"][3]["outcome"], "timeout");
    c.ok(adjustment("abandoned", 999));
    assert!(c.call(json!({"op":"checkpoint","label":"branch"}))["error"].is_string());
    c.ok(json!({"op":"restore","label":"branch"}));
    assert_eq!(c.inspect(), checkpoint);
    for second in [1, 2, 3, 5, 6, 7, 10] {
        c.ok(advance(second));
    }
    assert_eq!(c.inspect(), expected);
    assert_eq!(c.ok(drain(0))["count"], 0);
    for command in [
        advance(9),
        json!({"op":"advance","to":"2026-02-31T00:00:00Z"}),
        json!({"op":"advance","to":"2026-03-01T05:00:00+01:00"}),
        drain(100_001),
    ] {
        assert!(c.call(command)["error"].is_string());
    }
    assert_eq!(c.inspect(), expected);
}

#[test]
fn retry_survives_process_death_without_repeating_the_adjustment() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.sqlite");
    let request = adjustment("same-token", 15);
    let (response, waiting) = {
        let c = Client::start(Some(&path), scope());
        c.ok(json!({"op":"arrange","operation":"deliver","outcomes":["rejection","success"]}));
        let response = c.ok(request.clone());
        assert_eq!(c.ok(drain(1))["count"], 1);
        c.ok(json!({"op":"checkpoint","label":"queued"}));
        (response, c.inspect())
    };
    let c = Client::launch(Some(&path), scope());
    let mut incompatible = init();
    incompatible["settings"] = json!({"seed":"different"});
    assert!(c.call(incompatible)["error"].is_string());
    c.ok(init());
    assert_eq!(c.inspect(), waiting);
    assert_eq!(c.ok(request), response);
    assert_eq!(
        c.ok(drain(10)),
        json!({"count":0,"now":"2026-03-01T00:00:00Z","next_due":"2026-03-01T00:00:05Z"})
    );
    assert_eq!(c.ok(advance(4))["count"], 0);
    assert_eq!(c.ok(advance(5))["count"], 1);
    let done = c.inspect();
    assert_eq!(done["pending"], json!([]));
    assert_eq!(done["changes"].as_array().unwrap().len(), 1);
    assert_eq!(done["balance"], 15);
    assert_eq!(done["replay_count"], 1);
    assert_eq!(done["outbox"].as_array().unwrap().len(), 1);
    assert_eq!(done["attempts"].as_array().unwrap().len(), 2);
    assert_eq!(done["callbacks"].as_array().unwrap().len(), 2);
    assert_eq!(done["callbacks"][0]["id"], response["event_id"]);
    assert_eq!(done["callbacks"][1]["id"], response["event_id"]);
    assert_eq!(
        done["callbacks"][0]["payload_sha256"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    assert_eq!(
        done["callbacks"][0]["payload_sha256"],
        done["callbacks"][1]["payload_sha256"]
    );
    for (i, outcome) in ["rejection", "success"].iter().enumerate() {
        assert_eq!(done["attempts"][i]["id"], response["event_id"]);
        assert_eq!(done["attempts"][i]["number"], i + 1);
        assert_eq!(done["attempts"][i]["outcome"], *outcome);
    }
    c.ok(json!({"op":"restore","label":"queued"}));
    assert_eq!(c.inspect(), waiting);
    c.ok(advance(5));
    assert_eq!(c.inspect(), done);
}

#[test]
fn same_database_separates_runs_accounts_modes_and_reset() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.sqlite");
    let mut clients = vec![Client::start(Some(&path), scope())];
    for (field, other) in [("run", "b"), ("account", "second"), ("mode", "live")] {
        let mut another = scope();
        another[field] = json!(other);
        clients.push(Client::start(Some(&path), another));
    }
    std::thread::scope(|s| {
        for (i, c) in clients.iter().enumerate() {
            s.spawn(move || {
                let amount = i as i64 + 1;
                c.ok(adjustment("shared", amount));
                c.ok(json!({"op":"checkpoint","label":"shared"}));
                assert_eq!(c.inspect()["balance"], amount);
            });
        }
    });
    let first = &clients[0];
    for c in &clients[1..] {
        assert!(first.send(json!({"scope":c.scope,"command":drain(1)}))["error"].is_string());
    }
    assert!(first.call(json!({"op":"reset","revision":"wrong"}))["error"].is_string());
    assert_eq!(first.inspect()["balance"], 1);
    assert_eq!(
        first.ok(json!({"op":"reset","revision":"synthetic-1"}))["fingerprint"],
        DEFAULT
    );
    assert!(first.call(json!({"op":"restore","label":"shared"}))["error"].is_string());
    assert_eq!(first.inspect(), Client::start(None, scope()).inspect());
    for (i, c) in clients.iter().enumerate().skip(1) {
        c.ok(json!({"op":"restore","label":"shared"}));
        assert_eq!(c.ok(drain(1))["count"], 1);
        let state = c.inspect();
        assert_eq!(state["balance"], i + 1);
        assert_eq!(state["attempts"].as_array().unwrap().len(), 1);
    }
}

#[test]
fn private_only_custom_fixture_redacted_inspection_and_disposable_default() {
    let default = Twin::start();
    assert!(default.startup.get("control").is_none());
    rejected(
        &mut Workspace::clean().command(&["--database", "orphan"]),
        "requires private controls",
    );
    let c = Client::launch(None, scope());
    assert!(c.call(drain(5))["error"].is_string());
    assert!(c.send(json!({"command":init()}))["error"].is_string());
    let mut setup = init();
    setup["settings"] = json!({"keys":["twin-custom"],"providers":{"fake":{"secret":"private-token"}},
        "flags":{"feature":true},"grace_seconds":{"reports":43200},"seed":"custom",
        "clock":"2026-01-31T00:00:00.001Z","timezone":"America/Los_Angeles"});
    let ready = c.ok(setup.clone());
    assert_eq!(ready, c.ok(setup));
    assert_ne!(ready["fingerprint"], DEFAULT);
    assert!(c.call(init())["error"].is_string());
    assert_eq!(c.twin.get("/ping").status, 401);
    let ping = c.twin.call(
        "/ping",
        Options {
            key: Some("twin-custom"),
            ..Default::default()
        },
    );
    assert_eq!(ping.status, 200);
    assert_eq!(ping.headers["content-type"], "application/json");
    for path in [
        "/private/advance",
        "/control",
        "/adjust",
        "/initialize",
        "/inspect",
        "/reset",
    ] {
        let reply = c.twin.call(
            path,
            Options {
                method: "POST",
                key: Some("twin-custom"),
                body: Some(adjustment("secret", 10)),
                ..Default::default()
            },
        );
        assert_eq!(reply.status, 404);
    }
    let response = c.ok(adjustment("private-replay-token", 42));
    c.ok(drain(1));
    let state = c.inspect();
    assert_eq!(state["now"], "2026-01-31T00:00:00.001Z");
    for secret in [
        KEY,
        "twin-custom",
        "private-token",
        "private@example.invalid",
        "private-replay-token",
    ] {
        assert!(!state.to_string().contains(secret));
        assert!(!ready.to_string().contains(secret));
    }
    let query = |q: Value| c.ok(json!({"op":"inspect","query":q}));
    assert_eq!(query(json!({"correlation":response["correlation"]})), state);
    assert_eq!(
        query(json!({"customer":"private@example.invalid","from":state["now"]})),
        state
    );
    assert_eq!(query(json!({"customer":"nobody"}))["changes"], json!([]));
    assert_eq!(query(json!({"until":state["now"]}))["attempts"], json!([]));
    drop(c);
    assert_eq!(Client::start(None, scope()).inspect()["balance"], 0);
}

#[test]
fn arithmetic_error_preserves_state_and_retry_budget_is_finite() {
    let c = Client::start(None, scope());
    c.ok(json!({"op":"arrange","operation":"deliver","outcomes":vec!["timeout";9]}));
    let event = c.ok(adjustment("large", i64::MAX));
    let before = c.inspect();
    assert!(c.call(adjustment("overflow", 1))["error"].is_string());
    assert_eq!(c.inspect(), before);
    let result = c.ok(json!({"op":"advance","to":"2026-03-03T00:00:00Z"}));
    assert_eq!(result["count"], 8);
    assert_eq!(result["next_due"], Value::Null);
    let done = c.inspect();
    assert_eq!(done["callbacks"].as_array().unwrap().len(), 8);
    assert_eq!(done["attempts"].as_array().unwrap().len(), 8);
    for a in done["attempts"].as_array().unwrap() {
        assert_eq!(a["outcome"], "timeout");
        assert_eq!(a["id"], event["event_id"]);
    }
    assert_eq!(done["balance"], i64::MAX);
}

#[test]
fn concurrent_writers_share_the_same_replay_decision_and_balance() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("state.sqlite");
    let a = Client::start(Some(&path), scope());
    let b = Client::start(Some(&path), scope());
    let barrier = std::sync::Barrier::new(2);
    let write = |client: &Client, key: &str| {
        barrier.wait();
        let response = client.ok(adjustment("same", 11));
        client.ok(adjustment(key, 1));
        response
    };
    std::thread::scope(|s| {
        let first = s.spawn(|| write(&a, "left"));
        let second = write(&b, "right");
        assert_eq!(first.join().unwrap(), second);
    });
    let state = a.inspect();
    assert_eq!(state, b.inspect());
    assert_eq!(state["balance"], 13);
    assert_eq!(state["replay_count"], 3);
    assert_eq!(state["outbox"].as_array().unwrap().len(), 3);
    assert_eq!(state["pending"].as_array().unwrap().len(), 3);
}
