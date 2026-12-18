//! CUSTOMERS-02. Synthetic, offline transcript. Error text and defaults are local.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "vcr/strict.rs"]
mod strict;

use serde_json::{Value, json};

fn requests() -> Vec<(i64, Value)> {
    let post = |name: &str| {
        json!({"method":"POST","account":"synthetic","target":"/customers",
        "headers":{"idempotency-key":"ada-create"},"body":{"name":name,
        "email":"a@example.invalid","external_customer_id":"a/b%2F+?"}})
    };
    let get =
        |target: &str| json!({"method":"GET","account":"synthetic","target":target,"headers":{}});
    vec![
        (0, post("Ada")),
        (0, get("/customers/external_customer_id/a%2Fb%252F%2B%3F")),
        (1, post("Grace")),
        (1, get("/customers")),
        (2, post("Ada")),
        (2, get("/customers/{{customer}}")),
        (2, get("/customers")),
    ]
}

#[test]
fn keyed_alias_conflict_and_replay_leave_one_original_customer() {
    let tape = serde_json::from_str(include_str!("parity/35/alias.json")).unwrap();
    let replies = strict::replay("CUSTOMERS-02", &tape, &requests()).unwrap();
    let original = &replies[0]["body"];
    assert_eq!(original["external_customer_id"], "a/b%2F+?");
    assert_eq!(original, &replies[1]["body"]);
    assert_eq!(replies[2]["status"], 409);
    assert_eq!(replies[4]["headers"]["idempotent-replayed"], "true");
    assert_eq!(original, &replies[4]["body"]);
    assert_eq!(original, &replies[5]["body"]);
    for page in [&replies[3], &replies[6]] {
        assert_eq!(page["body"]["data"], json!([original]));
    }
}
