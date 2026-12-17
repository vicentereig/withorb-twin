use super::*;

fn settings(first: Outcome) -> Value {
    json!({"providers":{"adapters":{"outcomes":{"stripe_invoice":{
        "external_invoice":[first, "accepted"]
    }}}}})
}

fn cancellation(first: Outcome) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("cancellation.sqlite");
    let s = Server::configured(Some(&db), settings(first));
    let customer = stripe(&s);
    let owner = format!("/customers/{}", id(&customer));
    let item = s.post("/items", json!({"name":"Seats"}));
    map(&s, id(&item), "stripe");
    let plan = s.post(
        "/plans",
        json!({"name":"March","currency":"USD","prices":[{"price":{
            "name":"Seats","item_id":id(&item),"cadence":"monthly","model_type":"unit",
            "unit_config":{"unit_amount":"31"},"fixed_price_quantity":1,"billed_in_advance":true
        }}]}),
    );
    let sub = s.post(
        "/subscriptions",
        json!({"customer_id":id(&customer),"plan_id":id(&plan),
            "auto_issuance":true,"auto_collection":true,"net_terms":0}),
    );
    drain(&s);
    let doc = &s.get("/invoices")["data"][0];
    let path = format!("/invoices/{}", id(doc));
    let key = operation(&s, Kind::ExternalInvoice, id(doc));
    let before = read(&s);
    assert_eq!(before.jobs[&key].attempts[0].outcome, first);
    assert_eq!(before.record(&key).is_some(), first != Outcome::Rejected);
    assert_eq!(doc["amount_due"], "31.00");

    let url = format!("/subscriptions/{}", id(&sub));
    let mut cancel = json!({"cancel_option":"requested_date","cancellation_date":"2026-03-11",
        "allow_invoice_credit_or_void":false});
    s.call("POST", &format!("{url}/cancel"), cancel.clone(), &[], 400);
    assert!(s.get(&url)["end_date"].is_null());
    cancel["allow_invoice_credit_or_void"] = json!(true);
    s.call("POST", &format!("{url}/cancel"), cancel, &[], 200);
    drop(s);

    let s = Server::configured(Some(&db), settings(first));
    s.control(json!({"op":"advance","to":"2026-03-10T23:59:59Z"}));
    assert_eq!(s.get(&path), *doc);
    s.control(json!({"op":"advance","to":"2026-03-11T00:00:00Z"}));
    assert_eq!(s.get(&url)["status"], "ended");
    let corrected = s.get(&path);
    assert_eq!(corrected["status"], doc["status"]);
    assert_eq!(corrected["credit_notes"].as_array().unwrap().len(), 1);
    let note = &corrected["credit_notes"][0];
    assert_eq!(note["total"], "21.00");
    let cash = format!("{owner}/balance_transactions");
    let entries = s.get(&cash);
    if first == Outcome::Rejected {
        assert_eq!(note["type"], "adjustment");
        assert_eq!(corrected["amount_due"], "10.00");
        assert_eq!(s.get(&owner)["balance"], "0.00");
        assert_eq!(entries["data"], json!([]));
    } else {
        assert_eq!(note["type"], "refund");
        let mut frozen = doc.clone();
        frozen["credit_notes"] = corrected["credit_notes"].clone();
        assert_eq!(corrected, frozen);
        assert_eq!(s.get(&owner)["balance"], "21.00");
        assert_eq!(entries["data"].as_array().unwrap().len(), 1);
        let row = &entries["data"][0];
        assert_eq!(row["credit_note"]["id"], note["id"]);
        assert_eq!(row["invoice"]["id"], doc["id"]);
        assert_eq!(row["amount"], "21.00");
        assert_eq!(row["action"], "credit_note_applied");
    }

    if first != Outcome::Accepted {
        action(&s, json!({"kind":"retry","operation":key}));
        drain(&s);
    }
    s.control(json!({"op":"advance","to":"2026-03-12T00:00:00Z"}));
    let after = read(&s);
    assert_eq!(after.records.len(), 1);
    assert!(after.jobs[&key].acknowledged);
    let remote = after.record(&key).unwrap();
    if let Some(original) = before.record(&key) {
        assert_eq!(remote.id, original.id);
        assert_eq!(remote.request, original.request);
    }
    if first == Outcome::LostAck {
        assert_eq!(after.jobs[&key].attempts[1].outcome, Outcome::Reconciled);
    }
    let synced = s.get(&path);
    assert_eq!(synced["status"], "synced");
    assert_eq!(synced["amount_due"], remote.request["amount_due"]);
    assert_eq!(synced["amount_due"], corrected["amount_due"]);
    assert_eq!(synced["payment_attempts"], json!([]));
    assert_eq!(synced["credit_notes"], corrected["credit_notes"]);
    assert_eq!(s.get(&cash), entries);
    assert_eq!(events(&s, "credit_note.issued").len(), 1);
    assert_eq!(events(&s, "invoice.sync_succeeded").len(), 1);
}

#[test]
fn synced_advance_refunds_unused_days_at_cancellation() {
    cancellation(Outcome::Accepted);
}

#[test]
fn lost_ack_refunds_unused_days_before_retry() {
    cancellation(Outcome::LostAck);
}

#[test]
fn rejected_advance_adjusts_receivable_before_retry() {
    cancellation(Outcome::Rejected);
}

#[test]
fn closing_cap_refunds_an_accepted_partial_while_acknowledgment_is_missing() {
    let s = Server::configured(None, settings(Outcome::LostAck));
    let customer = stripe(&s);
    let item = s.post("/items", json!({"name":"Calls"}));
    map(&s, id(&item), "stripe");
    let metric = s.post(
        "/metrics",
        json!({"name":"Calls","item_id":id(&item),"description":null,
            "sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
    );
    let plan = s.post(
        "/plans",
        json!({"name":"Capped","currency":"USD","prices":[{"price":{
            "name":"Calls","item_id":id(&item),"billable_metric_id":id(&metric),
            "cadence":"monthly","model_type":"unit","unit_config":{"unit_amount":"1"}
        }}],"adjustments":[{"adjustment":{"adjustment_type":"maximum",
            "maximum_amount":"7.50","currency":"USD","applies_to_all":true}}]}),
    );
    s.post(
        "/subscriptions",
        json!({"customer_id":id(&customer),"plan_id":id(&plan),"invoicing_threshold":"10"}),
    );
    let report = s.call(
        "POST",
        "/ingest",
        json!({"events":[{"event_name":"calls","timestamp":"2026-03-01T00:00:00Z",
            "customer_id":id(&customer),"idempotency_key":"first","properties":{"units":10}}]}),
        &[],
        200,
    );
    assert_eq!(report.body["validation_failed"], json!([]));
    drain(&s);
    let partial = &s.get("/invoices")["data"][0];
    assert_eq!(partial["invoice_source"], "partial");
    let key = operation(&s, Kind::ExternalInvoice, id(partial));
    let before = read(&s);
    assert_eq!(before.jobs[&key].attempts[0].outcome, Outcome::LostAck);
    let remote = before.record(&key).unwrap();
    assert_eq!(remote.request["amount_due"], "10.00");

    s.control(json!({"op":"advance","to":"2026-04-01T12:00:01Z"}));
    let path = format!("/invoices/{}", id(partial));
    let corrected = s.get(&path);
    assert_eq!(corrected["status"], "issued");
    assert_eq!(corrected["amount_due"], "10.00");
    assert_eq!(corrected["credit_notes"][0]["type"], "refund");
    assert_eq!(corrected["credit_notes"][0]["total"], "2.50");
    action(&s, json!({"kind":"retry","operation":key}));
    drain(&s);
    assert_eq!(s.get(&path)["status"], "synced");
    assert_eq!(
        s.get(&format!("/customers/{}", id(&customer)))["balance"],
        "2.50"
    );
    assert_eq!(events(&s, "credit_note.issued").len(), 1);
    let after = read(&s);
    assert_eq!(after.records.len(), 1);
    assert_eq!(after.record(&key).unwrap().id, remote.id);
    assert_eq!(after.record(&key).unwrap().request, remote.request);
}
