//! INVOICES-01. Synthetic loopback cassette. Exact errors, IDs and defaults are local.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "vcr/strict.rs"]
mod strict;
use serde_json::{Value, json};

fn requests() -> Vec<(i64, Value)> {
    let post = |target: &str, body: Value| json!({"method":"POST","account":"synthetic","target":target,"headers":{},"body":body});
    let get =
        |target: &str| json!({"method":"GET","account":"synthetic","target":target,"headers":{}});
    let customer = post(
        "/customers",
        json!({"name":"Ada","email":"a@example.invalid","timezone":"UTC","currency":"USD","auto_collection":false}),
    );
    let item = post("/items", json!({"name":"Seats"}));
    let mut create = post(
        "/invoices",
        json!({"customer_id":"{{customer}}","currency":"USD","invoice_date":"2026-03-01","net_terms":30,
        "line_items":[{"item_id":"{{item}}","name":"Seats","quantity":2,"start_date":"2026-03-01","end_date":"2026-04-01","model_type":"unit","unit_config":{"unit_amount":"6"}}]}),
    );
    let mut invalid = create.clone();
    invalid["body"]["due_date"] = json!("2026-04-01");
    create["headers"] = json!({"idempotency-key":"seats-march"});
    let invoice = get("/invoices/{{invoice}}");
    let list = get("/invoices?status=draft");
    vec![
        (0, customer),
        (0, item),
        (0, create.clone()),
        (0, invoice.clone()),
        (1, invalid),
        (1, invoice.clone()),
        (1, list.clone()),
        (2, create),
        (2, invoice),
        (2, list),
    ]
}

#[test]
fn keyed_draft_and_conflicting_terms_leave_one_invoice() {
    let tape = serde_json::from_str(include_str!("parity/48/draft.json")).unwrap();
    let replies = strict::replay("INVOICES-01", &tape, &requests()).unwrap();
    let draft = &replies[2]["body"];
    assert_eq!(replies[2]["status"], 201);
    assert_eq!(draft["customer"]["id"], replies[0]["body"]["id"]);
    assert_eq!(draft["status"], "draft");
    assert_eq!(draft["currency"], "USD");
    assert_eq!(draft["total"], "12.00");
    assert_eq!(draft.get("due_date"), Some(&Value::Null));
    assert_eq!(draft["auto_collection"]["enabled"], false);
    assert_eq!(replies[4]["status"], 400);
    assert_eq!(replies[7]["headers"]["idempotent-replayed"], "true");
    for i in [3, 5, 7, 8] {
        assert_eq!(&replies[i]["body"], draft);
    }
    for i in [6, 9] {
        assert_eq!(replies[i]["body"]["data"], json!([draft]));
        assert_eq!(replies[i]["body"]["pagination_metadata"]["has_more"], false);
    }
}
