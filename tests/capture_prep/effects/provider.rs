use super::*;

#[test]
fn payer_provider() {
    Probe::replay(
        "payer-provider",
        include_str!("payer-provider.json"),
        exercise,
    );
}

fn exercise(p: &mut Probe) {
    let sellers = p.setup("GET", "/account/billing_entities", Value::Null, 200);
    assert_eq!(sellers["data"].as_array().unwrap().len(), 1);
    let seller = &sellers["data"][0];
    assert!(seller["is_default"] == true);
    p.ids.bind("@seller", &seller["id"]);
    p.ids.bind(
        "@payment_gateway_connection_id",
        &seller["default_payment_gateway_connection_id"],
    );
    p.ids.bind("@legacy", &json!("synthetic_legacy"));
    p.ids
        .bind("@provider_customer_id", &json!("synthetic_mapped"));
    // A prior legacy link keeps the explicit opt-out through the first mapping.
    p.customer(
        json!({"billing_entity_id":seller["id"],"payment_provider":"stripe_charge",
        "payment_provider_id":p.ids.0["@legacy"]}),
    );
    let item = p.setup("POST", "/items", json!({"name":"Seats"}), 201);
    let body = json!({
        "customer_id":p.ids.0["@customer_id"],"billing_entity_id":seller["id"],
        "currency":"USD","invoice_date":"2026-03-01","net_terms":30,
        "line_items":[{"item_id":item["id"],"name":"Seats","quantity":2,"start_date":"2026-03-01",
        "end_date":"2026-04-01","model_type":"unit","unit_config":{"unit_amount":"6"}}]
    });
    let draft = p.setup("POST", "/invoices", body, 201);
    p.ids.bind("@invoice_id", &draft["id"]);
    p.setup(
        "POST",
        &format!("/invoices/{}/issue", p.ids.0["@invoice_id"]),
        Value::Null,
        200,
    );

    for name in ["customer", "invoice", "gateway", "mappings"] {
        p.step(name);
    }
    let mapping = p.retry("map");
    p.step("mappings");
    p.step("customer");
    // Extra read at the successful write boundary, before the rejected edit.
    let invoice = &p.rows[1];
    p.check(
        p.index - 1,
        0,
        &invoice["reply"],
        &p.send(&invoice["request"]),
    );
    for name in ["demote", "mappings", "customer", "invoice"] {
        p.step(name);
    }
    assert!(p.step("unmap") == mapping);
    for name in ["mappings", "customer", "invoice"] {
        p.step(name);
    }
}
