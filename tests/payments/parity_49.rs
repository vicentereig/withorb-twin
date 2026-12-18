//! Synthetic PAYMENTS-05. The pinned mark_paid and receipt operations require
//! issued/synced and paid with an existing receipt, respectively. Error text,
//! UTC midnight, document handles and replay timing are local expectations.
use super::*;

fn settlement_plan() -> Vec<(i64, Value)> {
    let get =
        json!({"method":"GET","account":"synthetic","target":"/invoices/{{invoice}}","headers":{}});
    let receipt = json!({"method":"POST","account":"synthetic","target":"/invoices/{{invoice}}/regenerate_receipt_pdf","headers":{}});
    let mut settle = json!({"method":"POST","account":"synthetic","target":"/invoices/{{invoice}}/mark_paid",
        "headers":{"idempotency-key":"bank-49"},"body":{"payment_received_date":"2026-03-02","external_id":"bank"}});
    let later = 3 * 86400;
    let mut requests = vec![
        (
            0,
            json!({"method":"POST","account":"synthetic","target":"/customers","headers":{},
            "body":{"name":"Synthetic","email":"a@example.invalid","currency":"USD","external_customer_id":"a"}}),
        ),
        (
            0,
            json!({"method":"POST","account":"synthetic","target":"/items","headers":{},"body":{"name":"Service"}}),
        ),
        (
            0,
            json!({"method":"POST","account":"synthetic","target":"/invoices","headers":{},
            "body":{"external_customer_id":"a","currency":"USD","invoice_date":"2026-03-01",
            "will_auto_issue":true,"net_terms":0,"auto_collection":false,"line_items":[{
                "item_id":"{{item}}","name":"Service","start_date":"2026-03-01","end_date":"2026-04-01",
                "quantity":1,"model_type":"unit","unit_config":{"unit_amount":"50.01"}}]}}),
        ),
        (0, get.clone()),
        (0, receipt.clone()),
        (0, get.clone()),
        (later, settle.clone()),
        (later, get.clone()),
        (later + 1, settle.clone()),
        (later + 1, get.clone()),
    ];
    settle["headers"] = json!({});
    requests.extend([
        (later + 2, settle),
        (later + 2, get.clone()),
        (later + 3, receipt),
        (later + 3, get),
    ]);
    requests
}

#[test]
fn issued_external_settlement_replay_and_receipt() {
    let tape: Value = serde_json::from_str(include_str!("../parity/49/settlement.json")).unwrap();
    let replies = strict::replay("PAYMENTS-05", &tape, &settlement_plan()).unwrap();
    let issued = &replies[2]["body"];
    assert_eq!(issued["status"], "issued");
    assert_eq!(issued["amount_due"], "50.01");
    assert_eq!(issued["currency"], "USD");
    assert_eq!(replies[3]["body"], *issued);
    assert_eq!(replies[4]["status"], 400);
    assert_eq!(replies[5]["body"], *issued);
    let paid = &replies[6]["body"];
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["payment_received_at"], "2026-03-02T00:00:00Z");
    assert_eq!(paid["paid_at"], "2026-03-04T00:00:00Z");
    assert_eq!(paid["payment_attempts"], json!([]));
    assert_eq!(replies[8]["headers"]["idempotent-replayed"], "true");
    assert_eq!(replies[10]["status"], 400);
    assert_eq!(replies[12]["status"], 200);
    for index in [7, 8, 9, 11, 12, 13] {
        assert_eq!(replies[index]["body"], *paid);
    }
}

// PAYMENTS-01. Use a synced, chargeable customer so a missing address is
// the only thing blocking automatic collection. Rates and retry timing are local.
#[test]
fn billing_fallback_blocks_collection_until_repaired() {
    let mut settings = config(json!(["succeeded"]));
    settings["providers"]["tax"] = tax()["providers"]["tax"].clone();
    let s = Server::configured(None, settings);
    let c = stripe(&s);
    let p = path(&invoice(&s, "500", true));
    let draft = s.get(&p);
    assert_eq!(draft["status"], "draft");
    assert!(draft["issue_failed_at"].is_string());
    assert_eq!(draft["payment_attempts"], json!([]));
    assert_eq!(dispatches(&s, Kind::Charge), 0);
    assert_eq!(dispatches(&s, Kind::TaxReport), 0);
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"}}),
    );
    let paid = s.get(&p);
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["line_items"][0]["tax_amounts"][0]["amount"], "50.00");
    assert_eq!(paid["payment_attempts"][0]["amount"], "550.00");
    assert_eq!(
        private(&s, &format!("payments.tax.{}", id(&paid)))["address"]["postal_code"],
        "90001"
    );
    assert_eq!(dispatches(&s, Kind::TaxReport), 1);
    assert_eq!(dispatches(&s, Kind::Charge), 1);
}
