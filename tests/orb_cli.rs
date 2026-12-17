//! Optional end-to-end check with the released vicentereig/orb binary.
#[allow(dead_code)]
mod common;

use common::{KEY, Options, Twin};
use serde_json::Value;
use std::{env, process::Command};

#[test]
#[ignore = "install github.com/vicentereig/orb/cmd/orb@v0.2.0 on PATH"]
fn search_replayed_usage() {
    let twin = Twin::start();
    let orb = |args: &[&str]| {
        let output = Command::new("orb")
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap())
            .env("ORB_BASE_URL", twin.startup["baseUrl"].as_str().unwrap())
            .env("ORB_API_KEY", KEY)
            .args(args)
            .output()
            .expect("install the orb CLI on PATH");
        assert!(output.status.success(), "{output:?}");
        let reply: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(reply["success"], true);
        reply["data"].clone()
    };
    assert_eq!(orb(&["ping"])["response"], "pong");

    let fixture: Value = serde_json::from_str(include_str!("vcr/usage.json")).unwrap();
    let requests = fixture["interactions"].as_array().unwrap();
    let uploads: Vec<_> = requests
        .iter()
        .filter(|i| i["request"]["target"] == "/ingest")
        .collect();
    assert_eq!(uploads.len(), 2);
    for upload in uploads {
        let request = &upload["request"];
        let key = request["headers"]["idempotency-key"].as_str().unwrap();
        let reply = twin.call(
            "/ingest",
            Options {
                method: "POST",
                headers: &[("Idempotency-Key", key)],
                body: Some(request["body"].clone()),
                ..Default::default()
            },
        );
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, upload["reply"]["body"]);
        assert_eq!(
            reply.headers.contains_key("idempotent-replayed"),
            upload["reply"]["headers"]["idempotent-replayed"] == "true"
        );
    }
    let result = orb(&[
        "events",
        "search",
        "--id",
        "row",
        "--from",
        "2026-02-28T23:59:00Z",
        "--to",
        "2026-03-01T00:00:00Z",
    ]);
    let events = result["data"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["id"], "row");
    assert_eq!(events[0]["properties"]["units"], 7);
}
