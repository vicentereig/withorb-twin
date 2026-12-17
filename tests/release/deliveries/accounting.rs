use super::*;

fn transaction_job(s: &mut Run, receipt: &str) -> Value {
    let report = s.control(json!({"op":"provider","action":{"kind":"status"}}));
    let jobs = report["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 3);
    for kind in ["customer", "invoice"] {
        let job = jobs.iter().find(|job| job["kind"] == kind).unwrap();
        assert_eq!(job["acknowledged"], true);
        assert_eq!(job["attempts"].as_array().unwrap().len(), 1);
    }
    let job = jobs
        .iter()
        .find(|job| job["kind"] == "transaction")
        .unwrap();
    assert_eq!(job["resource"], receipt);
    assert_eq!(job["destination"], "netsuite");
    job.clone()
}

#[test]
fn deliveries_transactions() {
    let settings =
        json!({"providers":{"adapters":{"accounting":{"netsuite":{"create_customers":true}}}}});
    run(
        "deliveries_transactions",
        settings,
        &[
            "transaction.accounting_sync_failed",
            "transaction.accounting_sync_succeeded",
        ],
        |s| {
            let customer = s.customer();
            let item = s.item();
            let product = json!({"external_connection_name":"netsuite","external_entity_id":"sku"});
            let mapped = s.put(
                &format!("/items/{}", id(&item)),
                json!({"external_connections":[product]}),
            );
            assert_eq!(
                mapped["external_connections"][0]["external_entity_id"],
                "sku"
            );
            let line = json!({
                "item_id":id(&item),"name":"Seats","quantity":2,
                "start_date":"2026-03-01","end_date":"2026-04-01",
                "model_type":"unit","unit_config":{"unit_amount":"6"}
            });
            let doc = s.create(
                "/invoices",
                json!({
                    "customer_id":id(&customer),"currency":"USD","invoice_date":"2026-03-01",
                    "will_auto_issue":true,"net_terms":2,"auto_collection":false,"line_items":[line]
                }),
            );
            assert_eq!(doc["amount_due"], "12.00");
            let path = format!("/invoices/{}", id(&doc));
            let paid = s.post(
                &format!("{path}/mark_paid"),
                json!({"payment_received_date":"2026-02-28"}),
            );
            assert_eq!(paid["payment_received_at"], "2026-02-28T00:00:00Z");
            assert_eq!(paid["status"], "paid");
            assert_eq!(paid["payment_attempts"], json!([]));
            let receipt = format!("manual_{}", id(&doc));
            let sweep = json!({"op":"provider","action":{"kind":"sweep"}});
            assert_eq!(s.control(sweep.clone())["applied"], true);
            let failure = s.event("transaction.accounting_sync_failed");
            assert_eq!(
                failure["properties"]["failure_reason"],
                "Missing bank mapping"
            );
            let rejected = transaction_job(s, &receipt);
            assert_eq!(rejected["acknowledged"], false);
            assert_eq!(rejected["attempts"].as_array().unwrap().len(), 1);
            let retry = json!({"kind":"retry","operation":id(&rejected),"bank":"usd-bank"});
            assert_eq!(
                s.control(json!({"op":"provider","action":retry}))["applied"],
                true
            );
            let success = s.event("transaction.accounting_sync_succeeded");
            assert_eq!(s.control(sweep)["applied"], true);
            s.batch(&[]);
            let accepted = transaction_job(s, &receipt);
            assert_eq!(id(&accepted), id(&rejected));
            assert_eq!(accepted["acknowledged"], true);
            let attempts = accepted["attempts"].as_array().unwrap();
            assert_eq!(attempts.len(), 2);
            assert_eq!(attempts[0]["outcome"], "rejected");
            assert_eq!(attempts[1]["outcome"], "accepted");
            assert_eq!(failure["transaction"], success["transaction"]);
            assert_eq!(success["transaction"]["amount"], paid["total"]);
            assert_eq!(success["transaction"]["id"], receipt);
            assert_eq!(success["transaction"]["succeeded"], true);
            assert!(success["transaction"].get("reference_id").is_none());
            for (event, attempt, status) in [
                (&failure, &attempts[0], "failed"),
                (&success, &attempts[1], "synced"),
            ] {
                assert_eq!(event["id"], attempt["event"]);
                assert_eq!(event["properties"]["connection_type"], "netsuite");
                let record = &event["accounting_sync_record"];
                assert_eq!(record["id"], id(attempt));
                assert_eq!(record["customer_id"], id(&customer));
                assert_eq!(record["transaction_record_id"], receipt);
                assert_eq!(record["record_type"], "transaction");
                assert_eq!(record["status"], status);
            }
            assert_eq!(s.get(&path), paid);
            assert!(
                rows(&s.get(&format!(
                    "/customers/{}/balance_transactions",
                    id(&customer)
                )))
                .is_empty()
            );
        },
    )
}

// Delivery-only fixtures for absent business producers and the private test
// event. Submit event fields, never an envelope or a summary. Verify that the
// service signed and delivered the same fields under its own event identity.
fn publish(s: &mut Run, wire: &str, fields: Value) {
    let queued = s.control(json!({"op":"webhook","event_type":wire,"fields":fields}));
    let mut event = s.event(wire);
    assert_eq!(event["id"], queued["event_id"]);
    assert_eq!(event["created_at"], s.at);
    for field in ["id", "type", "created_at", "payload_style"] {
        event.as_object_mut().unwrap().remove(field).unwrap();
    }
    assert!(event == fields, "payload mismatch for {wire}");
}

#[test]
fn deliveries_private() {
    let card =
        json!({"external_payment_method_id":"card_a","payment_method_type":"card","default":true});
    let settings = json!({"providers":{"stripe":{"methods":{"legacy":{"cus":[card]}}}}});
    let wires = [
        "invoice_due_date_recalculation.started",
        "invoice_due_date_recalculation.completed",
        "metric.events_dropped_by_watermark",
        "resource_event.test",
        "payment_method.created",
        "payment_method.deleted",
        "sales_order.accounting_sync_failed",
        "sales_order.accounting_sync_succeeded",
        "subscription.accounting_sync_failed",
        "subscription.accounting_sync_succeeded",
    ];
    run("deliveries_private", settings, &wires, |s| {
        let customer = s.customer();
        let owner = format!("/customers/{}", id(&customer));
        s.put(&owner,
            json!({"payment_provider":"stripe_charge","payment_provider_id":"cus","auto_collection":false}));
        s.call(
            "POST",
            &format!("{owner}/sync_payment_methods_from_gateway"),
            Value::Null,
            204,
        );
        let synced = s.get(&owner);
        let method = &synced["default_payment_method"];
        assert_eq!(method["customer_id"], id(&customer));
        assert_eq!(method["external_payment_method_id"], "card_a");
        let item = s.item();
        let plan = s.plan("Team", json!([fee(&item, "Base")]));
        let sub = s.create(
            "/subscriptions",
            json!({"external_customer_id":"buyer","plan_id":id(&plan),"auto_collection":false}),
        );
        let bills = s.get("/invoices");
        assert_eq!(rows(&bills).len(), 1);
        let invoice = &bills["data"][0];
        assert_eq!(invoice["subscription"]["id"], id(&sub));
        assert_eq!(invoice["status"], "issued");
        assert_eq!(invoice["amount_due"], "60.00");

        publish(
            s,
            "resource_event.test",
            json!({"properties":{"message":"Synthetic delivery check"}}),
        );
        publish(
            s,
            "invoice_due_date_recalculation.started",
            json!({"properties":{"started_at":START}}),
        );
        let end = "2026-03-01T00:01:00Z";
        s.advance(end);
        publish(
            s,
            "invoice_due_date_recalculation.completed",
            json!({"properties":{"started_at":START,"completed_at":end}}),
        );
        publish(
            s,
            "metric.events_dropped_by_watermark",
            json!({"properties":{"event_name":"calls","window_start":START,"window_end":end,"dropped":3,"total":10}}),
        );
        for wire in ["payment_method.created", "payment_method.deleted"] {
            publish(s, wire, json!({"properties":{},"payment_method":method}));
        }
        for (kind, key, source) in [
            ("sales_order", "invoice", invoice),
            ("subscription", "subscription", &sub),
        ] {
            for (outcome, status) in [("failed", "failed"), ("succeeded", "synced")] {
                let mut properties = json!({"connection_type":"netsuite"});
                if outcome == "failed" {
                    properties["failure_reason"] = json!("Missing mapping");
                }
                let record = json!({"id":format!("sync_{kind}_{outcome}"),"record_type":kind,"customer_id":id(&customer),
                    "sync_action":"create","status":status,(format!("{key}_id")):id(source)});
                publish(
                    s,
                    &format!("{kind}.accounting_sync_{outcome}"),
                    json!({"properties":properties,"accounting_sync_record":record,(key):source}),
                );
            }
        }
        // A private delivery must never change the card, the invoice or the contract.
        assert_eq!(s.get(&owner), synced);
        assert_eq!(s.get(&format!("/subscriptions/{}", id(&sub))), sub);
        assert_eq!(s.get("/invoices"), bills);
    })
}
