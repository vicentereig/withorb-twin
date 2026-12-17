use super::*;
use transfers::export;

const MODELS: &[&str] = &["invoice_metadata", "payment_attempt", "payment_application"];
const MARCH: &str = "2026-03-01T00:00:00Z";
const FEBRUARY: &str = "2026-02-28T00:00:00Z";

fn purchase(s: &Server, owner: &str, item: &str, marked: bool) {
    let mut terms = json!({"auto_collection":true,"net_terms":0,"item_id":item});
    if marked {
        terms["mark_as_paid"] = json!(true);
        terms["payment_external_id"] = json!("offline-4");
    }
    s.entry(
        owner,
        json!({"entry_type":"increment","currency":"USD",
        "amount":10,"per_unit_cost_basis":"0.40","invoice_settings":terms}),
    );
}

fn checkout(s: &Server, owner: &str, item: &str, payment: Value) {
    let plan = s.post(
        "/plans",
        json!({"name":"March","currency":"USD","prices":[{"price":{
            "name":"Units","item_id":item,"cadence":"monthly","model_type":"unit",
            "unit_config":{"unit_amount":"4"},"fixed_price_quantity":1,"billed_in_advance":true
        }}]}),
    );
    let staged = s.call("POST", "/subscriptions",
        json!({"customer_id":id(&s.get(owner)),"plan_id":id(&plan),"auto_issuance":true,"auto_collection":true}),
        &[("Create-Pending-Subscription-Change","true")],201).body;
    let apply = format!(
        "/subscription_changes/{}/apply",
        id(&staged["pending_subscription_change"])
    );
    s.call("POST", &apply, payment, &[], 200);
}

fn reconcile_receipt(staged: bool) {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("receipts.sqlite");
    let settings = json!({"providers":{"adapters":{
        "export_capacity":1,
        "accounting":{"netsuite":{"create_customers":true,"banks":{"USD":"bank"}}},
        "outcomes":{"netsuite":{"invoice":["lost_ack","rejected"],"transaction":["lost_ack","rejected"]}}
    }}});
    let s = Server::configured(Some(&db), settings.clone());
    let owner = s.customer("receiver");
    let item = s.post("/items", json!({"name":"Units"}));
    map(&s, id(&item), "netsuite");
    let effective = if staged {
        checkout(
            &s,
            &owner,
            id(&item),
            json!({"mark_as_paid":true,"payment_external_id":"offline-4",
            "payment_received_date":"2026-02-28","payment_notes":"bank transfer"}),
        );
        FEBRUARY
    } else {
        purchase(&s, &owner, id(&item), true);
        MARCH
    };
    let paid = s.get("/invoices")["data"][0].clone();
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["total"], "4.00");
    assert_eq!(paid["amount_due"], if staged { "0.00" } else { "4.00" });
    assert_eq!(paid["payment_attempts"], json!([]));
    assert_eq!(paid["payment_received_at"], effective);
    let before = export(&s, MODELS);
    s.control(json!({"op":"advance","to":"2026-03-01T00:30:00Z"}));
    let inv = operation(&s, Kind::Invoice, id(&paid));
    let attempt = format!("manual_{}", id(&paid));
    let tx = operation(&s, Kind::Transaction, &attempt);
    let first = read(&s);
    assert_eq!(first.jobs[&inv].attempts[0].outcome, Outcome::LostAck);
    assert!(first.jobs[&tx].attempts.is_empty());
    let remote = first.record(&inv).unwrap();
    assert_eq!(remote.request["invoice_number"], paid["invoice_number"]);
    assert_eq!(remote.request["total"], "4.00");
    drop(s);

    let s = Server::configured(Some(&db), settings);
    s.control(json!({"op":"advance","to":"2026-03-01T00:30:05Z"}));
    let pending = read(&s);
    assert_eq!(pending.jobs[&tx].attempts[0].outcome, Outcome::LostAck);
    action(&s, json!({"kind":"sweep"}));
    s.control(json!({"op":"advance","to":"2026-03-01T00:30:10Z"}));
    action(&s, json!({"kind":"sweep"}));
    drain(&s);
    let q = read(&s);
    assert_eq!(q.jobs.len(), 3); // customer, invoice, payment
    assert_eq!(q.records.len(), 3);
    for key in [&inv, &tx] {
        assert_eq!(q.jobs[key].attempts.len(), 2);
        assert_eq!(q.jobs[key].attempts[1].outcome, Outcome::Reconciled);
    }
    assert_eq!(q.record(&inv).unwrap().id, remote.id);
    let linked = q.record(&tx).unwrap();
    assert_eq!(linked.id, pending.record(&tx).unwrap().id);
    assert_eq!(linked.request["parent_id"], remote.id);
    assert_eq!(linked.request["amount"], "4.00");
    assert_eq!(linked.request["reference_id"], "offline-4");
    assert_eq!(linked.request["effective_date"], effective);
    assert_eq!(linked.request["applied_at"], MARCH);
    let successes = events(&s, "transaction.accounting_sync_succeeded");
    assert_eq!(successes.len(), 1);
    let transaction = &successes[0]["transaction"];
    assert_eq!(transaction["id"], attempt);
    assert!(transaction["payment_provider_id"].is_null());
    assert!(transaction.get("reference_id").is_none());
    assert_eq!(s.get("/invoices")["data"], json!([paid]));
    assert_eq!(
        s.get(&format!("{owner}/balance_transactions"))["data"],
        json!([])
    );
    let view = export(&s, MODELS);
    assert_eq!(view, before);
    assert_eq!(view["payment_attempt"].len(), 1);
    assert_eq!(view["payment_application"].len(), 1);
    let row = &view["payment_attempt"][&attempt];
    assert_eq!(row["reference_id"], "offline-4");
    assert_eq!(row["settled_at"], effective);
    assert_eq!(row["amount_captured"], "4.00");
    if staged {
        assert_eq!(row["description"], "bank transfer");
    }
    let app = &view["payment_application"][&attempt];
    assert_eq!(app["invoice_id"], paid["id"]);
    assert_eq!(app["payment_attempt_id"], row["id"]);
    assert_eq!(app["payment_received_at"], effective);
    assert_eq!(app["applied_at"], MARCH);
    assert_eq!(app["amount"], "4.00");
}

#[test]
fn staged_checkout_reconciles_the_original_receipt_after_restart() {
    reconcile_receipt(true);
}

#[test]
fn credit_purchase_reconciles_the_original_receipt_after_restart() {
    reconcile_receipt(false);
}

#[test]
fn checkout_without_a_reference_applies_only_the_payable_amount() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{"export_capacity":1,
        "accounting":{"quickbooks":{"create_customers":true}}}}}),
    );
    let owner = s.customer("receiver");
    let item = s.post("/items", json!({"name":"Units"}));
    map(&s, id(&item), "quickbooks");
    checkout(
        &s,
        &owner,
        id(&item),
        json!({"mark_as_paid":true,"previously_collected_amount":"5.00"}),
    );
    action(&s, json!({"kind":"sweep"}));
    drain(&s);
    let paid = &s.get("/invoices")["data"][0];
    let attempt = format!("manual_{}", id(paid));
    let tx = operation(&s, Kind::Transaction, &attempt);
    assert_eq!(read(&s).record(&tx).unwrap().request["amount"], "4.00");
    let view = export(&s, MODELS);
    assert!(view["payment_attempt"][&attempt]["reference_id"].is_null());
    assert_eq!(view["payment_application"][&attempt]["amount"], "4.00");
    assert_eq!(s.get(&owner)["balance"], "1.00");
}

#[test]
fn zero_invoice_and_scheduled_grant_have_no_receipt_until_positive_issuance() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{"export_capacity":1,
        "accounting":{"netsuite":{"create_customers":true,"banks":{"USD":"bank"}}}}}}),
    );
    let owner = s.customer("receiver");
    let (free, _) = invoice(&s, &s.get(&owner), "0", 0, true);
    assert_eq!(free["status"], "paid");
    let item = s.post("/items", json!({"name":"Units"}));
    map(&s, id(&item), "netsuite");
    let entry = s.entry(
        &owner,
        json!({"entry_type":"increment","currency":"USD",
        "amount":10,"per_unit_cost_basis":"0.40","invoice_settings":{
            "item_id":id(&item),"invoice_date":"2026-03-02","mark_as_paid":true,
            "net_terms":1,"auto_collection":false}}),
    );
    let draft = &entry["created_invoices"][0];
    assert_eq!(draft["status"], "draft");
    action(&s, json!({"kind":"sweep"}));
    drain(&s);
    let view = export(&s, MODELS);
    assert!(!view.contains_key("payment_attempt"));
    assert!(!view.contains_key("payment_application"));
    assert!(read(&s).jobs.is_empty());
    s.control(json!({"op":"advance","to":"2026-03-02T00:30:01Z"}));
    let attempt = format!("manual_{}", id(draft));
    let tx = operation(&s, Kind::Transaction, &attempt);
    let q = read(&s);
    let payment = &q.record(&tx).unwrap().request;
    assert_eq!(payment["invoice_id"], draft["id"]);
    assert_eq!(payment["effective_date"], "2026-03-02T00:00:00Z");
    let view = export(&s, MODELS);
    assert_eq!(view["payment_attempt"].len(), 1);
    assert_eq!(view["payment_application"].len(), 1);
    assert!(view["payment_attempt"][&attempt]["reference_id"].is_null());
    assert_eq!(view["payment_application"][&attempt]["amount"], "4.00");
}

#[test]
fn funding_excludes_applied_balance_and_ignores_zero_receipts() {
    for (cash, marked) in [("1.00", true), ("4.00", true), ("4.00", false)] {
        let s = Server::configured(
            None,
            json!({"providers":{"adapters":{"export_capacity":1,
            "accounting":{"quickbooks":{"create_customers":true}}}}}),
        );
        let owner = s.customer("receiver");
        let item = s.post("/items", json!({"name":"Units"}));
        map(&s, id(&item), "quickbooks");
        s.cash(&owner, "increment", cash);
        purchase(&s, &owner, id(&item), marked);
        action(&s, json!({"kind":"sweep"}));
        drain(&s);
        let paid = &s.get("/invoices")["data"][0];
        assert_eq!(paid["status"], "paid");
        assert_eq!(paid["payment_attempts"], json!([]));
        assert_eq!(s.get(&owner)["balance"], "0.00");
        let view = export(&s, MODELS);
        let q = read(&s);
        let mut payments = q.jobs.values().filter(|j| j.kind == Kind::Transaction);
        if cash == "1.00" {
            let job = payments.next().unwrap();
            assert_eq!(q.record(&job.id).unwrap().request["amount"], "3.00");
            assert_eq!(
                view["payment_attempt"][&job.resource]["amount_captured"],
                "3.00"
            );
            assert_eq!(view["payment_application"][&job.resource]["amount"], "3.00");
        } else {
            assert!(!view.contains_key("payment_attempt"));
            assert!(!view.contains_key("payment_application"));
            assert!(events(&s, "transaction.accounting_sync_succeeded").is_empty());
        }
        assert!(payments.next().is_none());
    }
}
