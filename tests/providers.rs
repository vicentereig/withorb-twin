//! Synthetic provider fixtures against the registered HTTP routes and SQLite.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[allow(dead_code)]
#[path = "ledger/server.rs"]
mod server;
use orb_twin::{http, providers, runtime};
use providers::{
    Kind, Outcome, Queue, Work,
    sync::{self, Connection, Routing},
};
use runtime::State;
use serde_json::{Value, json};
use server::Server;
include!(concat!(env!("OUT_DIR"), "/routes.rs"));

fn id(row: &Value) -> &str {
    row["id"].as_str().unwrap()
}

fn invoice(
    s: &Server,
    customer: &Value,
    amount: &str,
    terms: u32,
    issue: bool,
) -> (Value, Connection) {
    let item = s.post(
        "/items",
        json!({"name":format!("Fixture {amount} {terms}")}),
    );
    if customer["payment_provider"] == "stripe_invoice" && issue {
        map(s, id(&item), "stripe");
    }
    let mut body = json!({"currency":"USD","customer_id":id(customer),"invoice_date":"2026-03-01",
        "will_auto_issue":issue,"net_terms":terms,"auto_collection":true,
        "line_items":[{"item_id":id(&item),"name":"Seats","quantity":1,"start_date":"2026-03-01","end_date":"2026-04-01",
        "model_type":"unit","unit_config":{"unit_amount":amount}}]});
    if amount != "0" {
        body["discount"] = json!({"discount_type":"percentage","percentage_discount":0.25});
    }
    let doc = s.post("/invoices", body);
    (
        doc,
        Connection {
            products: [(id(&item).into(), "sku".into())].into(),
            banks: [("USD".into(), "usd-bank".into())].into(),
            ..Default::default()
        },
    )
}

fn map(s: &Server, item: &str, provider: &str) {
    s.call("PUT",&format!("/items/{item}"),json!({"external_connections":[{"external_connection_name":provider,"external_entity_id":"sku"}]}),&[],200);
}

fn drain(s: &Server) {
    s.control(json!({"op":"drain","limit":100}));
}

fn action(s: &Server, action: Value) -> Value {
    s.control(json!({"op":"provider","action":action}))
}

fn operation(s: &Server, kind: Kind, resource: &str) -> String {
    read(s)
        .jobs
        .values()
        .find(|job| job.kind == kind && job.resource == resource)
        .unwrap()
        .id
        .clone()
}

fn change<T>(s: &Server, f: impl FnOnce(&mut Queue, &mut State) -> anyhow::Result<T>) -> T {
    s.runtime()
        .transaction(|state| {
            let mut queue = Queue::load(state)?;
            let result = f(&mut queue, state)?;
            queue.save(state)?;
            Ok(result)
        })
        .unwrap()
}

fn read(s: &Server) -> Queue {
    s.runtime().read(Queue::load).unwrap()
}

fn dispatch(s: &Server, key: &str, outcome: Outcome) -> bool {
    change(s, |q, state| {
        let doc = format!("customer.invoice.{}", q.jobs[key].resource);
        let mut invoice = state.resources.get(&doc).cloned();
        let ran = q.dispatch(state, key, outcome, json!({}), invoice.as_mut())?;
        if q.jobs[key].kind == Kind::ExternalInvoice {
            state.resources.insert(doc, invoice.unwrap());
        }
        Ok(ran)
    })
}

fn stripe(s: &Server) -> Value {
    s.post("/customers",json!({"name":"Synthetic","email":"a@example.invalid","currency":"USD",
        "payment_provider":"stripe_invoice","payment_provider_id":"cus_synthetic","email_delivery":true}))
}

fn only_stripe_handoff(s: &Server, doc: &Value) -> Value {
    assert_eq!(doc["status"], "synced");
    assert_eq!(doc["payment_attempts"], json!([]));
    assert_eq!(doc["auto_collection"]["num_attempts"], 0);
    let queue = read(s);
    assert_eq!(queue.jobs.len(), 1);
    assert_eq!(queue.records.len(), 1);
    let job = queue.jobs.values().next().unwrap();
    assert_eq!(job.kind, Kind::ExternalInvoice);
    assert_eq!(job.destination, "stripe_invoice");
    assert_eq!(job.resource, id(doc));
    assert_eq!(job.attempts.len(), 1);
    s.runtime()
        .read(|st| {
            let decision = &st.resources[&format!("providers.external.{}", id(doc))];
            assert_eq!(decision["operation"], job.id);
            assert_eq!(decision["local_collection"], false);
            assert_eq!(decision["local_email"], false);
            assert!(
                st.resources
                    .keys()
                    .all(|k| !k.starts_with("mail.") && !k.starts_with("payments.transaction."))
            );
            Ok(())
        })
        .unwrap();
    let payload = &queue.record(&job.id).unwrap().request;
    assert_eq!(payload["total"], doc["total"]);
    assert_eq!(payload["amount_due"], doc["amount_due"]);
    payload.clone()
}

#[test]
fn stripe_partial_cash_preserves_discount_and_signed_balance() {
    let s = Server::open(None);
    let c = stripe(&s);
    let path = format!("/customers/{}", id(&c));
    s.control(json!({"op":"checkpoint","label":"empty"}));
    for (kind, amount, adjustment, due) in [
        ("increment", "1.00", "-1.00", "5.00"),
        ("decrement", "1.00", "1.00", "7.00"),
        ("increment", "6.00", "-6.00", "0.00"),
    ] {
        s.control(json!({"op":"restore","label":"empty"}));
        s.cash(&path, kind, amount);
        let (doc, _) = invoice(&s, &c, "8", 0, true);
        drain(&s);
        let billed = s.get(&format!("/invoices/{}", id(&doc)));
        assert_eq!(s.get(&path)["balance"], "0.00");
        assert_eq!(billed["amount_due"], due);
        assert_eq!(billed["total"], "6.00");
        if due == "0.00" {
            assert_eq!(billed["status"], "paid");
            assert!(read(&s).jobs.is_empty());
            continue;
        }
        let payload = only_stripe_handoff(&s, &billed);
        assert_eq!(payload["collection_behavior"], "charge_automatically");
        assert_eq!(payload["balance_adjustment"], adjustment);
        assert_eq!(payload["lines"][0]["amount"], "6.00");
        assert_eq!(payload["lines"][0]["adjustments"][0]["amount"], "-2.00");
    }
}

#[test]
fn stripe_reconciles_active_notes_before_acceptance_only() {
    for rejected in [false, true] {
        let outcomes = if rejected {
            json!(["rejected", "lost_ack", "rejected"])
        } else {
            json!(["lost_ack", "rejected"])
        };
        let settings = json!({"providers":{"adapters":{"outcomes":{"stripe_invoice":{
            "external_invoice":outcomes}}}}});
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("notes.sqlite");
        let s = Server::configured(Some(&db), settings.clone());
        let customer = stripe(&s);
        let payer = format!("/customers/{}", id(&customer));
        s.cash(&payer, "increment", "1.25");
        let (doc, _) = invoice(&s, &customer, "8", 0, true);
        let path = format!("/invoices/{}", id(&doc));
        let key = operation(&s, Kind::ExternalInvoice, id(&doc));
        let note = |amount: &str| {
            json!({"reason":"order_change","line_items":[
            {"invoice_line_item_id":doc["line_items"][0]["id"],"amount":amount}]})
        };
        if rejected {
            drain(&s);
            assert_eq!(read(&s).jobs[&key].attempts[0].outcome, Outcome::Rejected);
            action(&s, json!({"kind":"retry","operation":key}));
        }
        assert!(read(&s).record(&key).is_none());
        s.cash(&payer, "increment", "9.00");
        let canceled = s.post("/credit_notes", note("1.00"));
        s.control(json!({"op":"payment","action":{"kind":"void_adjustment","note":id(&canceled)}}));
        s.post("/credit_notes", note("0.50"));
        s.post("/credit_notes", note("1.50"));
        assert_eq!(s.get(&path)["amount_due"], "2.75");
        drain(&s);
        let before = read(&s);
        let accepted = before.record(&key).unwrap();
        let request = &accepted.request;
        assert_eq!(request["total"], "6.00");
        assert_eq!(request["balance_adjustment"], "-1.25");
        assert_eq!(request["credit_note_adjustment"], "-2.00");
        assert_eq!(request["amount_due"], "2.75");
        assert_eq!(request["lines"][0]["amount"], "6.00");
        assert_eq!(request["lines"][0]["adjustments"][0]["amount"], "-2.00");
        assert_eq!(request["collection_behavior"], "charge_automatically");
        assert_eq!(
            before.jobs[&key].attempts.last().unwrap().outcome,
            Outcome::LostAck
        );
        drop(s);

        let s = Server::configured(Some(&db), settings);
        assert_eq!(s.get(&path)["status"], "issued");
        s.call("POST", "/credit_notes", note("1.00"), &[], 400);
        action(&s, json!({"kind":"retry","operation":key}));
        drain(&s);
        let after = read(&s);
        assert_eq!(after.records.len(), 1);
        assert_eq!(after.record(&key).unwrap().id, accepted.id);
        assert_eq!(&after.record(&key).unwrap().request, request);
        assert_eq!(
            after.jobs[&key].attempts.last().unwrap().outcome,
            Outcome::Reconciled
        );
        assert_eq!(events(&s, "invoice.sync_succeeded").len(), 1);
        let synced = s.get(&path);
        assert_eq!(synced["status"], "synced");
        assert_eq!(synced["amount_due"], "2.75");
        assert_eq!(synced["payment_attempts"], json!([]));
        s.call("POST", "/credit_notes", note("1.00"), &[], 400);
        assert_eq!(s.get(&path), synced);
        assert_eq!(s.get(&payer)["balance"], "9.00");
    }
}

#[test]
fn stripe_adjustment_before_drain_reduces_or_cancels_the_send() {
    for credit in ["2.00", "6.00"] {
        let s = Server::open(None);
        let customer = stripe(&s);
        let (doc, _) = invoice(&s, &customer, "8", 0, true);
        s.post(
            "/credit_notes",
            json!({"reason":"order_change","line_items":[
            {"invoice_line_item_id":doc["line_items"][0]["id"],"amount":credit}]}),
        );
        drain(&s);
        let current = s.get(&format!("/invoices/{}", id(&doc)));
        if credit == "6.00" {
            assert_eq!(current["status"], "paid");
            assert!(read(&s).records.is_empty());
        } else {
            let request = only_stripe_handoff(&s, &current);
            assert_eq!(request["amount_due"], "4.00");
            assert_eq!(request["balance_adjustment"], "0.00");
            assert_eq!(request["credit_note_adjustment"], "-2.00");
        }
    }
}

#[test]
fn stripe_issue_zero_net_zero_and_net_one() {
    let s = Server::open(None);
    let c = stripe(&s);
    for (amount, terms, behavior) in [
        ("0", 0, ""),
        ("4", 0, "charge_automatically"),
        ("4", 1, "send_invoice"),
    ] {
        let (doc, _) = invoice(&s, &c, amount, terms, true);
        let decision = s
            .runtime()
            .read(|st| {
                assert!(st.resources.keys().all(
                        |k| !k.starts_with("mail.") && !k.starts_with("payments.transaction.")
                    ));
                assert_eq!(
                    st.resources[&format!("payments.tax.{}", id(&doc))]["skip"],
                    "external"
                );
                Ok(st.resources[&format!("providers.external.{}", id(&doc))].clone())
            })
            .unwrap();
        assert_eq!(decision["local_email"], false);
        assert_eq!(decision["local_collection"], false);
        assert_eq!(s.get(&format!("/invoices/{}", id(&doc))), doc);
        drain(&s);
        if amount == "0" {
            assert!(decision["operation"].is_null());
            assert_eq!(doc["status"], "paid");
            assert!(read(&s).jobs.is_empty());
            continue;
        }
        assert_eq!(doc["status"], "issued");
        let key = operation(&s, Kind::ExternalInvoice, id(&doc));
        assert_eq!(decision["operation"], key);
        let queue = read(&s);
        let payload = &queue.record(&key).unwrap().request;
        assert_eq!(payload["total"], "3.00");
        assert_eq!(payload["lines"][0]["product"], "sku");
        assert_eq!(payload["auto_advance"], true);
        assert_eq!(payload["collection_behavior"], behavior);
        assert_eq!(
            payload["metadata"],
            json!({"payment_source":"orb","orb_invoice_id":doc["id"],
            "orb_customer_id":c["id"],"orb_subscription_id":"","orb_external_customer_id":"","orb_external_plan_id":""})
        );
        assert!(queue.jobs[&key].attempts[0].event.is_some());
        let current = s.get(&format!("/invoices/{}", id(&doc)));
        assert_eq!(current["status"], "synced");
        assert_eq!(current["paid_at"], Value::Null);
        assert_eq!(current["payment_attempts"], json!([]));
        assert_eq!(current["auto_collection"]["num_attempts"], 0);
    }
    let queue = read(&s);
    assert_eq!(queue.records.len(), 2);
    assert!(
        queue
            .jobs
            .values()
            .all(|job| job.kind == Kind::ExternalInvoice)
    );
}

#[test]
fn netsuite_acceptance_survives_restart_and_links_one_application() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("offline.sqlite");
    let settings = json!({"providers":{
        "adapters":{"accounting":{"netsuite":{"banks":{"USD":"usd-bank"},"minimum_issue":"2026-03-01T00:00:00Z","minimum_total":"6"}},
            "outcomes":{"netsuite":{"invoice":["lost_ack","rejected"]}}},
        "stripe":{"methods":{"legacy":{"cus":[{"external_payment_method_id":"card","payment_method_type":"card","default":true}]}}},
        "payments":{"outcomes":{"card":["processing"]}}
    }});
    let s = Server::configured(Some(&db), settings.clone());
    let c = s.post("/customers",json!({"name":"Synthetic","email":"a@example.invalid","currency":"USD",
        "payment_provider":"stripe_charge","payment_provider_id":"cus",
        "accounting_sync_configuration":{"excluded":false,"accounting_providers":[{"provider_type":"netsuite","external_provider_id":"entity42"}]}}));
    s.call(
        "POST",
        &format!("/customers/{}/sync_payment_methods_from_gateway", id(&c)),
        Value::Null,
        &[],
        204,
    );
    let (doc, _) = invoice(&s, &c, "8", 1, true);
    map(&s, id(&doc["line_items"][0]["price"]["item"]), "netsuite");
    let path = format!("/invoices/{}", id(&doc));
    let pending = s.get(&path);
    let attempt = &pending["payment_attempts"][0];
    assert_eq!(attempt["succeeded"], false);
    let callback = json!({"op":"payment","action":{"kind":"settlement","transaction":attempt["payment_provider_id"],
        "success":true,"received":"2026-03-01T00:01:00Z"}});
    s.control(json!({"op":"advance","to":"2026-03-01T00:02:00Z"}));
    assert_eq!(s.control(callback.clone())["applied"], true);
    let paid = s.get(&path);
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["paid_at"], "2026-03-01T00:02:00Z");
    s.control(json!({"op":"advance","to":"2026-03-01T00:30:00Z"}));
    let inv = operation(&s, Kind::Invoice, id(&doc));
    let pay = operation(&s, Kind::Transaction, id(attempt));
    let first = read(&s);
    assert_eq!(first.jobs[&inv].attempts[0].outcome, Outcome::LostAck);
    assert!(first.jobs[&pay].attempts.is_empty());
    let remote = first.record(&inv).unwrap();
    assert_eq!(remote.request["invoice_number"], doc["invoice_number"]);
    assert_eq!(remote.request["provider_customer_id"], "entity42");
    drop(s);
    let s = Server::configured(Some(&db), settings);
    s.control(json!({"op":"advance","to":"2026-03-01T00:30:04.999999999Z"}));
    assert!(!read(&s).jobs[&inv].acknowledged);
    s.control(json!({"op":"advance","to":"2026-03-01T00:30:05Z"}));
    assert_eq!(s.control(callback)["applied"], false);
    action(&s, json!({"kind":"sweep"}));
    drain(&s);
    let q = read(&s);
    assert_eq!(q.jobs[&inv].attempts.len(), 2);
    assert_eq!(q.jobs[&inv].attempts[1].outcome, Outcome::Reconciled);
    assert!(q.jobs[&inv].attempts[1].event.is_some());
    assert_eq!(q.jobs[&pay].attempts.len(), 1);
    let payment = &q.record(&pay).unwrap().request;
    assert_eq!(payment["parent_id"], remote.id);
    assert_eq!(payment["effective_date"], "2026-03-01T00:01:00Z");
    assert_eq!(payment["amount"], "6.00");
    assert_eq!(payment["bank"], "usd-bank");
    assert_eq!(
        q.jobs
            .values()
            .filter(|j| j.destination == "netsuite")
            .count(),
        2
    );
    assert_eq!(
        q.records
            .values()
            .filter(|r| r.request["invoice_number"] == doc["invoice_number"])
            .count(),
        1
    );
    assert_eq!(s.get(&path), paid);
    assert_eq!(paid["payment_attempts"].as_array().unwrap().len(), 1);
    s.runtime()
        .read(|st| {
            assert_eq!(
                st.resources
                    .keys()
                    .filter(|k| k.starts_with("payments.application."))
                    .count(),
                1
            );
            assert_eq!(
                st.resources[&format!("payments.application.{}", id(&doc))]["payment_attempt_id"],
                attempt["id"]
            );
            Ok(())
        })
        .unwrap();
}

#[path = "providers/corrections.rs"]
mod corrections;
#[path = "providers/parity_52.rs"]
mod parity_52;
#[path = "providers/receipts.rs"]
mod receipts;
#[path = "providers/transfers.rs"]
mod transfers;
#[path = "providers/voids.rs"]
mod voids;

#[test]
fn mapping_preflight_rejection_operator_retry_and_custom_due_date() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{"outcomes":{"stripe_invoice":{"external_invoice":["rejected","accepted"]}}}}}),
    );
    let c = stripe(&s);
    let (draft, cfg) = invoice(&s, &c, "12", 1, false);
    assert!(sync::route(&draft, &c, &Value::Null, &Connection::default()).is_err());
    let mut other = c.clone();
    other["payment_provider"] = json!("bill.com");
    assert!(matches!(
        sync::route(&draft, &other, &Value::Null, &Connection::default()).unwrap(),
        Routing::External(None)
    ));
    other["payment_provider"] = json!("stripe_charge");
    assert!(matches!(
        sync::route(&draft, &other, &Value::Null, &cfg).unwrap(),
        Routing::Local
    ));
    let path = format!("/invoices/{}", id(&draft));
    s.call("PUT", &path, json!({"due_date":"2026-02-28"}), &[], 200);
    let issue = format!("{path}/issue");
    s.call("POST", &issue, json!({"synchronous":true}), &[], 400);
    assert_eq!(s.get(&path)["status"], "draft");
    assert!(read(&s).jobs.is_empty());
    map(&s, id(&draft["line_items"][0]["price"]["item"]), "stripe");
    let doc = s
        .call("POST", &issue, json!({"synchronous":true}), &[], 200)
        .body;
    let key = operation(&s, Kind::ExternalInvoice, id(&doc));
    assert!(read(&s).jobs[&key].request["due_date"].is_null());
    drain(&s);
    let failed = s.get(&path);
    assert_eq!(failed["status"], "issued");
    assert!(failed["sync_failed_at"].is_string());
    assert_eq!(events(&s, "invoice.sync_failed")[0]["invoice"], failed);
    assert!(read(&s).records.is_empty());
    action(&s, json!({"kind":"retry","operation":key}));
    drain(&s);
    let synced = s.get(&path);
    assert_eq!(synced["status"], "synced");
    assert_eq!(synced["sync_failed_at"], failed["sync_failed_at"]);
    assert_eq!(read(&s).jobs[&key].attempts.len(), 2);
    assert_eq!(read(&s).records.len(), 1);
    assert_eq!(events(&s, "invoice.sync_failed").len(), 1);
    let successes = events(&s, "invoice.sync_succeeded");
    assert_eq!(successes.len(), 1);
    assert_eq!(successes[0]["invoice"], synced);
    assert!(
        s.control(json!({"op":"inspect","query":{"correlation":key}}))["outbox"]
            .as_array()
            .unwrap()
            .len()
            == 2
    );
}

#[test]
fn independent_gateway_and_tax_operations_rollback_and_reconcile() {
    let s = Server::open(None);
    let request = json!({"id":"attempt","revision":"rev1","amount":"2.00"});
    assert!(Work::payment(Kind::Charge, "stripe_invoice", request.clone()).is_err());
    let (charge, tax, adyen) = change(&s, |q, state| {
        let charge = q.enqueue(
            state,
            Work::payment(Kind::Charge, "stripe_charge", request.clone())?,
        )?;
        let tax = q.enqueue(
            state,
            Work::payment(Kind::TaxCalculation, "stripe", request.clone())?,
        )?;
        let adyen = q.enqueue(
            state,
            Work::payment(Kind::Charge, "adyen", request.clone())?,
        )?;
        Ok((charge, tax, adyen))
    });
    let aborted: anyhow::Result<()> = s.runtime().transaction(|state| {
        let mut q = Queue::load(state)?;
        q.dispatch(
            state,
            &charge,
            Outcome::Accepted,
            json!({"transaction":"tx1"}),
            None,
        )?;
        q.save(state)?;
        anyhow::bail!("rollback")
    });
    assert!(aborted.is_err() && read(&s).records.is_empty());
    change(&s, |q, state| {
        let mut changed = request.clone();
        changed["amount"] = json!("200");
        assert!(
            q.enqueue(
                state,
                Work::payment(Kind::Charge, "stripe_charge", changed)?
            )
            .is_err()
        );
        q.dispatch(
            state,
            &charge,
            Outcome::LostAck,
            json!({"transaction":"tx1"}),
            None,
        )?;
        q.retry(state, &charge)?;
        q.dispatch(state, &charge, Outcome::Rejected, Value::Null, None)?;
        q.dispatch(state, &tax, Outcome::Accepted, json!({"tax":"0.16"}), None)?;
        q.dispatch(state, &adyen, Outcome::Rejected, Value::Null, None)?;
        Ok(())
    });
    let q = read(&s);
    assert_eq!(q.records.len(), 2);
    assert_eq!(q.record(&charge).unwrap().response["transaction"], "tx1");
    assert_eq!(q.record(&tax).unwrap().response["tax"], "0.16");
    assert!(q.record(&adyen).is_none());
    assert!(s.invoices().is_empty());
}

#[test]
fn quickbooks_filters_customer_creation_failed_payment_and_credit_memo() {
    let s = Server::open(None);
    let path = s.customer("mapped");
    let c = s.get(&path);
    let (doc, mut cfg) = invoice(&s, &c, "20", 2, true);
    let (customer, inv, memo) = change(&s, |q, state| {
        assert!(sync::replicate(q, state, "quickbooks", &cfg, &c, &doc)?.is_none());
        cfg.create_customers = true;
        cfg.minimum_total = Some(16.into());
        assert!(sync::replicate(q, state, "quickbooks", &cfg, &c, &doc)?.is_none());
        cfg.minimum_total = Some(15.into());
        let mut excluded = c.clone();
        excluded["accounting_sync_configuration"] = json!({"excluded":true});
        assert!(sync::replicate(q, state, "quickbooks", &cfg, &excluded, &doc)?.is_none());
        let inv = sync::replicate(q, state, "quickbooks", &cfg, &c, &doc)?.unwrap();
        let customer = q.jobs[&inv].dependency.clone().unwrap();
        let note = json!({"id":"cn1","credit_note_number":"NOTE-001","created_at":state.now(),"voided_at":null,
            "invoice_id":doc["id"],"billing_entity_id":doc["billing_entity_id"],"customer":doc["customer"],
            "type":"adjustment","reason":"Order change","memo":null,"subtotal":"2.00","total":"2.00",
            "credit_note_pdf":null,"minimum_amount_refunded":null,"maximum_amount_adjustment":null,"line_items":[]});
        let memo = sync::memo(q, state, &inv, &note)?.unwrap();
        assert_eq!(sync::memo(q, state, &inv, &note)?.unwrap(), memo);
        let at = state.now();
        assert!(
            sync::application(
                q,
                state,
                &inv,
                &cfg,
                id(&doc),
                &json!({"succeeded":false}),
                at
            )?
            .is_none()
        );
        Ok((customer, inv, memo))
    });
    assert!(!dispatch(&s, &inv, Outcome::Accepted));
    assert!(dispatch(&s, &customer, Outcome::Accepted));
    assert!(dispatch(&s, &inv, Outcome::Rejected));
    assert!(!dispatch(&s, &memo, Outcome::Accepted));
    change(&s, |q, state| q.retry(state, &inv));
    assert!(dispatch(&s, &inv, Outcome::Accepted));
    assert!(dispatch(&s, &memo, Outcome::Accepted));
    let q = read(&s);
    assert_eq!(q.records.len(), 3);
    assert_eq!(
        q.record(&inv).unwrap().request["parent_id"],
        q.record(&customer).unwrap().id
    );
    assert_eq!(
        q.record(&memo).unwrap().request["parent_id"],
        q.record(&inv).unwrap().id
    );
    assert!(
        q.jobs
            .values()
            .flat_map(|job| &job.attempts)
            .all(|a| a.event.is_some())
    );
}

fn events(s: &Server, kind: &str) -> Vec<Value> {
    s.runtime()
        .read(|st| {
            Ok(serde_json::to_value(st)?["outbox"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|row| row["payload"]["expanded"].as_str())
                .map(|wire| serde_json::from_str::<Value>(wire).unwrap())
                .filter(|v| v["type"] == kind)
                .collect())
        })
        .unwrap()
}

#[test]
fn accounting_repairs_missing_mappings_and_links_real_note_and_manual_payment() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{"accounting":{"netsuite":{"create_customers":true}}}}}),
    );
    let c = s.get(&s.customer("new"));
    let (doc, _) = invoice(&s, &c, "20", 2, true);
    let note=s.post("/credit_notes",json!({"reason":"order_change","line_items":[{"invoice_line_item_id":doc["line_items"][0]["id"],"amount":"2.00"}]}));
    let paid = s
        .call(
            "POST",
            &format!("/invoices/{}/mark_paid", id(&doc)),
            json!({"payment_received_date":"2026-02-20"}),
            &[],
            200,
        )
        .body;
    assert_eq!(paid["status"], "paid");
    action(&s, json!({"kind":"sweep"}));
    drain(&s);
    let inv = operation(&s, Kind::Invoice, id(&doc));
    let customer = operation(&s, Kind::Customer, id(&c));
    let memo = operation(&s, Kind::CreditNote, id(&note));
    let payment = operation(&s, Kind::Transaction, &format!("manual_{}", id(&doc)));
    let q = read(&s);
    assert_eq!(q.records.len(), 1);
    assert_eq!(q.jobs[&inv].attempts[0].outcome, Outcome::Rejected);
    let failures = events(&s, "invoice.accounting_sync_failed");
    assert_eq!(failures.len(), 1);
    assert_eq!(
        failures[0]["properties"]["failure_reason"],
        "Missing item mapping"
    );
    let status = action(&s, json!({"kind":"status"}));
    assert_eq!(status["jobs"].as_array().unwrap().len(), 4);
    assert!(!status.to_string().contains("example.invalid"));
    assert!(q.jobs[&memo].attempts.is_empty());
    assert!(q.jobs[&payment].attempts.is_empty());
    map(&s, id(&doc["line_items"][0]["price"]["item"]), "netsuite");
    action(&s, json!({"kind":"retry","operation":inv}));
    drain(&s);
    assert_eq!(events(&s, "transaction.accounting_sync_failed").len(), 1);
    action(
        &s,
        json!({"kind":"retry","operation":payment,"bank":"usd-bank"}),
    );
    drain(&s);
    action(&s, json!({"kind":"sweep"}));
    drain(&s);
    let q = read(&s);
    let remote = q.record(&inv).unwrap();
    assert_eq!(
        remote.request["provider_customer_id"],
        q.record(&customer).unwrap().id
    );
    assert_eq!(remote.request["lines"][0]["product"], "sku");
    for key in [&memo, &payment] {
        assert_eq!(q.record(key).unwrap().request["parent_id"], remote.id);
        assert_eq!(
            q.record(key).unwrap().request["provider_customer_id"],
            q.record(&customer).unwrap().id
        );
    }
    assert_eq!(q.record(&payment).unwrap().request["amount"], "13.00");
    assert_eq!(
        q.record(&payment).unwrap().request["effective_date"],
        "2026-02-20T00:00:00Z"
    );
    assert_eq!(q.records.len(), 4);
    assert_eq!(events(&s, "credit_note.accounting_sync_succeeded").len(), 1);
    assert_eq!(events(&s, "transaction.accounting_sync_succeeded").len(), 1);
    assert_eq!(s.get(&format!("/invoices/{}", id(&doc))), paid);
}

#[test]
fn credit_purchase_uses_real_product_mapping_and_waits_for_mark_paid() {
    let s = Server::open(None);
    let c = stripe(&s);
    let path = format!("/customers/{}", id(&c));
    let item = s.post("/items", json!({"name":"credits"}));
    map(&s, id(&item), "stripe");
    let e=s.entry(&path,json!({"entry_type":"increment","currency":"USD","amount":10,"per_unit_cost_basis":"0.40",
        "invoice_settings":{"auto_collection":true,"net_terms":1,"item_id":id(&item),"require_successful_payment":true}}));
    let invoice = &e["created_invoices"][0];
    let invoice_path = format!("/invoices/{}", id(invoice));
    drain(&s);
    assert_eq!(s.get(&invoice_path)["status"], "synced");
    let key = operation(&s, Kind::ExternalInvoice, id(invoice));
    let q = read(&s);
    let request = &q.record(&key).unwrap().request;
    assert_eq!(request["lines"][0]["product"], "sku");
    assert_eq!(request["collection_behavior"], "send_invoice");
    let balance = || s.get(&format!("{path}/credits/balance?currency=USD"));
    assert_eq!(balance()["balance"], 0);
    assert_eq!(balance()["pending_payment_balance"], 10);
    s.call(
        "POST",
        &format!("{invoice_path}/mark_paid"),
        json!({"payment_received_date":"2026-03-01"}),
        &[],
        200,
    );
    assert_eq!(balance()["balance"], 10);
    assert_eq!(balance()["pending_payment_balance"], 0);
    assert_eq!(read(&s).records.len(), 1);
}

#[test]
fn synchronous_no_discount_handoff_and_replay_are_one_effect() {
    let s = Server::open(None);
    let c = stripe(&s);
    let item = s.post("/items", json!({"name":"catalog"}));
    map(&s, id(&item), "stripe");
    let doc=s.post("/invoices",json!({"customer_id":id(&c),"currency":"USD","invoice_date":"2026-03-01","auto_collection":false,"net_terms":0,
        "line_items":[{"item_id":id(&item),"name":"Seats","quantity":1,"start_date":"2026-03-01","end_date":"2026-04-01","model_type":"unit","unit_config":{"unit_amount":"9"}}]}));
    let path = format!("/invoices/{}/issue", id(&doc));
    s.call(
        "POST",
        &path,
        json!({"synchronous":true}),
        &[("Dry-Run", "true")],
        200,
    );
    assert!(read(&s).records.is_empty());
    let issue = || {
        s.call(
            "POST",
            &path,
            json!({"synchronous":true}),
            &[("Idempotency-Key", "once")],
            200,
        )
        .body
    };
    let synced = issue();
    assert_eq!(synced["status"], "synced");
    assert!(synced["discount"].is_null());
    assert_eq!(issue(), synced);
    drain(&s);
    let q = read(&s);
    assert_eq!(q.records.len(), 1);
    assert_eq!(
        q.records.values().next().unwrap().request["collection_behavior"],
        "charge_automatically"
    );
    let messages = events(&s, "invoice.sync_succeeded");
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["invoice"], synced);
}

#[test]
fn tax_report_reversal_and_declined_then_accepted_charge_export_separately() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{"export_capacity":1},
        "stripe":{"methods":{"legacy":{"cus":[{"external_payment_method_id":"card","payment_method_type":"card","default":true}]}}},
        "payments":{"outcomes":{"card":["declined","succeeded"]}},
        "tax":{"automatic":true,"provider":"stripe","connected":true,"fraction":"0.10"}}}),
    );
    let c=s.post("/customers",json!({"name":"Synthetic","email":"a@example.invalid","currency":"USD",
        "billing_address":{"country":"US","postal_code":"90001"},"payment_provider":"stripe_charge","payment_provider_id":"cus"}));
    s.call(
        "POST",
        &format!("/customers/{}/sync_payment_methods_from_gateway", id(&c)),
        Value::Null,
        &[],
        204,
    );
    let (doc, _) = invoice(&s, &c, "20", 0, true);
    let path = format!("/invoices/{}", id(&doc));
    let declined = s.get(&path);
    assert_eq!(declined["status"], "issued");
    assert_eq!(declined["payment_attempts"].as_array().unwrap().len(), 1);
    assert_eq!(declined["payment_attempts"][0]["succeeded"], false);
    assert_eq!(declined["total"], "16.50");
    assert_eq!(declined["sync_failed_at"], Value::Null);
    let paid = s
        .call(
            "POST",
            &format!("/invoices/{}/pay", id(&doc)),
            Value::Null,
            &[],
            200,
        )
        .body;
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["payment_attempts"].as_array().unwrap().len(), 2);
    assert_eq!(s.get(&path), paid);
    assert_eq!(paid["payment_attempts"][1], declined["payment_attempts"][0]);
    let note=s.post("/credit_notes",json!({"reason":"order_change","line_items":[{"invoice_line_item_id":doc["line_items"][0]["id"],"amount":"2.00"}]}));
    assert_eq!(note["total"], "2.20");
    assert_eq!(s.get(&path)["credit_notes"][0]["id"], note["id"]);
    let q = read(&s);
    assert_eq!(q.jobs.len(), 5);
    assert_eq!(q.records.len(), 4);
    let calculation = q
        .record(&operation(&s, Kind::TaxCalculation, id(&doc)))
        .unwrap();
    let report = q.record(&operation(&s, Kind::TaxReport, id(&doc))).unwrap();
    let credit = q
        .record(&operation(&s, Kind::TaxReversal, id(&note)))
        .unwrap();
    assert_eq!(calculation.response["lines"][0]["tax"], "1.50");
    assert_eq!(report.request["calculation"], calculation.id);
    assert_eq!(credit.request["original_transaction"], report.id);
    let reversal = &credit.request["reversal"];
    assert_eq!(reversal["invoice_id"], doc["id"]);
    assert_eq!(reversal["context"], report.request["context"]);
    assert_eq!(reversal["context"]["lines"][0]["amount"], "15.00");
    assert_eq!(reversal["amount"], "0.20");
    let models = ["payment_attempt", "payment_application"];
    action(
        &s,
        json!({"kind":"transfer","models":models,"destination":"warehouse"}),
    );
    let view = s
        .runtime()
        .read(|st| providers::exports::Export::open(st, "warehouse", &models, 1)?.current())
        .unwrap();
    assert_eq!(view["payment_attempt"].len(), 2);
    assert_eq!(view["payment_application"].len(), 1);
    let success = id(&paid["payment_attempts"][0]);
    assert_eq!(view["payment_attempt"][success]["status"], "success");
    assert_eq!(
        view["payment_attempt"][success]["initiating_action"],
        "stripe_user_payment"
    );
    assert_eq!(
        view["payment_attempt"][id(&paid["payment_attempts"][1])]["status"],
        "failed"
    );
    assert_eq!(view["payment_application"][success]["amount"], "16.50");
}

#[test]
fn recurring_handoff_keeps_plan_identity_and_ignores_later_gateway_change() {
    let s = Server::open(None);
    let c=s.post("/customers",json!({"name":"Synthetic","email":"a@example.invalid","currency":"USD","external_customer_id":"payer",
        "payment_provider":"stripe_invoice","payment_provider_id":"cus_synthetic"}));
    let item = s.post("/items", json!({"name":"recurring"}));
    map(&s, id(&item), "stripe");
    s.post("/plans",json!({"name":"plan","external_plan_id":"team","currency":"USD","prices":[{"price":{
        "name":"Recurring","model_type":"unit","item_id":id(&item),"cadence":"monthly","unit_config":{"unit_amount":"60"},"fixed_price_quantity":1,"billed_in_advance":true}}]}));
    let sub=s.post("/subscriptions",json!({"external_customer_id":"payer","external_plan_id":"team","auto_issuance":true,"auto_collection":true,"net_terms":0}));
    let doc = &s.get("/invoices")["data"][0];
    assert_eq!(doc["status"], "issued");
    let path = format!("/invoices/{}", id(doc));
    s.call(
        "PUT",
        &format!("/customers/{}", id(&c)),
        json!({"payment_provider":"stripe_charge","payment_provider_id":"different"}),
        &[],
        200,
    );
    s.call("POST", &format!("{path}/pay"), Value::Null, &[], 400);
    drain(&s);
    let q = read(&s);
    let payload = &q
        .record(&operation(&s, Kind::ExternalInvoice, id(doc)))
        .unwrap()
        .request;
    assert_eq!(payload["customer"], "cus_synthetic");
    assert_eq!(payload["metadata"]["orb_external_plan_id"], "team");
    assert_eq!(payload["metadata"]["orb_external_customer_id"], "payer");
    assert_eq!(payload["metadata"]["orb_subscription_id"], sub["id"]);
    let view = s.runtime().read(providers::exports::invoices).unwrap();
    let metadata = &view["invoice_metadata"][id(doc)];
    assert_eq!(metadata["subscription_id"], sub["id"]);
    assert_eq!(metadata["invoice_type"], "subscription");
    assert!(metadata["plan_id"].is_string());
    assert_eq!(metadata["plan_id"], sub["plan"]["id"]);
    assert_eq!(s.get(&path)["payment_attempts"], json!([]));
    assert_eq!(s.get(&path)["status"], "synced");
}

#[test]
fn quickbooks_and_bill_com_apply_distinct_issuance_rules() {
    for provider in ["quickbooks", "bill.com"] {
        let s = Server::open(None);
        let c = s.post(
            "/customers",
            json!({"name":"Synthetic","email":"a@example.invalid","currency":"USD",
            "payment_provider":provider,"payment_provider_id":"external"}),
        );
        let (doc, _) = invoice(&s, &c, "8", 2, true);
        let path = format!("/invoices/{}", id(&doc));
        if provider == "quickbooks" {
            assert_eq!(doc["status"], "draft");
            assert!(doc["issue_failed_at"].is_string());
            assert!(doc["sync_failed_at"].is_null());
            assert!(read(&s).jobs.is_empty());
            map(&s, id(&doc["line_items"][0]["price"]["item"]), provider);
        } else {
            assert_eq!(doc["status"], "issued");
        }
        drain(&s);
        assert_eq!(s.get(&path)["status"], "synced");
        let q = read(&s);
        assert_eq!(q.records.len(), 1);
        let request = &q.records.values().next().unwrap().request;
        assert_eq!(
            request["lines"][0]["product"].is_null(),
            provider == "bill.com"
        );
        assert!(request.get("auto_advance").is_none());
    }
}

#[test]
fn canceled_handoff_does_not_send_and_netsuite_backoff_stops() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{"outcomes":{"netsuite":{
            "external_invoice":["unavailable","unavailable","unavailable","unavailable","accepted"]
        }}}}}),
    );
    let c = s.post(
        "/customers",
        json!({"name":"Synthetic","email":"a@example.invalid","currency":"USD",
        "payment_provider":"netsuite","payment_provider_id":"remote_customer"}),
    );
    let issue = || {
        let (draft, _) = invoice(&s, &c, "12", 0, false);
        map(&s, id(&draft["line_items"][0]["price"]["item"]), "netsuite");
        let path = format!("/invoices/{}", id(&draft));
        s.call("POST", &format!("{path}/issue"), Value::Null, &[], 200);
        (path, operation(&s, Kind::ExternalInvoice, id(&draft)))
    };
    let (path, canceled) = issue();
    s.call("POST", &format!("{path}/void"), Value::Null, &[], 200);
    let (path, key) = issue();
    s.control(json!({"op":"advance","to":"2026-03-01T00:01:00Z"}));
    let q = read(&s);
    assert!(q.records.is_empty());
    assert!(q.jobs[&canceled].attempts.is_empty());
    assert_eq!(
        q.jobs[&key]
            .attempts
            .iter()
            .map(|a| a.at.timestamp() - q.jobs[&key].attempts[0].at.timestamp())
            .collect::<Vec<_>>(),
        [0, 5, 15, 35]
    );
    assert!(q.jobs[&key].due.is_none());
    assert_eq!(events(&s, "invoice.sync_failed").len(), 1);
    assert_eq!(s.get(&path)["status"], "issued");
    action(&s, json!({"kind":"retry","operation":key}));
    drain(&s);
    assert_eq!(s.get(&path)["status"], "synced");
    assert_eq!(read(&s).records.len(), 1);
}

#[test]
fn scheduled_stripe_mapping_removed_before_issue() {
    let s = Server::open(None);
    s.post(
        "/webhook_endpoints",
        json!({"url":"https://synthetic.example.invalid/failure","enabled_event_types":["invoice.issue_failed"]}),
    );
    let c = stripe(&s);
    let path = format!("/customers/{}", id(&c));
    s.cash(&path, "increment", "1");
    let other = s.customer("another");
    s.entry(
        &other,
        json!({"entry_type":"increment","amount":7,"effective_date":"2026-03-02"}),
    );
    let item = s.post("/items", json!({"name":"Future credits"}));
    map(&s, id(&item), "stripe");
    let e=s.entry(&path,json!({"entry_type":"increment","currency":"USD","amount":10,"per_unit_cost_basis":"0.40",
        "effective_date":"2026-03-02","invoice_settings":{"auto_collection":true,"net_terms":1,"item_id":id(&item),"require_successful_payment":true}}));
    let invoice_path = format!("/invoices/{}", id(&e["created_invoices"][0]));
    assert_eq!(s.get(&invoice_path)["status"], "draft");
    s.call(
        "PUT",
        &invoice_path,
        json!({"metadata":{"region":"west"}}),
        &[],
        200,
    );
    s.call(
        "PUT",
        &format!("/items/{}", id(&item)),
        json!({"external_connections":[]}),
        &[],
        200,
    );
    s.control(json!({"op":"advance","to":"2026-03-01T23:59:59.999999999Z"}));
    s.control(json!({"op":"checkpoint","label":"before"}));
    map(&s, id(&item), "stripe");
    s.control(json!({"op":"advance","to":"2026-03-02T00:00:01Z"}));
    let scheduled = only_stripe_handoff(&s, &s.get(&invoice_path));
    assert_eq!(scheduled["collection_behavior"], "send_invoice");
    assert_eq!(scheduled["total"], "4.00");
    assert_eq!(scheduled["amount_due"], "3.00");
    assert_eq!(scheduled["balance_adjustment"], "-1.00");
    s.control(json!({"op":"restore","label":"before"}));
    assert_eq!(s.get(&invoice_path)["status"], "draft");
    assert!(read(&s).records.is_empty());
    assert_eq!(s.balance(&other)["balance"], 0);
    s.control(json!({"op":"advance","to":"2026-03-02T00:00:01Z"}));
    let failed = s.get(&invoice_path);
    assert_eq!(failed["status"], "draft");
    assert_eq!(failed["issue_failed_at"], "2026-03-02T00:00:00Z");
    assert_eq!(events(&s, "invoice.issue_failed").len(), 1);
    assert_eq!(s.get(&path)["balance"], "1.00");
    assert_eq!(s.balance(&other)["balance"], 7);
    assert_eq!(failed["customer_balance_transactions"], json!([]));
    assert_eq!(failed["payment_attempts"], json!([]));
    assert!(failed["issued_at"].is_null());
    assert!(read(&s).jobs.is_empty());
    assert_eq!(
        s.get(&format!("{path}/credits/balance?currency=USD"))["pending_payment_balance"],
        10
    );
    assert!(read(&s).records.is_empty());
    assert_eq!(
        s.get(&format!("{path}/credits/balance?currency=USD"))["balance"],
        0
    );
    map(&s, id(&item), "stripe");
    drain(&s);
    drain(&s);
    let repaired = s.get(&invoice_path);
    assert_eq!(repaired["status"], "synced");
    assert_eq!(repaired["amount_due"], "3.00");
    assert_eq!(s.get(&path)["balance"], "0.00");
    assert_eq!(
        s.get(&format!("{path}/credits/balance?currency=USD"))["balance"],
        0
    );
    assert_eq!(events(&s, "invoice.sync_succeeded").len(), 1);
    assert_eq!(only_stripe_handoff(&s, &repaired), scheduled);
}

#[test]
fn scheduled_stripe_terms_override_survives_metadata_and_mapping_repair() {
    let s = Server::open(None);
    let c = stripe(&s);
    let path = format!("/customers/{}", id(&c));
    let item = s.post("/items", json!({"name":"Future credits"}));
    let grant = s.entry(
        &path,
        json!({
            "entry_type":"increment","currency":"USD","amount":10,"per_unit_cost_basis":"0.40",
            "effective_date":"2026-03-02","invoice_settings":{"auto_collection":true,
            "custom_due_date":"2026-03-10","item_id":id(&item),"require_successful_payment":true}
        }),
    );
    let invoice_path = format!("/invoices/{}", id(&grant["created_invoices"][0]));
    s.control(json!({"op":"checkpoint","label":"draft"}));
    for (edit, date, behavior) in [
        (
            json!({"auto_collection":false}),
            "2026-03-10",
            "send_invoice",
        ),
        (json!({"net_terms":0}), "2026-03-02", "charge_automatically"),
        (json!({"net_terms":3}), "2026-03-04", "send_invoice"),
        (
            json!({"due_date":"2026-03-07"}),
            "2026-03-07",
            "send_invoice",
        ),
        (
            json!({"due_date":"2026-02-28"}),
            "2026-02-28",
            "send_invoice",
        ),
    ] {
        for repair in [false, true] {
            s.control(json!({"op":"restore","label":"draft"}));
            if repair {
                s.control(json!({"op":"advance","to":"2026-03-02T00:00:01Z"}));
                assert!(s.get(&invoice_path)["issue_failed_at"].is_string());
                assert!(read(&s).jobs.is_empty());
            }
            s.call("PUT", &invoice_path, edit.clone(), &[], 200);
            s.call(
                "PUT",
                &invoice_path,
                json!({"metadata":{"region":"west"}}),
                &[],
                200,
            );
            map(&s, id(&item), "stripe");
            if !repair {
                s.control(json!({"op":"advance","to":"2026-03-02T00:00:01Z"}));
            }
            drain(&s);
            let billed = s.get(&invoice_path);
            let payload = only_stripe_handoff(&s, &billed);
            assert_eq!(billed["due_date"], format!("{date}T00:00:00Z"));
            if date == "2026-02-28" {
                assert!(payload["due_date"].is_null());
            } else {
                assert_eq!(payload["due_date"], billed["due_date"]);
            }
            assert_eq!(payload["collection_behavior"], behavior);
            assert_eq!(payload["balance_adjustment"], "0.00");
            let credits = s.get(&format!("{path}/credits/balance?currency=USD"));
            assert_eq!(credits["balance"], 0);
            assert_eq!(credits["pending_payment_balance"], 10);
        }
    }
}

#[test]
fn netsuite_loses_both_acknowledgments() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("review.sqlite");
    let settings = json!({"providers":{"adapters":{"accounting":{"netsuite":{"create_customers":true,"banks":{"USD":"bank"}}},"outcomes":{"netsuite":{"invoice":["lost_ack","rejected"],"transaction":["lost_ack","rejected"]}}}}});
    let s = Server::configured(Some(&db), settings.clone());
    let c = s.get(&s.customer("review"));
    let (doc, _) = invoice(&s, &c, "8", 1, true);
    map(&s, id(&doc["line_items"][0]["price"]["item"]), "netsuite");
    let path = format!("/invoices/{}", id(&doc));
    let paid = s
        .call(
            "POST",
            &format!("{path}/mark_paid"),
            json!({"payment_received_date":"2026-02-28","external_id":"bank123","notes":"bank transfer"}),
            &[],
            200,
        )
        .body;
    action(&s, json!({"kind":"sweep"}));
    s.control(json!({"op":"advance","to":"2026-03-01T00:00:05Z"}));
    let inv = operation(&s, Kind::Invoice, id(&doc));
    let pay = operation(&s, Kind::Transaction, &format!("manual_{}", id(&doc)));
    let q = read(&s);
    let pid = q.record(&pay).unwrap().id.clone();
    assert_eq!(q.jobs[&pay].attempts[0].outcome, Outcome::LostAck);
    assert_eq!(
        q.record(&pay).unwrap().request["parent_id"],
        q.record(&inv).unwrap().id
    );
    drop(s);
    let s = Server::configured(Some(&db), settings);
    action(&s, json!({"kind":"sweep"}));
    s.control(json!({"op":"advance","to":"2026-03-01T00:30:01Z"}));
    let q = read(&s);
    assert_eq!(q.records.len(), 3);
    assert_eq!(q.record(&pay).unwrap().id, pid);
    for key in [pay, inv] {
        assert_eq!(q.jobs[&key].attempts.len(), 2);
        assert_eq!(q.jobs[&key].attempts[1].outcome, Outcome::Reconciled);
    }
    assert_eq!(events(&s, "transaction.accounting_sync_succeeded").len(), 1);
    assert_eq!(s.get(&path), paid);
    let view = s.runtime().read(providers::exports::invoices).unwrap();
    let reference = format!("manual_{}", id(&doc));
    let row = &view["payment_attempt"][&reference];
    assert_eq!(row["provider"], "orb");
    assert_eq!(row["initiating_action"], "manual_action");
    assert_eq!(row["reference_id"], "bank123");
    assert_eq!(row["description"], "bank transfer");
    assert_eq!(row["settled_at"], "2026-02-28T00:00:00Z");
    assert_eq!(
        view["payment_application"][&reference]["applied_at"],
        "2026-03-01T00:00:00Z"
    );
}
