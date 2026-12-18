//! Optional end-to-end check with the released vicentereig/orb binary.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[allow(dead_code)]
#[path = "mcp/server.rs"]
mod server;
#[path = "vcr/strict.rs"]
mod strict;

use common::Options;
use serde_json::{Value, json};
use server::{READ, Server};

#[test]
#[ignore = "install github.com/vicentereig/orb/cmd/orb@v0.2.0 on PATH"]
fn search_replayed_usage() {
    const FROM: &str = "2026-02-28T23:59:00Z";
    const TO: &str = "2026-03-01T00:00:00Z";
    const RETRY: &str = "2026-03-01T00:00:05.000Z";
    let fixture: Value = serde_json::from_str(include_str!("vcr/usage.json")).unwrap();
    let ping = json!({"method":"GET","account":"synthetic","target":"/ping","headers":{}});
    let upload = json!({"method":"POST","account":"synthetic","target":"/ingest",
    "headers":{"idempotency-key":"upload"},"body":{"events":[{
        "event_name":"calls","external_customer_id":"sample","timestamp":"2026-02-28T23:59:59Z",
        "properties":{"units":7},"idempotency_key":"row"
    }]}});
    let args = json!({"event_ids":["row"],"timeframe_start":FROM,"timeframe_end":TO});
    let search = json!({"method":"POST","account":"synthetic","target":"/events/search",
        "headers":{},"body":args});
    let plan = [(0, ping), (0, upload.clone()), (5, upload), (5, search)];
    // Check the cassette's statuses and behavioral headers as well as its
    // bodies before exercising the same requests on the scoped client account.
    let saved = strict::replay("clients-05", &fixture, &plan).unwrap();

    let twin = Server::start(false);
    assert_eq!(twin.orb(&["version"])["version"], "v0.2.0");
    let raw = twin.rest("/ping", Options::default());
    assert_eq!(raw.status, 200);
    assert_eq!(raw.body, saved[0]["body"]);
    assert_eq!(twin.orb(&["ping"]), raw.body);

    for i in [1, 2] {
        if i == 2 {
            twin.control(json!({"op":"advance","to":RETRY}));
        }
        let reply = twin.rest(
            "/ingest",
            Options {
                method: "POST",
                headers: &[("Idempotency-Key", "upload")],
                body: Some(plan[i].1["body"].clone()),
                ..Default::default()
            },
        );
        assert_eq!(reply.status, 200);
        assert_eq!(reply.headers["idempotency-key"], "upload");
        assert_eq!(
            reply
                .headers
                .get("idempotent-replayed")
                .map(|v| v.to_str().unwrap()),
            (i == 2).then_some("true")
        );
        assert_eq!(reply.body, saved[i]["body"]);
        assert_eq!(reply.body["validation_failed"], json!([]));
        let raw = twin.rest(
            "/events/search",
            Options {
                method: "POST",
                key: Some(READ),
                body: Some(args.clone()),
                ..Default::default()
            },
        );
        assert_eq!(raw.status, 200);
        let at = if i == 1 { strict::ANCHOR } else { RETRY };
        strict::compare("clients-05-rest", i + 1, at, &saved[3]["body"], &raw.body).unwrap();
    }

    let result = twin.orb(&[
        "events", "search", "--id", "row", "--from", FROM, "--to", TO,
    ]);
    let mcp = twin.call(READ, "search_events", args, 200);
    strict::compare("clients-05-mcp", 4, RETRY, &saved[3]["body"], &mcp).unwrap();
    // orb v0.2.0 returns the Go SDK's EventSearchResponseData. Its nullable
    // customer_id is a Go string, so only this field loses the JSON null.
    assert_eq!(mcp["data"][0].get("customer_id"), Some(&Value::Null));
    assert_eq!(result["data"][0]["customer_id"], "");
    let mut cli_expected = mcp;
    cli_expected["data"][0]["customer_id"] = json!("");
    strict::compare("clients-05-cli", 4, RETRY, &cli_expected, &result).unwrap();
    let events = result["data"].as_array().unwrap();
    assert_eq!(events.len(), 1);
    assert_eq!(events[0]["id"], "row");
    assert_eq!(events[0]["properties"]["units"], 7);
}
