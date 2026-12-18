//! SELLERS-01. Synthetic wire replies, including the twin's duplicate error.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "vcr/strict.rs"]
mod strict;

use serde_json::{Value, json};

#[test]
fn seller_replay_and_duplicate_leave_one_encoded_alias() {
    let tape: Value = serde_json::from_str(include_str!("parity/36/seller.json")).unwrap();
    let mut create = json!({"method":"POST","account":"synthetic","target":"/account/billing_entities",
        "headers":{"idempotency-key":"seller-36"},"body":{"name":"A","legal_name":"Alpha",
        "address":{"country":"DE"},"external_billing_entity_id":"s/1"}});
    let get = |suffix: &str| {
        json!({"method":"GET","account":"synthetic",
        "target":format!("/account/billing_entities/{suffix}"),"headers":{}})
    };
    let mut requests = vec![(0, create.clone()), (1, create.clone())];
    create["headers"] = json!({});
    requests.extend([
        (2, create),
        (2, get("{{seller}}")),
        (2, get("external_billing_entity_id/s%2F1")),
    ]);
    let replies = strict::replay("SELLERS-01", &tape, &requests).unwrap();
    assert_eq!(replies[1]["headers"]["idempotent-replayed"], "true");
    assert_eq!(replies[2]["status"], 400);
    for step in [1, 3, 4] {
        assert_eq!(replies[step]["body"], replies[0]["body"]);
    }
}
