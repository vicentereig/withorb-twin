//! LEDGER-01 and LEDGER-02. Hand-authored synthetic USD ledger, no network providers.
//! Sequence numbers, actor shape, timestamps and error wording are local observations.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "vcr/strict.rs"]
mod strict;

use serde_json::{Value, json};

fn requests() -> Vec<(i64, Value)> {
    let get =
        |target: &str| json!({"method":"GET","account":"synthetic","target":target,"headers":{}});
    let write = |body: Value, headers: Value| {
        json!({"method":"POST","account":"synthetic","headers":headers,"body":body,
            "target":"/customers/external_customer_id/shared/credits/ledger_entry"})
    };
    let grant = |amount: i32| {
        write(
            json!({"entry_type":"increment","currency":"USD","amount":amount}),
            json!({}),
        )
    };
    let spend = write(
        json!({"entry_type":"decrement","currency":"USD","amount":5}),
        json!({"idempotency-key":"split-usd"}),
    );
    let amend = |amount: i32| {
        write(
            json!({"entry_type":"amendment","currency":"USD","block_id":"{{second}}","amount":amount}),
            json!({}),
        )
    };
    let ledger = get("/customers/{{customer}}/credits/ledger?currency=USD&limit=1000");
    let summary = get("/customers/{{customer}}/credits/balance?currency=USD");
    vec![
        (
            0,
            json!({"method":"POST","account":"synthetic","target":"/customers","headers":{},
            "body":{"name":"Synthetic","email":"a@example.invalid","currency":"USD","external_customer_id":"shared"}}),
        ),
        (
            0,
            get("/customers/{{customer}}/credits/ledger?currency=USD"),
        ),
        (0, grant(2)),
        (1, grant(6)),
        (1, get("/customers/{{customer}}/credits?currency=USD")),
        (1, summary.clone()),
        (2, spend.clone()),
        (3, spend),
        (
            3,
            get("/customers/{{customer}}/credits/ledger?currency=USD&entry_type=decrement"),
        ),
        (4, amend(1)),
        (4, ledger.clone()),
        (5, amend(3)),
        (5, ledger),
        (5, summary),
    ]
}

#[test]
fn usd_split_replay_and_rejected_restoration() {
    let tape = serde_json::from_str(include_str!("parity/47/usd.json")).unwrap();
    let replies = strict::replay("LEDGER-01-02", &tape, &requests()).unwrap();
    assert_eq!(replies[1]["body"]["data"], json!([]));
    let blocks = &replies[4]["body"]["data"];
    assert_eq!(blocks[0]["id"], replies[3]["body"]["credit_block"]["id"]);
    assert_eq!(blocks[1]["id"], replies[2]["body"]["credit_block"]["id"]);
    assert_eq!(replies[5]["body"]["balance"], 8);
    assert_eq!(replies[6]["body"], replies[7]["body"]);
    assert_eq!(replies[7]["headers"]["idempotent-replayed"], "true");
    let debits = replies[8]["body"]["data"].as_array().unwrap();
    assert_eq!(debits.len(), 2);
    assert_eq!(debits[1]["amount"], 2);
    assert_eq!(debits[0]["amount"], 3);
    assert_eq!(debits[0], replies[6]["body"]);
    assert_eq!(replies[9]["body"]["ending_balance"], 4);
    assert_eq!(replies[11]["status"], 400);
    assert_eq!(replies[10]["body"], replies[12]["body"]);
    assert_eq!(replies[13]["body"]["balance"], 4);
}
