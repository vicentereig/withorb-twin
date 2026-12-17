//! Optional pinned client checks. Core Cargo tests never require Python or Node.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;

use common::Options;
use control::Client;
use serde_json::{Value, json};
use std::{collections::BTreeSet, env, process::Command};

#[test]
#[ignore = "install the pinned Python SDK per sdk/README.md"]
fn python_customers() {
    check(
        Command::new(env::var_os("SDK_PYTHON").unwrap_or_else(|| "sdk/.venv/bin/python".into()))
            .args(["-I", "sdk/customers.py"]),
    );
}

#[test]
#[ignore = "install the pinned TypeScript SDK per sdk/README.md"]
fn typescript_customers() {
    check(Command::new("node").arg("sdk/customers.ts"));
}

fn check(command: &mut Command) {
    let c = Client::start(
        None,
        json!({"run":"sdk","mode":"test","account":"synthetic"}),
    );
    let t = &c.twin;
    let mut created = BTreeSet::new();
    for i in 0..21 {
        let row = t.call(
            "/customers",
            Options {
                method: "POST",
                body: Some(
                    json!({"name":format!("Customer {i}"),"email":format!("c{i}@example.invalid")}),
                ),
                ..Default::default()
            },
        );
        assert_eq!(row.status, 201);
        assert!(created.insert(row.body["id"].as_str().unwrap().to_owned()));
    }
    let raw = |path: &str| {
        let page = t.get(path);
        assert_eq!(page.status, 200);
        let ids = page.body["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].clone())
            .collect::<Vec<_>>();
        let metadata = &page.body["pagination_metadata"];
        json!({"ids":ids,"more":metadata["has_more"],"cursor":metadata["next_cursor"]})
    };
    let first = raw("/customers");
    let next = format!("/customers?cursor={}", first["cursor"].as_str().unwrap());
    let last = raw(&next);
    assert_eq!(first["more"], true);
    assert_eq!(first["ids"].as_array().unwrap().len(), 20);
    assert_eq!(last["ids"].as_array().unwrap().len(), 1);
    assert_eq!(last["more"], false);
    assert_eq!(last["cursor"], Value::Null);
    for page in [&first, &last] {
        for id in page["ids"].as_array().unwrap() {
            assert!(created.remove(id.as_str().unwrap()));
        }
    }
    assert!(created.is_empty());

    c.ok(json!({"op":"arrange","operation":"http","outcomes":["rejection"]}));
    let output = command
        .env_clear()
        .env("PATH", env::var_os("PATH").unwrap())
        .arg(t.startup["baseUrl"].as_str().unwrap())
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        actual["trace"],
        json!([
            ["/v1/customers", 429],
            ["/v1/customers", 200],
            [format!("/v1{next}"), 200]
        ])
    );
    assert_eq!(actual["pages"], json!([first, last]));
    assert_eq!(c.inspect()["outbox"].as_array().unwrap().len(), 21);
}
