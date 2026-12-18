use super::*;

fn adjust(s: &Server, doc: &Value, amount: &str) -> Value {
    s.post(
        "/credit_notes",
        json!({"reason":"order_change","line_items":[
            {"invoice_line_item_id":doc["line_items"][0]["id"],"amount":amount}
        ]}),
    )
}

fn void_note(s: &Server, note: &Value) {
    s.control(json!({"op":"payment","action":{"kind":"void_adjustment","note":id(note)}}));
}

fn sweep(s: &Server) {
    action(s, json!({"kind":"sweep"}));
}

fn advance(s: &Server, to: &str) {
    s.control(json!({"op":"advance","to":to}));
}

#[test]
fn reopened_stripe_invoice_keeps_original_handoff_across_restart() {
    for drain_paid in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("reopen.sqlite");
        let s = Server::open(Some(&db));
        let customer = stripe(&s);
        let (doc, _) = invoice(&s, &customer, "8", 1, true);
        let path = format!("/invoices/{}", id(&doc));
        let key = operation(&s, Kind::ExternalInvoice, id(&doc));
        let original = read(&s).jobs[&key].request.clone();
        let note = adjust(&s, &doc, "6.00");
        assert_eq!(s.get(&path)["status"], "paid");
        if drain_paid {
            drain(&s);
        }
        let q = read(&s);
        assert!(q.records.is_empty());
        assert_eq!(q.jobs[&key].suspended, drain_paid);
        assert!(q.jobs[&key].attempts.is_empty());
        drop(s);

        let s = Server::open(Some(&db));
        s.call(
            "PUT",
            &format!("/customers/{}", id(&customer)),
            json!({"payment_provider":"stripe_charge","payment_provider_id":"different"}),
            &[],
            200,
        );
        void_note(&s, &note);
        assert_eq!(s.get(&path)["amount_due"], "6.00");
        s.call("POST", &format!("{path}/pay"), Value::Null, &[], 400);
        drain(&s);
        advance(&s, "2026-03-03T00:00:00Z");
        let request = only_stripe_handoff(&s, &s.get(&path));
        assert_eq!(request, original);
        assert_eq!(request["collection_behavior"], "send_invoice");
        assert_eq!(request["customer"], "cus_synthetic");
        assert!(read(&s).jobs[&key].acknowledged);
        assert_eq!(events(&s, "invoice.sync_succeeded").len(), 1);
    }
}

#[test]
fn one_cent_accepted_with_lost_ack_blocks_adjustment_void() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{
            "outcomes":{"stripe_invoice":{"external_invoice":["lost_ack"]}}
        }}}),
    );
    let (doc, _) = invoice(&s, &stripe(&s), "8", 0, true);
    let note = adjust(&s, &doc, "5.99");
    drain(&s);
    let key = operation(&s, Kind::ExternalInvoice, id(&doc));
    let q = read(&s);
    let first = q.record(&key).unwrap();
    assert_eq!(first.request["amount_due"], "0.01");
    assert_eq!(first.request["collection_behavior"], "charge_automatically");
    assert!(!q.jobs[&key].acknowledged);
    assert!(
        s.runtime()
            .transaction(|st| orb_twin::payments::void_adjustment(st, id(&note)))
            .is_err()
    );
    action(&s, json!({"kind":"retry","operation":key}));
    drain(&s);
    let q = read(&s);
    assert_eq!(q.records.len(), 1);
    assert_eq!(q.record(&key).unwrap().id, first.id);
    assert_eq!(q.jobs[&key].attempts[1].outcome, Outcome::Reconciled);
    let current = s.get(&format!("/invoices/{}", id(&doc)));
    assert_eq!(current["amount_due"], "0.01");
    assert!(current["credit_notes"][0]["voided_at"].is_null());
}

fn accounting(s: &Server, provider: &str) -> (Value, Value) {
    let customer = s.get(&s.customer("accounting"));
    let (doc, _) = invoice(s, &customer, "8", 1, true);
    map(s, id(&doc["line_items"][0]["price"]["item"]), provider);
    let note = adjust(s, &doc, "2.00");
    (doc, note)
}

fn settings(provider: &str, script: Value) -> Value {
    json!({"providers":{"adapters":{
        "accounting":{(provider):{"create_customers":true}},
        "outcomes":{(provider):script}
    }}})
}

#[test]
fn void_resumes_a_stripe_retry_and_removes_only_the_accounting_memo() {
    resumed_send(false);
}

#[test]
fn resumed_send_reconciles_lost_ack_after_restart() {
    resumed_send(true);
}

fn resumed_send(lost: bool) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("resumed.sqlite");
    let mut cfg = settings("quickbooks", json!({}));
    let outcome = if lost {
        Outcome::LostAck
    } else {
        Outcome::Accepted
    };
    cfg["providers"]["adapters"]["outcomes"]["stripe_invoice"] =
        json!({"external_invoice":["rejected",outcome,"rejected"]});
    let s = Server::configured(Some(&db), cfg.clone());
    let (doc, _) = invoice(&s, &stripe(&s), "8", 1, true);
    let path = format!("/invoices/{}", id(&doc));
    let send = operation(&s, Kind::ExternalInvoice, id(&doc));
    drain(&s);
    assert_eq!(read(&s).jobs[&send].attempts[0].outcome, Outcome::Rejected);
    action(&s, json!({"kind":"retry","operation":send}));
    map(&s, id(&doc["line_items"][0]["price"]["item"]), "quickbooks");
    let note = adjust(&s, &doc, "6.00");
    advance(&s, "2026-03-01T00:30:00Z");
    let memo = operation(&s, Kind::CreditNote, id(&note));
    let bill = operation(&s, Kind::Invoice, id(&doc));
    let before = read(&s);
    assert!(before.jobs[&send].suspended);
    assert!(before.record(&send).is_none());
    assert_eq!(before.record(&memo).unwrap().request["total"], "6.00");

    void_note(&s, &note);
    drain(&s);
    let first = read(&s);
    assert_eq!(first.jobs[&send].attempts[1].outcome, outcome);
    let s = if lost {
        assert_eq!(s.get(&path)["status"], "issued");
        drop(s);
        let s = Server::configured(Some(&db), cfg);
        action(&s, json!({"kind":"retry","operation":send}));
        drain(&s);
        assert_eq!(
            read(&s).jobs[&send].attempts[2].outcome,
            Outcome::Reconciled
        );
        s
    } else {
        s
    };
    assert_eq!(s.get(&path)["status"], "synced");
    advance(&s, "2026-03-01T01:00:00Z");
    let after = read(&s);
    assert_eq!(after.jobs[&send].attempts.len(), if lost { 3 } else { 2 });
    assert_eq!(
        after.record(&send).unwrap().id,
        first.record(&send).unwrap().id
    );
    assert_eq!(after.records.len(), 3); // Stripe, QuickBooks customer and invoice
    assert_eq!(
        after.record(&send).unwrap().request,
        before.jobs[&send].request
    );
    assert_eq!(
        after.record(&bill).unwrap().id,
        before.record(&bill).unwrap().id
    );
    assert!(after.record(&memo).is_none());
    assert_eq!(events(&s, "invoice.sync_succeeded").len(), 1);
    assert_eq!(s.get(&path)["payment_attempts"], json!([]));
}

#[test]
fn void_before_parent_ack_suppresses_stale_memo_and_retry() {
    let s = Server::configured(None, settings("quickbooks", json!({})));
    let (doc, note) = accounting(&s, "quickbooks");
    sweep(&s);
    let key = operation(&s, Kind::CreditNote, id(&note));
    void_note(&s, &note);
    drain(&s);
    advance(&s, "2026-03-01T01:00:00Z");
    let q = read(&s);
    let parent = operation(&s, Kind::Invoice, id(&doc));
    assert_eq!(q.record(&parent).unwrap().request["total"], "6.00");
    assert_eq!(q.records.len(), 2);
    assert!(q.record(&key).is_none());
    assert!(q.jobs[&key].attempts.is_empty());
    assert!(q.jobs[&key].due.is_none());
    assert!(events(&s, "credit_note.accounting_sync_succeeded").is_empty());
    assert!(events(&s, "credit_note.accounting_sync_failed").is_empty());
    assert!(
        s.runtime()
            .read(|st| Queue::load(st)?.retry(st, &key))
            .is_err()
    );
}

#[test]
fn scheduled_removal_preserves_other_memos_and_create_history() {
    let s = Server::configured(None, settings("quickbooks", json!({})));
    let (doc, note) = accounting(&s, "quickbooks");
    let other = adjust(&s, &doc, "1.00");
    advance(&s, "2026-03-01T00:30:01Z");
    let key = operation(&s, Kind::CreditNote, id(&note));
    let sibling = operation(&s, Kind::CreditNote, id(&other));
    let before = read(&s);
    let memo = before.record(&key).unwrap();
    void_note(&s, &note);
    advance(&s, "2026-03-01T01:00:00Z");
    assert!(read(&s).record(&key).is_some());
    advance(&s, "2026-03-01T01:00:01Z");
    assert!(read(&s).record(&key).is_none());
    sweep(&s);
    drain(&s);
    let q = read(&s);
    assert_eq!(q.records.len(), 3);
    assert_eq!(
        q.record(&sibling).unwrap().id,
        before.record(&sibling).unwrap().id
    );
    assert_eq!(q.jobs[&key].attempts.len(), 1);
    assert_eq!(
        q.jobs[&key].attempts[0].id,
        before.jobs[&key].attempts[0].id
    );
    let delete = operation(&s, Kind::DeleteCreditNote, id(&note));
    assert_eq!(q.jobs[&delete].request["remote_id"], memo.id);
    assert_eq!(q.jobs[&delete].attempts.len(), 1);
    let successes = events(&s, "credit_note.accounting_sync_succeeded");
    assert_eq!(successes.len(), 3);
    let removal = &successes[2];
    assert_eq!(removal["accounting_sync_record"]["sync_action"], "delete");
    assert_eq!(
        removal["accounting_sync_record"]["credit_note_id"],
        id(&note)
    );
    assert!(removal["credit_note"]["voided_at"].is_string());
    assert_eq!(
        s.get(&format!("/invoices/{}", id(&doc)))["amount_due"],
        "5.00"
    );
}

#[test]
fn rejected_memo_removal_on_invoice_void_awaits_operator() {
    let s = Server::configured(
        None,
        settings(
            "quickbooks",
            json!({
                "delete_credit_note":["rejected","accepted"]
            }),
        ),
    );
    let (doc, note) = accounting(&s, "quickbooks");
    sweep(&s);
    drain(&s);
    let key = operation(&s, Kind::CreditNote, id(&note));
    let path = format!("/invoices/{}/void", id(&doc));
    s.call("POST", &path, Value::Null, &[], 200);
    advance(&s, "2026-03-01T00:30:00Z");
    let delete = operation(&s, Kind::DeleteCreditNote, id(&note));
    sweep(&s);
    drain(&s);
    let q = read(&s);
    assert!(q.record(&key).is_some());
    assert_eq!(q.jobs[&delete].attempts.len(), 1);
    let failures = events(&s, "credit_note.accounting_sync_failed");
    assert_eq!(failures.len(), 1);
    assert_eq!(
        failures[0]["accounting_sync_record"]["sync_action"],
        "delete"
    );
    action(&s, json!({"kind":"retry","operation":delete}));
    drain(&s);
    let q = read(&s);
    assert!(q.record(&key).is_none());
    assert_eq!(q.jobs[&delete].attempts[1].outcome, Outcome::Accepted);
}

#[test]
fn netsuite_void_during_lost_ack_backoff_reconciles_removal_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("memos.sqlite");
    let cfg = settings(
        "netsuite",
        json!({
            "credit_note":["lost_ack"], "delete_credit_note":["lost_ack","rejected"]
        }),
    );
    let s = Server::configured(Some(&db), cfg.clone());
    let (_, note) = accounting(&s, "netsuite");
    sweep(&s);
    drain(&s);
    let key = operation(&s, Kind::CreditNote, id(&note));
    let q = read(&s);
    assert!(q.record(&key).is_some());
    assert!(!q.jobs[&key].acknowledged);
    void_note(&s, &note);
    advance(&s, "2026-03-01T00:00:05Z");
    assert!(events(&s, "credit_note.accounting_sync_succeeded").is_empty());
    sweep(&s);
    drain(&s);
    let delete = operation(&s, Kind::DeleteCreditNote, id(&note));
    let q = read(&s);
    assert!(q.record(&key).is_none());
    assert_eq!(q.jobs[&delete].attempts[0].outcome, Outcome::LostAck);
    drop(s);

    let s = Server::configured(Some(&db), cfg);
    advance(&s, "2026-03-01T00:00:10Z");
    advance(&s, "2026-03-01T01:00:00Z");
    let q = read(&s);
    assert_eq!(q.records.len(), 2);
    assert!(q.record(&key).is_none());
    assert_eq!(q.jobs[&key].attempts.len(), 1);
    assert_eq!(q.jobs[&delete].attempts.len(), 2);
    assert_eq!(q.jobs[&delete].attempts[1].outcome, Outcome::Reconciled);
    let successes = events(&s, "credit_note.accounting_sync_succeeded");
    assert_eq!(successes.len(), 1);
    assert_eq!(
        successes[0]["accounting_sync_record"]["sync_action"],
        "delete"
    );
}
