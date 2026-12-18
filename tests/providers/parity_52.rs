//! Synthetic provider decisions and private records. The generic accounting
//! settings, resync links and CRM selection come from the pinned guides.
//! Virtual scheduling, replacement IDs and fault scripts are twin-only.
use super::*;
use providers::exports::{self, Export};

fn advance(s: &Server, to: &str) {
    s.control(json!({"op":"advance","to":to}));
}

fn bill(s: &Server, owner: &Value, item: &Value, amounts: &[&str]) -> Value {
    let lines: Vec<_> = amounts
        .iter()
        .enumerate()
        .map(|(i, amount)| {
            json!({"item_id":id(item),"name":format!("Seat {i}"),"quantity":1,
        "start_date":"2026-03-01","end_date":"2026-04-01","model_type":"unit",
        "unit_config":{"unit_amount":amount}})
        })
        .collect();
    let doc = s.post(
        "/invoices",
        json!({"customer_id":id(owner),"currency":"USD",
        "invoice_date":"2026-03-01","net_terms":1,"will_auto_issue":true,
        "auto_collection":false,"line_items":lines}),
    );
    assert_eq!(s.get(&format!("/invoices/{}", id(&doc))), doc);
    doc
}

#[test]
fn quickbooks_zero_filters_are_independent() {
    for skip in [true, false] {
        let s = Server::configured(
            None,
            json!({"providers":{"adapters":{"accounting":{
                "quickbooks":{"create_customers":true,"skip_zero":skip,"skip_zero_lines":!skip}
            }}}}),
        );
        let customer = s.get(&s.customer("qb"));
        let item = s.post("/items", json!({"name":"Seats"}));
        map(&s, id(&item), "quickbooks");
        let zero = bill(&s, &customer, &item, &["0"]);
        let mixed = bill(&s, &customer, &item, &["0", "0.01"]);
        assert_eq!(mixed["line_items"].as_array().unwrap().len(), 2);
        advance(&s, "2026-03-01T00:29:59.999999999Z");
        assert!(read(&s).jobs.is_empty());
        advance(&s, "2026-03-01T00:30:00Z");
        let q = read(&s);
        let invoices: Vec<_> = q
            .jobs
            .values()
            .filter(|j| j.kind == Kind::Invoice)
            .collect();
        assert_eq!(invoices.len(), if skip { 1 } else { 2 });
        assert_eq!(invoices.iter().any(|j| j.resource == id(&zero)), !skip);
        let job = invoices.iter().find(|j| j.resource == id(&mixed)).unwrap();
        let request = &q.record(&job.id).unwrap().request;
        assert_eq!(request["total"], "0.01");
        let lines = request["lines"].as_array().unwrap();
        assert_eq!(lines.len(), if skip { 2 } else { 1 });
        assert_eq!(lines.iter().any(|l| l["amount"] == "0.00"), skip);
        assert!(lines.iter().any(|l| l["amount"] == "0.01"));
    }
}

#[test]
fn minimums_and_customer_mapping_repair_on_the_next_sweep() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{"accounting":{"netsuite":{
            "minimum_issue":"2026-03-01T00:00:01Z","minimum_total":"6.00"
        }}}}}),
    );
    let path = s.customer("repair");
    let customer = s.get(&path);
    let item = s.post("/items", json!({"name":"Seats"}));
    map(&s, id(&item), "netsuite");
    let early = bill(&s, &customer, &item, &["6.00"]);
    assert_eq!(early["issued_at"], "2026-03-01T00:00:00Z");
    advance(&s, "2026-03-01T00:00:01Z");
    bill(&s, &customer, &item, &["5.99"]);
    let eligible = bill(&s, &customer, &item, &["6.00"]);
    assert_eq!(eligible["issued_at"], "2026-03-01T00:00:01Z");
    advance(&s, "2026-03-01T00:30:00Z");
    assert!(read(&s).jobs.is_empty());
    let cfg = json!({"excluded":false,"accounting_providers":[{"provider_type":"netsuite","external_provider_id":"existing"}]});
    s.call(
        "PUT",
        &path,
        json!({"accounting_sync_configuration":cfg}),
        &[],
        200,
    );
    assert_eq!(s.get(&path)["accounting_sync_configuration"], cfg);
    advance(&s, "2026-03-01T00:59:59Z");
    assert!(read(&s).jobs.is_empty());
    advance(&s, "2026-03-01T01:00:00Z");
    let q = read(&s);
    assert_eq!(q.jobs.len(), 1);
    let remote = q
        .record(&operation(&s, Kind::Invoice, id(&eligible)))
        .unwrap();
    assert_eq!(remote.request["provider_customer_id"], "existing");
    assert_eq!(remote.request["total"], "6.00");
}

fn statuses(s: &Server, operation: &str) -> Vec<Value> {
    let report = action(s, json!({"kind":"status"}));
    let job = report["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|j| id(j) == operation)
        .unwrap();
    job["attempts"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a["status"].clone())
        .collect()
}

#[test]
fn resync_relinks_payment_and_memo_only_after_parent_ack() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("resync.sqlite");
    let cfg = json!({"providers":{"adapters":{
        "accounting":{"quickbooks":{"create_customers":true}},
        "outcomes":{"quickbooks":{"customer":["rejected","accepted"],
            "invoice":["accepted","lost_ack","rejected"],"credit_note":["accepted","rejected","accepted"]}}
    }}});
    let s = Server::configured(Some(&db), cfg.clone());
    let customer = s.get(&s.customer("resync"));
    let item = s.post("/items", json!({"name":"Seats"}));
    map(&s, id(&item), "quickbooks");
    let doc = bill(&s, &customer, &item, &["6.00"]);
    let path = format!("/invoices/{}", id(&doc));
    let note = s.post(
        "/credit_notes",
        json!({"reason":"order_change","line_items":[
        {"invoice_line_item_id":doc["line_items"][0]["id"],"amount":"0.01"}]}),
    );
    assert_eq!(s.get(&path)["amount_due"], "5.99");
    let paid = s
        .call(
            "POST",
            &format!("{path}/mark_paid"),
            json!({"payment_received_date":"2026-02-28"}),
            &[],
            200,
        )
        .body;
    assert_eq!(s.get(&path), paid);
    advance(&s, "2026-03-01T00:30:00Z");
    let owner = operation(&s, Kind::Customer, id(&customer));
    let parent = operation(&s, Kind::Invoice, id(&doc));
    let memo = operation(&s, Kind::CreditNote, id(&note));
    let tx = operation(&s, Kind::Transaction, &format!("manual_{}", id(&doc)));
    assert!(read(&s).records.is_empty());
    assert_eq!(events(&s, "customer.accounting_sync_failed").len(), 1);
    assert_eq!(statuses(&s, &owner), ["failed"]);
    action(&s, json!({"kind":"retry","operation":owner}));
    assert_eq!(statuses(&s, &owner), ["retried"]);
    drain(&s);
    let original = read(&s);
    assert_eq!(original.records.len(), 4);
    let old = &original.record(&parent).unwrap().id;
    for key in [&memo, &tx] {
        assert_eq!(original.record(key).unwrap().request["parent_id"], *old);
    }
    action(&s, json!({"kind":"resync","operation":parent}));
    drain(&s);
    let waiting = read(&s);
    let new = &waiting.record(&parent).unwrap().id;
    assert_ne!(old, new);
    assert!(!waiting.jobs[&parent].acknowledged);
    for key in [&memo, &tx] {
        assert_eq!(waiting.record(key).unwrap().request["parent_id"], *old);
        assert_eq!(waiting.jobs[key].attempts.len(), 1);
    }
    drop(s);
    let s = Server::configured(Some(&db), cfg);
    action(&s, json!({"kind":"retry","operation":parent}));
    drain(&s);
    let failed = read(&s);
    assert_eq!(failed.record(&parent).unwrap().id, *new);
    assert_eq!(
        failed.jobs[&parent].attempts[2].outcome,
        Outcome::Reconciled
    );
    assert_eq!(failed.record(&tx).unwrap().request["parent_id"], *new);
    assert_eq!(failed.record(&memo).unwrap().request["parent_id"], *old);
    assert_eq!(events(&s, "credit_note.accounting_sync_failed").len(), 1);
    action(&s, json!({"kind":"retry","operation":memo}));
    drain(&s);
    advance(&s, "2026-03-01T01:00:00Z");
    action(&s, json!({"kind":"sweep"}));
    drain(&s);
    let q = read(&s);
    assert_eq!(q.records.len(), 4);
    assert_eq!(
        q.record(&owner).unwrap().id,
        original.record(&owner).unwrap().id
    );
    assert_eq!(q.record(&parent).unwrap().id, *new);
    for key in [&memo, &tx] {
        let linked = q.record(key).unwrap();
        assert_eq!(linked.request["parent_id"], *new);
        assert_eq!(
            linked.request["provider_customer_id"],
            q.record(&owner).unwrap().id
        );
    }
    assert_eq!(q.record(&tx).unwrap().request["amount"], "5.99");
    assert_eq!(
        q.record(&tx).unwrap().request["effective_date"],
        "2026-02-28T00:00:00Z"
    );
    assert_eq!(q.record(&memo).unwrap().request["total"], "0.01");
    assert_eq!(statuses(&s, &parent), ["resynced", "retried", "synced"]);
    assert_eq!(statuses(&s, &memo), ["resynced", "retried", "synced"]);
    assert_eq!(statuses(&s, &tx), ["resynced", "synced"]);
    assert_eq!(statuses(&s, &owner), ["retried", "synced"]);
    for name in ["invoice", "credit_note", "transaction"] {
        let messages = events(&s, &format!("{name}.accounting_sync_succeeded"));
        assert_eq!(messages.len(), 2);
        assert_ne!(
            messages[0]["accounting_sync_record"]["id"],
            messages[1]["accounting_sync_record"]["id"]
        );
        for message in messages {
            assert_eq!(message["accounting_sync_record"]["status"], "synced");
            assert_eq!(message["properties"]["connection_type"], "quickbooks");
        }
    }
    assert_eq!(s.get(&path), paid);
}

// Private fixture only. The CRM projection is independent of the public
// listing. Use the same change journal to compare a full and a daily run.
fn crm(s: &Server) -> Export {
    s.runtime()
        .transaction(|state| {
            let open = |state: &State| Export::open(state, "salesforce", &["OrbInvoice"], 1);
            let source = exports::salesforce_invoices(state)?;
            open(state)?.transfer(state, &source, 0, None)?;
            let export = open(state)?;
            assert_eq!(export.current()?, source);
            Ok(export)
        })
        .unwrap()
}

fn compare_crm(s: &Server, export: &Export, count: usize) {
    let current = export.current().unwrap();
    let rows = &current["OrbInvoice"];
    let list = s.get("/invoices");
    let mut compared = 0;
    for doc in list["data"].as_array().unwrap() {
        let Some(sid) = doc["subscription"]["id"].as_str() else {
            assert!(!rows.contains_key(id(doc)));
            continue;
        };
        let sub = s.get(&format!("/subscriptions/{sid}"));
        if sub["status"] != "active" {
            assert!(!rows.contains_key(id(doc)));
            continue;
        }
        let row = &rows[id(doc)];
        for field in [
            "id",
            "invoice_number",
            "currency",
            "created_at",
            "due_date",
            "issued_at",
            "status",
            "paid_at",
            "memo",
            "voided_at",
        ] {
            assert_eq!(row[field], doc[field], "{field}");
        }
        assert_eq!(row["customer_id"], doc["customer"]["id"]);
        assert_eq!(row["subscription_id"], sid);
        assert_eq!(row["plan_id"], sub["plan"]["id"]);
        assert!(row["total"].is_number());
        assert_eq!(row["total"].to_string(), doc["total"]);
        compared += 1;
    }
    assert_eq!(compared, count);
    assert_eq!(rows.len(), count);
}

#[test]
fn salesforce_full_and_daily_match_active_subscription_invoices() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{"export_capacity":1}}}),
    );
    let item = s.post("/items", json!({"name":"Seats"}));
    let plan = s.post(
        "/plans",
        json!({"name":"March","currency":"USD","prices":[{"price":{
            "name":"Recurring","item_id":id(&item),"cadence":"monthly","model_type":"unit",
            "unit_config":{"unit_amount":"31.31"},"fixed_price_quantity":1,"billed_in_advance":true
        }}]}),
    );
    let subscribe = |name: &str, issue: bool| {
        let owner = s.get(&s.customer(name));
        s.post(
            "/subscriptions",
            json!({"customer_id":id(&owner),"plan_id":id(&plan),
            "auto_issuance":issue,"auto_collection":false,"net_terms":1}),
        )
    };
    let first = subscribe("first", true);
    let doc = s.get("/invoices")["data"][0].clone();
    assert_eq!(doc["status"], "issued");
    assert_eq!(doc["total"], "31.31");
    let draft_owner = subscribe("draft", false);
    let drafts = s.get(&format!(
        "/invoices?status=draft&subscription_id={}",
        id(&draft_owner)
    ));
    let draft = &drafts["data"][0];
    assert_eq!(draft["status"], "draft");
    assert_eq!(draft["subscription"]["id"], draft_owner["id"]);
    bill(&s, &s.get(&s.customer("one_off")), &item, &["3.00"]);
    subscribe("steady", true);
    let full = crm(&s);
    compare_crm(&s, &full, 2);
    assert!(!full.current().unwrap()["OrbInvoice"].contains_key(id(draft)));
    assert_eq!(full.transfers[0].manifests["OrbInvoice"].rows, 2);
    advance(&s, "2026-03-02T00:00:00Z");
    let path = format!("/invoices/{}", id(&doc));
    let paid = s
        .call(
            "POST",
            &format!("{path}/mark_paid"),
            json!({"payment_received_date":"2026-03-01"}),
            &[],
            200,
        )
        .body;
    assert_eq!(s.get(&path), paid);
    subscribe("next", true);
    let daily = crm(&s);
    compare_crm(&s, &daily, 3);
    assert_eq!(daily.transfers[1].manifests["OrbInvoice"].rows, 2);
    assert_eq!(
        daily.current().unwrap()["OrbInvoice"][id(&doc)]["status"],
        "paid"
    );
    s.call("POST",&format!("/subscriptions/{}/cancel",id(&first)),
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-03","allow_invoice_credit_or_void":true}),&[],200);
    advance(&s, "2026-03-03T00:00:00Z");
    let ended = crm(&s);
    assert_eq!(
        s.get(&format!("/subscriptions/{}", id(&first)))["status"],
        "ended"
    );
    assert!(!ended.current().unwrap()["OrbInvoice"].contains_key(id(&doc)));
    compare_crm(&s, &ended, 2);
    assert_eq!(ended.transfers[2].manifests["OrbInvoice"].rows, 1);
    let repeat = crm(&s);
    assert_eq!(repeat.transfers[3].manifests["OrbInvoice"].rows, 0);
}

#[test]
fn netsuite_resync_includes_new_receipt_and_restarts_backoff() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{
            "accounting":{"netsuite":{"create_customers":true,"banks":{"USD":"bank"}}},
            "outcomes":{"netsuite":{"invoice":["accepted","unavailable","lost_ack","rejected"]}}
        }}}),
    );
    let customer = s.get(&s.customer("new_payment"));
    let item = s.post("/items", json!({"name":"Seats"}));
    map(&s, id(&item), "netsuite");
    let doc = bill(&s, &customer, &item, &["6.00"]);
    advance(&s, "2026-03-01T00:30:00Z");
    let parent = operation(&s, Kind::Invoice, id(&doc));
    let first = read(&s);
    let path = format!("/invoices/{}", id(&doc));
    let paid = s
        .call(
            "POST",
            &format!("{path}/mark_paid"),
            json!({"payment_received_date":"2026-02-28"}),
            &[],
            200,
        )
        .body;
    assert_eq!(s.get(&path), paid);
    action(&s, json!({"kind":"resync","operation":parent}));
    drain(&s);
    let tx = operation(&s, Kind::Transaction, &format!("manual_{}", id(&doc)));
    let unavailable = read(&s);
    assert_eq!(
        unavailable.record(&parent).unwrap().id,
        first.record(&parent).unwrap().id
    );
    assert!(unavailable.record(&tx).is_none());
    advance(&s, "2026-03-01T00:30:05Z");
    let lost = read(&s);
    assert_eq!(lost.jobs[&parent].attempts[2].outcome, Outcome::LostAck);
    assert_ne!(
        lost.record(&parent).unwrap().id,
        first.record(&parent).unwrap().id
    );
    assert!(lost.record(&tx).is_none());
    advance(&s, "2026-03-01T00:30:15Z");
    let after = read(&s);
    let remote = after.record(&parent).unwrap();
    assert_eq!(remote.id, lost.record(&parent).unwrap().id);
    assert_eq!(after.jobs[&parent].attempts[3].outcome, Outcome::Reconciled);
    assert_eq!(after.record(&tx).unwrap().request["parent_id"], remote.id);
    assert_eq!(
        after.record(&tx).unwrap().request["effective_date"],
        "2026-02-28T00:00:00Z"
    );
    advance(&s, "2026-03-01T01:00:00Z");
    assert_eq!(read(&s).jobs[&tx].attempts.len(), 1);
    assert_eq!(s.get(&path), paid);
}

#[test]
fn netsuite_operator_retry_after_exhaustion_reconciles_replacement_once() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{
            "accounting":{"netsuite":{"create_customers":true,"banks":{"USD":"bank"}}},
            "outcomes":{"netsuite":{"invoice":["accepted","unavailable","unavailable",
                "unavailable","unavailable","lost_ack","rejected"]}}
        }}}),
    );
    let customer = s.get(&s.customer("operator_retry"));
    let item = s.post("/items", json!({"name":"Seats"}));
    map(&s, id(&item), "netsuite");
    let doc = bill(&s, &customer, &item, &["6.00"]);
    let path = format!("/invoices/{}", id(&doc));
    let paid = s
        .call(
            "POST",
            &format!("{path}/mark_paid"),
            json!({"payment_received_date":"2026-02-28"}),
            &[],
            200,
        )
        .body;
    advance(&s, "2026-03-01T00:30:00Z");
    let parent = operation(&s, Kind::Invoice, id(&doc));
    let tx = operation(&s, Kind::Transaction, &format!("manual_{}", id(&doc)));
    let original = read(&s);
    let old = &original.record(&parent).unwrap().id;
    action(&s, json!({"kind":"resync","operation":parent}));
    advance(&s, "2026-03-01T00:31:00Z");
    let failed = read(&s);
    assert_eq!(failed.jobs[&parent].attempts.len(), 5);
    assert!(failed.jobs[&parent].due.is_none());
    assert_eq!(failed.record(&parent).unwrap().id, *old);
    assert_eq!(failed.record(&tx).unwrap().request["parent_id"], *old);
    assert_eq!(events(&s, "invoice.accounting_sync_failed").len(), 1);
    assert_eq!(s.get(&path), paid);

    action(&s, json!({"kind":"retry","operation":parent}));
    drain(&s);
    let pending = read(&s);
    let new = &pending.record(&parent).unwrap().id;
    assert_ne!(new, old);
    assert_eq!(pending.record(&tx).unwrap().request["parent_id"], *old);
    assert_eq!(pending.jobs[&parent].attempts[5].outcome, Outcome::LostAck);
    assert_eq!(json!(pending.jobs[&parent].due), "2026-03-01T00:31:05Z");
    advance(&s, "2026-03-01T00:31:05Z");
    let recovered = read(&s);
    assert_eq!(
        recovered.jobs[&parent].attempts[6].outcome,
        Outcome::Reconciled
    );
    assert_eq!(recovered.record(&parent).unwrap().id, *new);
    assert_eq!(recovered.record(&tx).unwrap().request["parent_id"], *new);
    assert_eq!(recovered.jobs[&tx].attempts.len(), 2);
    assert_eq!(recovered.records.len(), 3);
    assert_eq!(events(&s, "invoice.accounting_sync_failed").len(), 1);
    assert_eq!(events(&s, "invoice.accounting_sync_succeeded").len(), 2);
    assert_eq!(s.get(&path), paid);
}
