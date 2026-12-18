//! Compare SDK transport bodies, typed pages and MCP with independent REST reads.
use crate::{
    common::Options,
    server::{READ, Server},
    strict::{ANCHOR, compare},
};
use serde_json::{Value, json};
use std::{collections::BTreeSet, env, process::Command};

pub fn python() -> Command {
    let mut command =
        Command::new(env::var_os("SDK_PYTHON").unwrap_or_else(|| "sdk/.venv/bin/python".into()));
    command.args(["-I", "sdk/customers.py"]);
    command
}

pub fn typescript() -> Command {
    let mut command = Command::new("node");
    command.arg("sdk/customers.ts");
    command
}

fn typed_page(page: &Value) -> Value {
    let ids = page["data"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| &row["id"])
        .collect::<Vec<_>>();
    let metadata = &page["pagination_metadata"];
    json!({"ids":ids,"more":metadata["has_more"],"cursor":metadata["next_cursor"]})
}

pub fn check(s: &Server, clients: &mut [Command]) -> Value {
    let mut created = BTreeSet::new();
    for i in 0..21 {
        let row = s.create(&format!("Customer {i}"));
        assert_eq!(row["created_at"], "2026-03-01T00:00:00Z");
        assert!(created.insert(row["id"].as_str().unwrap().to_owned()));
    }
    let events = s.events();
    assert_eq!(events.as_array().unwrap().len(), 21);
    for event in events.as_array().unwrap() {
        assert_eq!(event["payload"]["type"], "customer.created");
    }
    let emitted = events
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["payload"]["customer"]["id"].as_str().unwrap().to_owned())
        .collect::<BTreeSet<_>>();
    assert_eq!(emitted, created);

    let raw = |path: &str| {
        let page = s.rest(path, Options::default());
        assert_eq!(page.status, 200);
        page.body
    };
    let first = raw("/customers");
    let cursor = first["pagination_metadata"]["next_cursor"]
        .as_str()
        .unwrap();
    let next = format!("/customers?cursor={cursor}");
    let last = raw(&next);
    assert_eq!(first["pagination_metadata"]["has_more"], true);
    assert_eq!(first["data"].as_array().unwrap().len(), 20);
    assert_eq!(last["data"].as_array().unwrap().len(), 1);
    assert_eq!(
        last["pagination_metadata"],
        json!({"has_more":false,"next_cursor":null})
    );
    let pages = json!([typed_page(&first), typed_page(&last)]);
    let ordered = created.into_iter().rev().collect::<Vec<_>>();
    assert_eq!(pages[0]["ids"], json!(ordered[..20]));
    assert_eq!(pages[1]["ids"], json!(ordered[20..]));
    assert_eq!(s.call(READ, "list_customers", json!({}), 200), first);
    assert_eq!(
        s.call(READ, "list_customers", json!({"cursor":cursor}), 200),
        last
    );

    // Keep the rejection private and exercise each SDK's own retry handler.
    s.control(json!({"op":"arrange","operation":"http","outcomes":["rejection"]}));
    let rejected = s.rest("/customers", Options::default());
    assert_eq!(rejected.status, 429);
    assert_eq!(rejected.body["status"], 429);
    assert_eq!(
        rejected.body["type"],
        "https://docs.withorb.com/reference/error-responses#429-too-many-requests"
    );
    let expected = json!({
        "trace":[["/v1/customers",429],["/v1/customers",200],[format!("/v1{next}"),200]],
        "bodies":[rejected.body,first,last],
        "pages":pages
    });
    for (i, command) in clients.iter_mut().enumerate() {
        s.control(json!({"op":"arrange","operation":"http","outcomes":["rejection"]}));
        let output = command
            .env_clear()
            .env("PATH", env::var_os("PATH").unwrap())
            .arg(s.base_url())
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        let actual: Value = serde_json::from_slice(&output.stdout).unwrap();
        compare("clients-07", i + 1, ANCHOR, &expected, &actual).unwrap();
        assert_eq!(s.events(), events);
    }
    assert_eq!(raw("/customers"), first);
    assert_eq!(raw(&next), last);
    pages
}
