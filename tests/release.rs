//! Offline release checks. No capture mode or externally supplied origin.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "vcr/mod.rs"]
mod vcr;

use serde_json::{Value, json};
use std::sync::LazyLock;
const START: &str = "2026-03-01T00:00:00Z";
static API: LazyLock<Value> = LazyLock::new(|| {
    orb_twin::fixture::load(Default::default()).expect("pinned fixture");
    serde_json::from_slice(&std::fs::read("sources/orb-openapi.json").unwrap()).unwrap()
});

#[derive(Debug, PartialEq)]
struct Difference {
    scenario: &'static str,
    step: usize,
    field: &'static str,
    at: String,
}
type Check<T> = Result<T, Difference>;
#[test]
fn replay() {
    vcr::verify().unwrap();
}
#[path = "webhooks/receiver.rs"]
mod receiver;
#[path = "release/scenarios.rs"]
mod scenarios;

#[path = "release/accounts.rs"]
mod accounts;
#[path = "release/billing.rs"]
mod billing;
#[path = "release/catalog.rs"]
mod catalog;
#[path = "release/deliveries.rs"]
mod deliveries;
#[path = "release/notifications.rs"]
mod notifications;
#[path = "release/storage.rs"]
mod storage;
#[path = "release/terms.rs"]
mod terms;
#[path = "release/tools_a.rs"]
mod tools_a;
#[path = "release/tools_b.rs"]
mod tools_b;

#[path = "release/audit.rs"]
mod audit;
#[allow(dead_code)]
#[path = "mcp/server.rs"]
mod tools;

use sha2::{Digest, Sha256};
fn step(op: &str, at: &str, data: &Value, kind: Option<&str>) -> Value {
    let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(data).unwrap()));
    json!({"operation":op,"at":at,"digest":digest,"claim":kind.map(|k|format!("{k} {op}"))})
}

#[test]
fn mcp_reads_back_a_customer_through_rest() {
    let server = tools::Server::start(false);
    server.control(json!({"op":"checkpoint","label":"clean"}));
    let first = customer_round_trip(&server);
    server.control(json!({"op":"restore","label":"clean"}));
    audit::compare("tools", &first, &customer_round_trip(&server)).unwrap();
    audit::finish("tools", &first).unwrap();
}

fn customer_round_trip(server: &tools::Server) -> Vec<Value> {
    let list = server.rpc(common::KEY, "tools/list", json!({}));
    let catalog = list.body["result"]["tools"].as_array().unwrap();
    let mut names = catalog
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    names.sort_unstable();
    let mut expected = include_str!("../spec/mcp.tsv")
        .lines()
        .skip(1)
        .map(|row| row.split('\t').next().unwrap())
        .collect::<Vec<_>>();
    expected.sort_unstable();
    assert_eq!(names, expected);
    let mut trace = vec![step("catalog", START, &json!(names), None)];
    let mut call = |op, args, status| {
        let result = server.call(common::KEY, op, args, status);
        trace.push(step(op, START, &result, Some("MCP")));
        result
    };
    assert_eq!(call("ping", json!({}), 200)["response"], "pong");
    let customer = call(
        "create_customer",
        json!({"name":"Synthetic","email":"a@example.invalid"}),
        201,
    );
    let fetched = call("fetch_customer", json!({"customer_id":customer["id"]}), 200);
    let rest = server.rest(
        &format!("/customers/{}", customer["id"].as_str().unwrap()),
        common::Options::default(),
    );
    assert_eq!(rest.status, 200);
    assert!(customer == fetched && customer == rest.body);
    trace
}
