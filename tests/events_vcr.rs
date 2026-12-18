//! Synthetic EVENTS-02/03/06. The precise 400 envelope, all-or-nothing
//! validation, empty properties on search and search ordering are twin policy.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "vcr/strict.rs"]
mod strict;

use serde_json::{Value, json};

#[test]
fn rejected_batch_repair_and_replay_preserve_the_two_original_reports() {
    let tape = serde_json::from_str(include_str!("parity/37/repair.json")).unwrap();
    let mut row = json!({"event_name":"calls","external_customer_id":"a",
        "timestamp":"2026-02-28T23:30:00Z","idempotency_key":"E2"});
    let mut first = row.clone();
    first["idempotency_key"] = json!("E1");
    first["properties"] = json!({"units":4,"region":"004","paid":true});
    let upload = |row: &Value| {
        json!({"method":"POST","account":"synthetic","target":"/ingest",
            "headers":{"idempotency-key":"repair"},"body":{"events":[first,row]}})
    };
    let search = json!({"method":"POST","account":"synthetic","target":"/events/search",
        "headers":{},"body":{"event_ids":["E1","E2"]}});
    let volume = json!({"method":"GET","account":"synthetic","headers":{},
        "target":"/events/volume?timeframe_start=2026-02-28T23:15:00Z&timeframe_end=2026-03-01T00:00:00Z"});
    let missing = upload(&row);
    row["properties"] = json!({"units":null});
    let null_unit = upload(&row);
    row["properties"] = json!({});
    let repaired = upload(&row);
    row["properties"] = json!({"units":10});
    let changed = upload(&row);
    let requests = [
        (0, search.clone()),
        (0, missing),
        (0, search.clone()),
        (1, null_unit),
        (1, search.clone()),
        (1, volume.clone()),
        (2, repaired.clone()),
        (2, search.clone()),
        (3, repaired),
        (3, search.clone()),
        (4, changed),
        (4, search),
        (4, volume),
    ];
    strict::replay("EVENTS-02-repair", &tape, &requests).unwrap();
}
