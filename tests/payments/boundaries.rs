use super::*;

fn action(s: &Server, body: Value) -> Value {
    s.control(json!({"op":"payment","action":body}))
}

// Expanded webhook payloads frozen by the same transaction as the attempt.
fn callbacks(s: &Server, event: &str) -> Vec<Value> {
    s.runtime()
        .read(|st| {
            Ok(json!(st)["outbox"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(|row| row["payload"]["expanded"].as_str())
                .map(|wire| serde_json::from_str::<Value>(wire).unwrap())
                .filter(|body| body["type"] == event)
                .collect())
        })
        .unwrap()
}

#[test]
fn asynchronous_success_locks_collection_and_accepts_one_terminal_callback() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("pending.db");
    let mut settings = config(json!([]));
    settings["providers"]["payments"]["outcomes"]["pm2"] = json!(["processing"]);
    let s = Server::configured(Some(&db), settings.clone());
    let c = stripe(&s);
    put(
        &s,
        &c,
        json!({"payment_configuration":{"payment_providers":[{"provider_type":"stripe","excluded_payment_method_types":["card"]}]}}),
    );
    let p = path(&invoice(&s, "90", true));
    let issued = s.get(&p);
    assert_eq!(issued["status"], "issued");
    let tx = &issued["payment_attempts"][0]["payment_provider_id"];
    let t = private(
        &s,
        &format!("payments.transaction.{}", tx.as_str().unwrap()),
    );
    assert_eq!(t["route"]["method"], "pm2");
    let busy = format!(
        "gateway.busy.{}",
        t["route"]["connection"].as_str().unwrap()
    );
    assert_eq!(private(&s, &busy), true);
    assert_eq!(issued["payment_attempts"][0]["succeeded"], false);
    assert!(issued["payment_attempts"][0]["receipt_pdf"].is_null());
    let processing = callbacks(&s, "invoice.payment_processing");
    assert_eq!(processing.len(), 1);
    assert_eq!(processing[0]["properties"]["payment_provider_id"], *tx);
    assert_eq!(processing[0]["invoice"], issued);
    rejected(&s, &format!("{p}/pay"), Value::Null, &issued);
    rejected(&s, &format!("{p}/void"), Value::Null, &issued);
    rejected(
        &s,
        &format!("{p}/mark_paid"),
        json!({"payment_received_date":"2026-03-01"}),
        &issued,
    );
    rejected(&s, "/credit_notes", note(&issued, "1"), &issued);
    assert_eq!(s.get("/credit_notes")["data"], json!([]));
    drop(s);
    let s = Server::configured(Some(&db), settings);
    advance(&s, "2026-03-04T00:00:00Z");
    let result = |success| {
        action(
            &s,
            json!({"kind":"settlement","transaction":tx,"received":"2026-03-02T00:00:00Z","success":success}),
        )
    };
    assert_eq!(result(true)["applied"], true);
    let paid = s.get(&p);
    assert_eq!(paid["paid_at"], "2026-03-04T00:00:00Z");
    assert_eq!(paid["payment_received_at"], "2026-03-02T00:00:00Z");
    assert_eq!(paid["payment_attempts"][0]["succeeded"], true);
    assert!(paid["payment_attempts"][0]["receipt_pdf"].is_string());
    assert_eq!(
        paid["payment_attempts"][0]["id"],
        issued["payment_attempts"][0]["id"]
    );
    assert!(private(&s, &busy).is_null());
    assert_eq!(result(false)["applied"], false);
    assert_eq!(paid, s.get(&p));
    assert_eq!(result(true)["applied"], false);
    assert_eq!(paid, s.get(&p));
    let success = callbacks(&s, "invoice.payment_succeeded");
    assert_eq!(success.len(), 1);
    assert_eq!(success[0]["invoice"], paid);
    assert_eq!(
        success[0]["properties"]["payment_provider_transaction_id"],
        *tx
    );
    assert!(callbacks(&s, "invoice.payment_failed").is_empty());
    assert_eq!(dispatches(&s, Kind::Charge), 1);
}

#[test]
fn no_method_and_rejected_token_end_collection_without_fallback() {
    let s = Server::configured(None, config(json!(["succeeded"])));
    let c = s.customer("a");
    put(
        &s,
        &c,
        json!({"payment_provider":"stripe_charge","payment_provider_id":"cus"}),
    );
    let no_method = s.get(&path(&invoice(&s, "25", true)));
    s.call(
        "POST",
        &format!("{c}/sync_payment_methods_from_gateway"),
        Value::Null,
        &[],
        204,
    );
    let cfg = json!({"payment_providers":[{"provider_type":"stripe","default_shared_payment_token":"rejected"}]});
    put(&s, &c, json!({"payment_configuration":cfg}));
    let refused = s.get(&path(&invoice(&s, "25", true)));
    // Both failures look alike publicly. The local transaction distinguishes
    // a rejected token from an attempt without any eligible instrument.
    for (doc, token) in [(&no_method, Value::Null), (&refused, json!("rejected"))] {
        assert_eq!(doc["status"], "issued");
        assert_eq!(doc["auto_collection"]["num_attempts"], 1);
        assert!(doc["auto_collection"]["next_attempt_at"].is_null());
        assert!(private(&s, &format!("payments.schedule.{}", id(doc))).is_null());
        let attempt = &doc["payment_attempts"][0];
        assert_eq!(attempt["succeeded"], false);
        let tx = attempt["payment_provider_id"].as_str().unwrap();
        let record = private(&s, &format!("payments.transaction.{tx}"));
        assert_eq!(record["status"], "failed");
        assert_eq!(record["route"]["token"], token);
        assert!(record["route"]["method"].is_null());
    }
    advance(&s, "2026-03-12T00:00:00Z");
    assert_eq!(s.get(&path(&no_method)), no_method);
    assert_eq!(s.get(&path(&refused)), refused);
    assert_eq!(dispatches(&s, Kind::Charge), 2);
    let one = invoice(&s, "20", false);
    let paid = ok(
        &s,
        &format!("{}/pay", path(&one)),
        json!({"shared_payment_token_id":"once"}),
    );
    assert_eq!(paid["status"], "paid");
    assert_eq!(s.get(&path(&one)), paid);
    let success = callbacks(&s, "invoice.payment_succeeded");
    assert_eq!(success.len(), 1);
    assert_eq!(success[0]["properties"]["shared_payment_token_id"], "once");
    assert_eq!(
        private(&s, &format!("payments.application.{}", id(&paid)))["route"]["token"],
        "once"
    );
    assert_eq!(s.get(&c)["payment_configuration"], cfg);
}

#[test]
fn independent_method_change_and_muted_slot_do_not_rebase_the_schedule() {
    let mut settings = config(json!(["declined"]));
    settings["providers"]["payments"]["outcomes"]["pm2"] =
        json!(["declined", "declined", "succeeded"]);
    let s = Server::configured(None, settings);
    let c = stripe(&s);
    let doc = invoice(&s, "31", true);
    let p = path(&doc);
    advance(&s, "2026-03-01T10:00:00Z");
    put(
        &s,
        &c,
        json!({"payment_configuration":{"payment_providers":[{"provider_type":"stripe","excluded_payment_method_types":["card"]}]}}),
    );
    let retried = s.get(&p);
    assert_eq!(retried["auto_collection"]["num_attempts"], 2);
    assert_eq!(
        retried["auto_collection"]["next_attempt_at"],
        "2026-03-02T00:00:00Z"
    );
    let mute = |flag| action(&s, json!({"kind":"mute","invoice":id(&doc),"muted":flag}));
    mute(true);
    advance(&s, "2026-03-03T00:00:00Z");
    mute(false);
    assert_eq!(s.get(&p)["auto_collection"]["num_attempts"], 2);
    advance(&s, "2026-03-11T00:00:00Z");
    let paid = s.get(&p);
    assert_eq!(paid["paid_at"], "2026-03-05T00:00:00Z");
    assert_eq!(paid["auto_collection"]["num_attempts"], 3);
    assert!(paid["auto_collection"]["next_attempt_at"].is_null());
    let plan = private(&s, &format!("payments.schedule.{}", id(&doc)));
    assert_eq!(plan["dunning_steps"][0]["status"], "skipped");
    assert_eq!(plan["dunning_schedule"]["status"], "paid");
    assert_eq!(dispatches(&s, Kind::Charge), 3);
    assert_eq!(callbacks(&s, "invoice.dunning_schedule_created").len(), 1);
    let legacy = callbacks(&s, "invoice.dunning_schedule_step_executed");
    let steps = callbacks(&s, "invoice.automation_schedule_step_executed");
    assert_eq!(legacy.len(), 2);
    assert_eq!(steps.len(), 2);
    for (index, step) in steps.iter().enumerate() {
        let row = &legacy[index]["properties"]["dunning_step"];
        assert_eq!(row["step_number"], index + 1);
        assert_eq!(row["execution_time"], step["properties"]["executed_at"]);
        assert_eq!(row["timestamp"], step["properties"]["scheduled_at"]);
    }
    let skipped = &steps[0]["properties"]["actions"][0];
    assert_eq!(skipped["outcome"], "skipped");
    assert!(skipped["payment_provider_transaction_id"].is_null());
    let charge = &steps[1]["properties"]["actions"][0];
    let newest = &paid["payment_attempts"][0];
    assert_eq!(charge["outcome"], "succeeded");
    assert_eq!(charge["amount_attempted"], "31.00");
    assert_eq!(charge["payment_transaction_record_id"], newest["id"]);
    assert_eq!(
        charge["payment_provider_transaction_id"],
        newest["payment_provider_id"]
    );
    let failed = callbacks(&s, "invoice.payment_failed");
    assert_eq!(failed.len(), 2);
    for (event, attempt) in failed.iter().zip([2, 1]) {
        assert_eq!(
            event["properties"]["payment_provider_transaction_id"],
            paid["payment_attempts"][attempt]["payment_provider_id"]
        );
    }
}

#[test]
fn cash_is_reapplied_after_note_and_returned_once_after_void() {
    let s = Server::open(None);
    let c = s.customer("a");
    s.cash(&c, "increment", "5");
    let inv = invoice(&s, "10", false);
    let p = path(&inv);
    assert_eq!(inv["amount_due"], "5.00");
    let n = s.post("/credit_notes", note(&inv, "3"));
    let revised = s.get(&p);
    assert_eq!(revised["amount_due"], "2.00");
    assert_eq!(
        revised["customer_balance_transactions"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    action(&s, json!({"kind":"void_adjustment","note":id(&n)}));
    assert_eq!(s.get(&p)["amount_due"], "5.00");
    assert!(s.get(&format!("/credit_notes/{}", id(&n)))["voided_at"].is_string());
    let voided = ok(&s, &format!("{p}/void"), Value::Null);
    assert_eq!(s.get(&p), voided);
    assert_eq!(s.get(&c)["balance"], "5.00");
    let history = s.get(&format!("{c}/balance_transactions"));
    assert_eq!(history["data"][0]["action"], "return_from_voiding");
    assert_eq!(history["data"][0]["amount"], "5.00");
    rejected(&s, &format!("{p}/void"), Value::Null, &voided);
    assert_eq!(s.get(&format!("{c}/balance_transactions")), history);
    let second = invoice(&s, "10", false);
    s.post("/credit_notes", note(&second, "7"));
    assert_eq!(s.get(&path(&second))["status"], "paid");
    assert_eq!(s.get(&c)["balance"], "2.00");
}

#[test]
fn rollover_below_but_not_at_configured_minimum() {
    let mut settings = config(json!(["succeeded"]));
    settings["providers"]["payments"]["minimums"] = json!({"USD":"0.50"});
    let s = Server::configured(None, settings);
    let c = stripe(&s);
    let small = invoice(&s, "0.30", true);
    assert_eq!(s.get(&path(&small)), small);
    assert_eq!(small["status"], "paid");
    assert_eq!(small["payment_attempts"], json!([]));
    assert_eq!(dispatches(&s, Kind::Charge), 0);
    rejected(
        &s,
        &format!("{}/regenerate_receipt_pdf", path(&small)),
        Value::Null,
        &small,
    );
    assert!(small["payment_received_at"].is_null());
    assert_eq!(
        small["customer_balance_transactions"][0]["action"],
        "small_invoice_carryover"
    );
    assert_eq!(s.get(&c)["balance"], "-0.30");
    let next = s.get(&path(&invoice(&s, "1", true)));
    assert_eq!(next["amount_due"], "1.30");
    assert_eq!(next["status"], "paid");
    assert_eq!(next["payment_attempts"][0]["amount"], "1.30");
    assert_eq!(dispatches(&s, Kind::Charge), 1);
    assert_eq!(s.get(&c)["balance"], "0.00");
    let equal = invoice(&s, "0.50", true);
    assert_eq!(
        s.get(&path(&equal))["payment_attempts"][0]["amount"],
        "0.50"
    );
}

#[test]
fn one_day_dst_period_capacity_rejections_pagination_and_tax_cent_residual() {
    let s = Server::configured(None, tax());
    s.post("/customers",json!({"name":"Synthetic","email":"a@example.invalid","timezone":"America/Los_Angeles","currency":"USD","external_customer_id":"a","billing_address":{"country":"US","postal_code":"90001"}}));
    advance(&s, "2026-03-02T00:00:00Z");
    let a = invoice(&s, "0.10", false);
    let b = invoice(&s, "1", false);
    let mut credit = note(&a, "0.05");
    credit["start_date"] = json!("2026-03-08");
    credit["end_date"] = json!("2026-03-08");
    let mut mixed = credit.clone();
    mixed["line_items"][0]["start_date"] = credit["start_date"].clone();
    mixed["line_items"][0]["end_date"] = credit["end_date"].clone();
    let mut invalid = credit.clone();
    invalid["end_date"] = json!("2026-04-04");
    let mut cross = credit.clone();
    cross["line_items"]
        .as_array_mut()
        .unwrap()
        .push(note(&b, "0.01")["line_items"][0].clone());
    for req in [
        mixed,
        invalid,
        cross,
        note(&a, "0.001"),
        note(&a, "0"),
        note(&a, "-1"),
    ] {
        s.call("POST", "/credit_notes", req, &[], 400);
    }
    assert_eq!(s.get("/credit_notes")["data"], json!([]));
    let first = s.post("/credit_notes", credit);
    let line = &first["line_items"][0];
    assert_eq!(line["start_time_inclusive"], "2026-03-08T08:00:00Z");
    assert_eq!(line["end_time_exclusive"], "2026-03-09T07:00:00Z");
    assert_eq!(first["total"], "0.06");
    s.call("POST", "/credit_notes", note(&a, "0.06"), &[], 400);
    advance(&s, "2026-03-02T01:00:00Z");
    let second = s.post("/credit_notes", note(&a, "0.05"));
    assert_eq!(second["total"], "0.05");
    assert_eq!(s.get(&path(&a))["status"], "paid");
    let list = format!(
        "/credit_notes?billing_entity_id={}&limit=1",
        a["billing_entity_id"].as_str().unwrap()
    );
    let page = s.get(&list);
    assert_eq!(page["data"], json!([second]));
    assert_eq!(
        s.get(&format!(
            "{list}&cursor={}",
            page["pagination_metadata"]["next_cursor"].as_str().unwrap()
        ))["data"],
        json!([first])
    );
    assert_eq!(
        s.get("/credit_notes?created_at[gt]=2026-03-02T00:00:00Z")["data"],
        json!([second])
    );
}

#[test]
fn deleted_paid_funding_note_is_fetchable_and_cannot_be_credited_twice() {
    let s = Server::open(None);
    let c = s.customer("a");
    let e = s.entry(
        &c,
        json!({"entry_type":"increment","currency":"USD","amount":10,"per_unit_cost_basis":"0.40",
        "invoice_settings":{"auto_collection":false,"net_terms":0}}),
    );
    let p = path(&e["created_invoices"][0]);
    ok(
        &s,
        &format!("{p}/mark_paid"),
        json!({"payment_received_date":"2026-03-01"}),
    );
    let block = format!("/credit_blocks/{}", id(&e["credit_block"]));
    s.delete(&block);
    let summary = &s.get(&p)["credit_notes"][0];
    let n = s.get(&format!("/credit_notes/{}", id(summary)));
    assert_eq!(n["type"], "refund");
    assert_eq!(n["total"], "4.00");
    s.call("DELETE", &block, Value::Null, &[], 404);
    assert_eq!(s.get(&c)["balance"], "4.00");
}

#[test]
fn external_invoice_and_tax_opt_out_skip_local_providers() {
    let s = Server::configured(None, tax());
    let c = s.customer("a");
    put(
        &s,
        &c,
        json!({"tax_configuration":{"tax_provider":"stripe","tax_exempt":false,"automatic_tax_enabled":false}}),
    );
    let local = invoice(&s, "90", false);
    assert_eq!(local["status"], "issued");
    assert_eq!(s.get(&path(&local)), local);
    assert_eq!(local["line_items"][0]["tax_amounts"], json!([]));
    assert_eq!(
        private(&s, &format!("payments.tax.{}", id(&local)))["skip"],
        "disabled"
    );
    put(
        &s,
        &c,
        json!({"tax_configuration":{"tax_provider":"stripe",
        "tax_exempt":true,"automatic_tax_enabled":true}}),
    );
    let exempt = s.get(&path(&invoice(&s, "90", false)));
    assert_eq!(exempt["status"], "issued");
    assert_eq!(exempt["amount_due"], "90.00");
    assert_eq!(exempt["line_items"][0]["tax_amounts"], json!([]));
    assert_eq!(
        private(&s, &format!("payments.tax.{}", id(&exempt)))["skip"],
        "exempt"
    );
    put(
        &s,
        &c,
        json!({"payment_provider":"stripe_invoice","payment_provider_id":"external","tax_configuration":null}),
    );
    let draft = invoice(&s, "90", true);
    let p = path(&draft);
    put(
        &s,
        &format!("/items/{}", id(&draft["line_items"][0]["price"]["item"])),
        json!({"external_connections":[{"external_connection_name":"stripe","external_entity_id":"product"}]}),
    );
    let external = s.get(&p);
    assert_eq!(
        private(&s, &format!("payments.tax.{}", id(&external)))["skip"],
        "external"
    );
    assert_eq!(external["amount_due"], "90.00");
    assert_eq!(dispatches(&s, Kind::TaxCalculation), 0);
    assert_eq!(dispatches(&s, Kind::TaxReport), 0);
    assert_eq!(s.get(&p)["payment_attempts"], json!([]));
    rejected(&s, &format!("{p}/pay"), Value::Null, &external);
    s.control(json!({"op":"drain","limit":100}));
    let synced = s.get(&p);
    assert_eq!(synced["status"], "synced");
    rejected(&s, "/credit_notes", note(&external, "1"), &synced);
    rejected(&s, &format!("{p}/void"), Value::Null, &synced);
    advance(&s, "2026-03-04T00:00:00Z");
    let paid = ok(
        &s,
        &format!("{p}/mark_paid"),
        json!({"payment_received_date":"2026-03-02","external_id":"bank","notes":"offline"}),
    );
    assert_eq!(paid["payment_received_at"], "2026-03-02T00:00:00Z");
    assert_eq!(paid["paid_at"], "2026-03-04T00:00:00Z");
    assert_eq!(paid["payment_attempts"], json!([]));
    assert_eq!(s.get(&p), paid);
    assert_eq!(
        ok(&s, &format!("{p}/regenerate_receipt_pdf"), Value::Null),
        paid
    );
    assert_eq!(s.get(&p), paid);
    assert_eq!(dispatches(&s, Kind::Charge), 0);
}

#[test]
fn adyen_shopper_and_merchant_are_bound_to_the_payment() {
    let s = Server::configured(
        None,
        json!({"providers":{"payments":{"outcomes":{"stored":["succeeded"]}}}}),
    );
    let c = s.customer("a");
    let payer = s.get(&c);
    let connection = &s.get("/account/payment_gateway_connections?provider_type=adyen")["data"][0];
    s.post(
        &format!("{c}/payment_gateway_connections"),
        json!({"payment_gateway_connection_id":id(connection)}),
    );
    s.runtime().transaction(|st|{
        let row=json!({"id":"adyen_pm","customer_id":id(&payer),"provider_type":"adyen","created_at":st.now(),
            "external_payment_method_id":"stored","payment_method_type":"card","external_account_id":"merchant_a","default":true});
        st.resources.insert("customer.payment_method.adyen_pm".into(),row);
        Ok(())
    }).unwrap();
    put(&s, &c, json!({"default_payment_method_id":"adyen_pm"}));
    let doc = invoice(&s, "12", false);
    let paid = ok(&s, &format!("{}/pay", path(&doc)), Value::Null);
    assert_eq!(paid["payment_attempts"][0]["payment_provider"], "adyen");
    let route = &private(&s, &format!("payments.application.{}", id(&doc)))["route"];
    assert_eq!(route["customer"], id(&payer));
    assert_eq!(route["connection"], id(connection));
    assert_eq!(route["account"], "merchant_a");
}

#[test]
fn taxed_advance_cancellation_prices_the_credit_from_the_paid_charge() {
    let s = Server::configured(None, tax());
    let c = s.customer("a");
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"}}),
    );
    let item = s.post("/items", json!({"name":"Seat"}));
    let plan=s.post("/plans",json!({"name":"Plan","currency":"USD","prices":[{"price":{"name":"Seat","item_id":id(&item),"cadence":"monthly","model_type":"unit","unit_config":{"unit_amount":"31"},"fixed_price_quantity":1,"billed_in_advance":true}}]}));
    let sub = s.post(
        "/subscriptions",
        json!({"external_customer_id":"a","plan_id":id(&plan),"auto_issuance":true}),
    );
    let p = path(&s.get("/invoices")["data"][0]);
    let paid = ok(
        &s,
        &format!("{p}/mark_paid"),
        json!({"payment_received_date":"2026-03-01"}),
    );
    assert_eq!(paid["total"], "34.10");
    put(
        &s,
        &c,
        json!({"billing_address":null,"tax_configuration":{"tax_provider":"stripe","tax_exempt":true}}),
    );
    advance(&s, "2026-03-11T00:00:00Z");
    let cancel = format!("/subscriptions/{}/cancel", id(&sub));
    let body = json!({"cancel_option":"immediate"});
    let preview = s
        .call(
            "POST",
            &cancel,
            body.clone(),
            &[("Dry-Run", "true"), ("Include-Changed-Resources", "true")],
            200,
        )
        .body;
    assert_eq!(
        preview["changed_resources"]["created_credit_notes"][0]["total"],
        "23.10"
    );
    assert_eq!(s.get(&c)["balance"], "0.00");
    ok(&s, &cancel, body);
    assert_eq!(s.get(&c)["balance"], "23.10");
    let note = &s.get("/credit_notes")["data"][0];
    assert_eq!(note["line_items"][0]["tax_amounts"][0]["amount"], "2.10");
    assert_eq!(
        private(&s, &format!("payments.reversal.{}", id(note)))["context"]["address"]["postal_code"],
        "90001"
    );
}

#[test]
fn failed_slow_settlement_skips_elapsed_slots_without_a_burst_of_charges() {
    let s = Server::configured(None, config(json!(["processing", "declined", "declined"])));
    stripe(&s);
    let p = path(&invoice(&s, "25", true));
    let attempt = &s.get(&p)["payment_attempts"][0];
    advance(&s, "2026-03-06T00:00:00Z");
    action(
        &s,
        json!({"kind":"settlement","transaction":attempt["payment_provider_id"],"received":"2026-03-06T00:00:00Z","success":false}),
    );
    let ac = &s.get(&p)["auto_collection"];
    assert_eq!(ac["num_attempts"], 1);
    assert_eq!(ac["next_attempt_at"], "2026-03-10T00:00:00Z");
    advance(&s, "2026-03-11T00:00:00Z");
    assert_eq!(s.get(&p)["auto_collection"]["num_attempts"], 2);
    assert!(s.get(&p)["auto_collection"]["next_attempt_at"].is_null());
}

#[test]
fn cleared_stripe_mapping_gets_a_new_target_only_at_payment() {
    let s = Server::configured(None, config(json!([])));
    let c = s.customer("a");
    let gateway = &s.get("/account/payment_gateway_connections?provider_type=stripe")["data"][0];
    let maps = format!("{c}/payment_gateway_connections");
    s.post(
        &maps,
        json!({"payment_gateway_connection_id":id(gateway),"provider_customer_id":"prior"}),
    );
    put(
        &s,
        &format!("{maps}/{}", id(gateway)),
        json!({"provider_customer_id":null}),
    );
    let p = path(&invoice(&s, "31", false));
    assert!(s.get(&c)["payment_provider_id"].is_null());
    let paid = ok(
        &s,
        &format!("{p}/pay"),
        json!({"shared_payment_token_id":"once"}),
    );
    assert_eq!(paid["status"], "paid");
    let target = s.get(&c)["payment_provider_id"].clone();
    assert!(target.is_string() && target != "prior");
    assert_eq!(
        private(&s, &format!("payments.application.{}", id(&paid)))["route"]["customer"],
        target
    );
    assert_eq!(
        s.get(&maps)["payment_gateway_connections"][0]["provider_customer_id"],
        target
    );
}

#[test]
fn explicit_payment_can_process_without_automatic_collection() {
    let s = Server::configured(None, config(json!(["processing"])));
    stripe(&s);
    let p = path(&invoice(&s, "90", false));
    let pay = format!("{p}/pay");
    let headers = &[("Idempotency-Key", "pending")];
    let pending = s.call("POST", &pay, Value::Null, headers, 200).body;
    assert_eq!(pending["status"], "issued");
    let a = &pending["payment_attempts"][0];
    assert_eq!(a["succeeded"], false);
    assert!(pending["payment_failed_at"].is_null());
    assert_eq!(
        pending,
        s.call("POST", &pay, Value::Null, headers, 200).body
    );
    advance(&s, "2026-03-02T00:00:00Z");
    action(
        &s,
        json!({"kind":"settlement","transaction":a["payment_provider_id"],"received":"2026-03-01T22:00:00Z","success":true}),
    );
    let paid = s.get(&p);
    assert_eq!(paid["payment_attempts"].as_array().unwrap().len(), 1);
    assert_eq!(paid["payment_attempts"][0]["id"], a["id"]);
    assert_eq!(paid["payment_attempts"][0]["succeeded"], true);
    assert_eq!(paid["payment_received_at"], "2026-03-01T22:00:00Z");
    assert_eq!(paid["status"], "paid");
}

#[test]
fn item_tax_on_discounted_bases_and_reverse_charge() {
    let mut settings = tax();
    settings["providers"]["tax"]["items_by_name"]["B"] =
        json!({"fraction":"0","reason":"reverse_charge","code":"demo"});
    let s = Server::configured(None, settings);
    let catalog = [
        s.post("/items", json!({"name":"A"})),
        s.post("/items", json!({"name":"B"})),
    ];
    let c = s.customer("a");
    put(
        &s,
        &c,
        json!({"billing_address":{"country":"US","postal_code":"90001"}}),
    );
    let line = |item: &Value, amount: &str| {
        json!({"item_id":id(item),"name":item["name"],"start_date":"2026-03-01",
        "end_date":"2026-04-01","quantity":1,"model_type":"unit","unit_config":{"unit_amount":amount}})
    };
    let doc = s.post(
        "/invoices",
        json!({"external_customer_id":"a","currency":"USD","invoice_date":"2026-03-01",
        "will_auto_issue":true,"discount":{"discount_type":"amount","amount_discount":"20"},
        "line_items":[line(&catalog[0],"75"),line(&catalog[1],"25")]}),
    );
    assert_eq!(doc["amount_due"], "86.00");
    assert_eq!(
        doc["line_items"][1]["tax_amounts"][0]["tax_reason"],
        "reverse_charge"
    );
    let context = private(&s, &format!("payments.tax.{}", id(&doc)));
    assert_eq!(context["lines"][0]["amount"], "60.00");
    assert_eq!(context["lines"][1]["amount"], "20.00");
    let n = s.post("/credit_notes", note(&doc, "30"));
    assert_eq!(n["total"], "33.00");
    assert_eq!(s.get(&path(&doc))["amount_due"], "53.00");
}
