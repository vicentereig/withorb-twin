//! PROVIDERS-02. Synthetic loopback recording. The missing product rule is
//! documented. Error text, draft rollback and synchronous timing are local.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "vcr/strict.rs"]
mod strict;
use serde_json::{Value, json};

#[test]
fn unmapped_issue_releases_key_and_repair_replays() {
    let tape: Value = serde_json::from_str(include_str!("parity/52/issue.json")).unwrap();
    let issue = json!({"method":"POST","account":"synthetic","target":"/invoices/{{invoice}}/issue",
        "headers":{"idempotency-key":"repair-52"},"body":{"synchronous":true}});
    let read =
        json!({"method":"GET","account":"synthetic","target":"/invoices/{{invoice}}","headers":{}});
    let requests = [
        json!({"method":"POST","account":"synthetic","target":"/customers","headers":{},
            "body":{"name":"Synthetic","email":"a@example.invalid","payment_provider":"stripe_invoice","payment_provider_id":"cus_synthetic"}}),
        json!({"method":"POST","account":"synthetic","target":"/items","headers":{},"body":{"name":"Seats"}}),
        json!({"method":"POST","account":"synthetic","target":"/invoices","headers":{},
            "body":{"customer_id":"{{customer}}","currency":"USD","invoice_date":"2026-03-01",
            "net_terms":1,"will_auto_issue":false,"discount":{"discount_type":"percentage","percentage_discount":0.25},
            "line_items":[{"item_id":"{{item}}","name":"Seats","quantity":1,"start_date":"2026-03-01","end_date":"2026-04-01",
            "model_type":"unit","unit_config":{"unit_amount":"4.00"}}]}}),
        issue.clone(),
        read.clone(),
        json!({"method":"PUT","account":"synthetic","target":"/items/{{item}}","headers":{},
            "body":{"external_connections":[{"external_connection_name":"stripe","external_entity_id":"sku"}]}}),
        issue.clone(),
        issue,
        read,
    ].map(|req| (0, req));
    let replies = strict::replay("PROVIDERS-02", &tape, &requests).unwrap();
    assert_eq!(replies[3]["status"], 400);
    assert_eq!(replies[4]["body"], replies[2]["body"]);
    assert_eq!(replies[4]["body"]["status"], "draft");
    assert_eq!(replies[6]["status"], 200);
    assert!(replies[6]["headers"].get("idempotent-replayed").is_none());
    assert_eq!(replies[7]["headers"]["idempotent-replayed"], "true");
    let synced = &replies[8]["body"];
    assert_eq!(synced, &replies[6]["body"]);
    assert_eq!(synced, &replies[7]["body"]);
    assert_eq!(synced["status"], "synced");
    assert_eq!(synced["currency"], "USD");
    assert_eq!(synced["amount_due"], "3.00");
    assert_eq!(synced["paid_at"], Value::Null);
    assert_eq!(synced["payment_attempts"], json!([]));
}
