use super::*;
use providers::exports::{self, Export, Snapshot};

const MODELS: &[&str] = &["invoice_metadata", "invoice_line_item_billing"];

fn warehouse(state: &State) -> anyhow::Result<Export> {
    Export::open(state, "s3", MODELS, 1)
}

fn transfer(s: &Server, lookback: usize, fail: Option<usize>) {
    let result = action(
        s,
        json!({"kind":"transfer","models":MODELS,"destination":"s3","lookback":lookback,"fail_after":fail}),
    );
    assert_eq!(result["success"], fail.is_none());
    assert!(result["event"].is_string());
}

#[test]
fn deletion_failed_part_and_overlapping_retry_equal_fresh_projection() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{"export_capacity":1}}}),
    );
    assert!(
        s.runtime()
            .read(|state| Export::open(state, "s3", MODELS, 0))
            .is_err()
    );
    let path = s.customer("draft_owner");
    let (draft, _) = invoice(&s, &s.get(&path), "4", 3, false);
    transfer(&s, 0, None);
    let initial = s.runtime().read(warehouse).unwrap();
    assert_eq!(initial.checkpoint, 1);
    assert_eq!(
        initial.current().unwrap()["invoice_metadata"][id(&draft)]["status"],
        "draft"
    );
    assert!(
        s.runtime()
            .read(|state| Export::open(state, "snowflake", MODELS, 1))
            .is_err()
    );
    s.delete(&path);
    s.control(json!({"op":"drain","limit":100}));
    assert!(s.invoices().is_empty());
    let path = s.customer("issued_owner");
    let (issued, _) = invoice(&s, &s.get(&path), "8", 3, true);
    transfer(&s, 0, Some(1));
    let failed = s.runtime().read(warehouse).unwrap();
    assert_eq!(failed.checkpoint, 1);
    assert_eq!(failed.current().unwrap(), initial.current().unwrap());
    assert_eq!(failed.parts.len(), 2);
    assert!(failed.transfers[1].manifests.is_empty());
    assert_eq!(failed.transfers[1].properties["rows_transferred"], 1);
    assert_eq!(
        failed.transfers[1].properties["transfer_blamed_party"],
        "destination"
    );
    s.control(json!({"op":"checkpoint","label":"failed"}));
    let retry = || {
        transfer(&s, 1, None);
        let export = s.runtime().read(warehouse).unwrap();
        let fresh = s.runtime().read(exports::invoices).unwrap();
        assert_eq!(export.current().unwrap(), fresh);
        assert!(fresh["invoice_metadata"].contains_key(id(&issued)));
        assert_eq!(
            export
                .transfers
                .iter()
                .map(|t| t.success)
                .collect::<Vec<_>>(),
            [true, false, true]
        );
        assert_eq!(export.checkpoint, 4);
        let failures = events(&s, "data_exports.transfer_error");
        assert_eq!(failures.len(), 1);
        assert_eq!(failures[0]["id"], export.transfers[1].event);
        assert_eq!(failures[0]["properties"], export.transfers[1].properties);
        let successes = events(&s, "data_exports.transfer_success");
        assert_eq!(successes.len(), 2);
        assert_eq!(successes[1]["id"], export.transfers[2].event);
        assert_eq!(successes[1]["properties"], export.transfers[2].properties);
        let last = &export.transfers[2];
        assert_eq!(last.properties["rows_transferred"], 4);
        let manifest = &last.manifests["invoice_metadata"];
        assert_eq!(manifest.parts.len(), 2);
        assert!(
            manifest
                .key
                .starts_with("_manifests/invoice_metadata/dt=2026-03-01/manifest_")
        );
        assert!(
            manifest
                .parts
                .iter()
                .flat_map(|p| &export.parts[p])
                .any(|r| r.data["id"] == id(&draft) && r.data["deleted_at"].is_string())
        );
        for t in &export.transfers {
            let inspection = s.control(json!({"op":"inspect","query":{"correlation":t.id}}));
            assert_eq!(inspection["outbox"][0]["id"], t.event);
        }
        serde_json::to_value(export).unwrap()
    };
    let expected = retry();
    s.control(json!({"op":"restore","label":"failed"}));
    assert_eq!(retry(), expected);
}

#[test]
fn latest_row_precedes_tombstone_filter_and_preserves_signed_history() {
    let s = Server::open(None);
    let models = ["daily_line_item_revenue", "invoice_metadata", "events"];
    let mut snapshot = Snapshot::new();
    for model in models {
        snapshot
            .entry(model.into())
            .or_default()
            .insert("same".into(), json!({"id":"same","amount":"3.00"}));
    }
    let run = |snapshot: &Snapshot| {
        s.runtime()
            .transaction(|state| {
                Export::open(state, "bigquery", &models, 1)?.transfer(state, snapshot, 50, None)
            })
            .unwrap()
    };
    run(&snapshot);
    for (model, marker) in [
        ("daily_line_item_revenue", "reverted_at"),
        ("invoice_metadata", "voided_at"),
    ] {
        snapshot.get_mut(model).unwrap().get_mut("same").unwrap()[marker] =
            json!("2026-03-01T00:00:00Z");
    }
    snapshot.get_mut("events").unwrap().insert(
        "rev".into(),
        json!({"id":"rev","source_id":"same","is_revert":true,"amount":"3.00"}),
    );
    run(&snapshot);
    let mut export = s
        .runtime()
        .read(|state| Export::open(state, "bigquery", &models, 1))
        .unwrap();
    assert_eq!(
        export.current().unwrap(),
        Snapshot::from([("events".into(), snapshot["events"].clone())])
    );
    export.parts.clear();
    assert!(export.current().is_err());
}

pub(super) fn export(s: &Server, models: &[&str]) -> Snapshot {
    let transfer = action(
        s,
        json!({"kind":"transfer","models":models,"destination":"warehouse","lookback":10}),
    );
    assert_eq!(transfer["success"], true);
    s.runtime()
        .read(|st| Export::open(st, "warehouse", models, 1)?.current())
        .unwrap()
}

#[test]
fn interrupted_billing_transfer_preserves_joins_tax_and_rounding_until_void() {
    let s = Server::configured(
        None,
        json!({"providers":{
        "adapters":{"export_capacity":1},"invoices":{"tax_fraction":"0.10"}}}),
    );
    let c = s.get(&s.customer("lines"));
    let (doc, _) = invoice(&s, &c, "8", 1, true);
    let line = &doc["line_items"][0];
    transfer(&s, 0, Some(1));
    assert!(
        s.runtime()
            .read(warehouse)
            .unwrap()
            .current()
            .unwrap()
            .is_empty()
    );
    transfer(&s, 3, None);
    let current = || s.runtime().read(warehouse).unwrap().current().unwrap();
    let view = current();
    assert_eq!(view["invoice_metadata"][id(&doc)]["total_with_tax"], "6.60");
    let row = &view["invoice_line_item_billing"][id(line)];
    assert_eq!(
        row,
        &json!({
            "id":line["id"], "invoice_line_item_id":line["id"], "customer_id":c["id"],
            "item_id":line["price"]["item"]["id"], "price_id":line["price"]["id"],
            "invoice_id":doc["id"], "invoice_date":doc["invoice_date"],
            "created_at":doc["issued_at"], "updated_at":doc["issued_at"], "voided_at":null,
            "timeframe_start":"2026-03-01T00:00:00Z", "timeframe_end":"2026-04-01T00:00:00Z",
            "pricing_currency":"USD","invoicing_currency":null,"conversion_rate":"1",
            "quantity":1,"subtotal":"8.00","adjusted_subtotal":"6.00","amount":"6.00",
            "rounded_amount":"6.00","tax_amount":"0.60","credits_applied":"0.00",
            "license_allocation_applied":null,"license_allocation_overage":null,
            "subscription_id":null,"plan_id":null,"billable_metric_id":null,"block_id":null,
            "adjustments":line["adjustments"],"sub_line_items":[],"is_partial_invoice":false,
            "partially_invoiced_amount":"0.00"
        })
    );
    assert_eq!(row["adjustments"][0]["amount"], "-2.00");
    s.control(json!({"op":"advance","to":"2026-03-01T01:00:00Z"}));
    s.call(
        "POST",
        &format!("/invoices/{}/void", id(&doc)),
        Value::Null,
        &[],
        200,
    );
    let (second, _) = invoice(&s, &c, "0.66", 1, true);
    transfer(&s, 10, None);
    let fresh = current();
    let rows = &fresh["invoice_line_item_billing"];
    assert_eq!(rows.len(), 1);
    let rounded = &rows[id(&second["line_items"][0])];
    assert_eq!(rounded["amount"], "0.495");
    assert_eq!(rounded["rounded_amount"], "0.50");
    assert_eq!(rounded["tax_amount"], "0.05");
    let warehouse = s.runtime().read(warehouse).unwrap();
    let tombstone = warehouse
        .parts
        .values()
        .flatten()
        .find(|r| r.model == "invoice_line_item_billing" && r.data["voided_at"].is_string())
        .unwrap();
    assert_eq!(tombstone.data["invoice_line_item_id"], line["id"]);
    assert_eq!(tombstone.data["updated_at"], "2026-03-01T01:00:00Z");
    assert_eq!(tombstone.data["voided_at"], tombstone.data["updated_at"]);
}

#[test]
fn converted_usage_retains_pricing_units_and_pre_rounding_amount() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{"export_capacity":1}}}),
    );
    s.customer("tokens");
    let item = s.post("/items", json!({"name":"API"}));
    let metric = s.post(
        "/metrics",
        json!({"name":"Calls","item_id":id(&item),"description":null,
        "sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
    );
    let plan = s.post(
        "/plans",
        json!({"name":"Tokens","currency":"USD","prices":[
            {"price":{"name":"Calls","item_id":id(&item),"billable_metric_id":id(&metric),
                "model_type":"unit","currency":"tokens","conversion_rate":0.1,
                "unit_config":{"unit_amount":"1.65"},"cadence":"monthly"}}
        ]}),
    );
    s.post(
        "/subscriptions",
        json!({"external_customer_id":"tokens","plan_id":id(&plan)}),
    );
    s.call("POST", "/ingest", json!({"events":[{"event_name":"calls",
        "timestamp":"2026-03-01T00:00:00Z","external_customer_id":"tokens","idempotency_key":"three",
        "properties":{"units":3}}]}), &[], 200);
    s.control(json!({"op":"advance","to":"2026-04-02T00:00:00Z"}));
    let view = export(&s, MODELS);
    let row = view["invoice_line_item_billing"].values().next().unwrap();
    assert_eq!(row["pricing_currency"], "tokens");
    assert_eq!(row["invoicing_currency"], "USD");
    assert_eq!(row["conversion_rate"], "0.1");
    assert_eq!(row["adjusted_subtotal"], "4.95");
    assert_eq!(row["amount"], "0.495");
    assert_eq!(row["rounded_amount"], "0.50");
    assert_eq!(row["tax_amount"], "0.00");
}

#[test]
fn usage_billing_keeps_license_coverage_and_prior_partial_offsets() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{"export_capacity":1}}}),
    );
    let payer = s.customer("usage");
    let item = s.post("/items", json!({"name":"API"}));
    let metric = s.post(
        "/metrics",
        json!({"name":"Calls","item_id":id(&item),"description":null,
        "sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
    );
    let kind = s.post(
        "/license_types",
        json!({"name":"Editor","grouping_key":"editor"}),
    );
    let plan = s.post("/plans", json!({"name":"Seats","currency":"USD","prices":[
        {"license_allocation_price":{"name":"Seats","item_id":id(&item),"model_type":"unit",
            "unit_config":{"unit_amount":"75"},"cadence":"monthly","billed_in_advance":true,
            "fixed_price_quantity":1,"license_type_id":id(&kind),
            "license_allocations":[{"currency":"USD","amount":"10","write_off_overage":false}]}},
        {"price":{"name":"Calls","item_id":id(&item),"billable_metric_id":id(&metric),
            "model_type":"unit","unit_config":{"unit_amount":"1"},"cadence":"monthly","license_type_id":id(&kind)}}
    ]}));
    let sub = s.post(
        "/subscriptions",
        json!({"external_customer_id":"usage","plan_id":id(&plan),"invoicing_threshold":"5"}),
    );
    s.post("/licenses",json!({"subscription_id":id(&sub),"license_type_id":id(&kind),"external_license_id":"first"}));
    let grant = s.entry(
        &payer,
        json!({"entry_type":"increment","currency":"USD","amount":1,
        "per_unit_cost_basis":"0.40","invoice_settings":{"auto_collection":false,"net_terms":1}}),
    );
    for (timestamp, units) in [("2026-03-02T00:00:00Z", 16), ("2026-03-03T00:00:00Z", 2)] {
        s.control(json!({"op":"advance","to":timestamp}));
        s.call(
            "POST",
            "/ingest",
            json!({"events":[{"event_name":"calls","timestamp":timestamp,
            "external_customer_id":"usage","idempotency_key":timestamp,
            "properties":{"units":units,"editor":"first"}}]}),
            &[],
            200,
        );
    }
    s.control(json!({"op":"advance","to":"2026-04-02T00:00:00Z"}));
    let view = export(&s, MODELS);
    let rows = &view["invoice_line_item_billing"];
    let purchase = &grant["created_invoices"][0];
    assert_eq!(
        rows[id(&purchase["line_items"][0])]["block_id"],
        grant["credit_block"]["id"]
    );
    let calls: Vec<_> = rows
        .values()
        .filter(|row| row["billable_metric_id"] == metric["id"])
        .collect();
    assert_eq!(calls.len(), 2, "{rows:?}");
    assert_eq!(
        calls
            .iter()
            .filter(|row| row["is_partial_invoice"] == true)
            .count(),
        1
    );
    for row in calls {
        assert_eq!(row["plan_id"], plan["id"]);
        assert_eq!(row["subscription_id"], sub["id"]);
        assert_eq!(row["license_allocation_applied"], "10.00");
        assert_eq!(row["license_allocation_overage"], "0.00");
        assert_eq!(row["credits_applied"], "1.00");
        let partial = row["is_partial_invoice"] == true;
        assert_eq!(
            row["partially_invoiced_amount"],
            if partial { "0.00" } else { "5.00" }
        );
        assert_eq!(row["rounded_amount"], if partial { "5.00" } else { "2.00" });
        assert_eq!(row["amount"], row["rounded_amount"]);
    }
}

#[test]
fn draft_estimate_becomes_taxed_invoice_with_cash_applied() {
    let s = Server::configured(
        None,
        json!({"providers":{"adapters":{"export_capacity":1},"invoices":{"tax_fraction":"0.10"}}}),
    );
    let path = s.customer("draft");
    s.cash(&path, "increment", "1.00");
    let (doc, _) = invoice(&s, &s.get(&path), "8", 1, false);
    let models = ["invoice_metadata"];
    let draft = export(&s, &models);
    let row = &draft["invoice_metadata"][id(&doc)];
    assert_eq!(row["status"], "draft");
    assert_eq!(row["total"], "6.00");
    for key in [
        "total_with_tax",
        "amount_due",
        "issued_at",
        "billing_entity_version_id",
        "deleted_at",
        "plan_id",
        "subscription_id",
    ] {
        assert_eq!(row.get(key), Some(&Value::Null), "{key}");
    }
    assert_eq!(row["invoice_type"], "one_off");
    assert_eq!(row["invoice_date"], "2026-03-01T00:00:00Z");
    assert_eq!(row["updated_at"], row["created_at"]);
    s.control(json!({"op":"advance","to":"2026-03-01T01:00:00Z"}));
    s.call(
        "POST",
        &format!("/invoices/{}/issue", id(&doc)),
        Value::Null,
        &[],
        200,
    );
    let issued = export(&s, &models);
    assert_eq!(issued["invoice_metadata"].len(), 1);
    let row = &issued["invoice_metadata"][id(&doc)];
    assert_eq!(row["status"], "issued");
    assert_eq!(row["total"], "6.00");
    assert_eq!(row["total_with_tax"], "6.60");
    assert_eq!(row["amount_due"], "5.60");
    assert_eq!(row["due_date"], "2026-03-01T00:00:00Z");
    assert_eq!(row["updated_at"], "2026-03-01T01:00:00Z");
    assert_eq!(row["billing_entity_id"], doc["billing_entity_id"]);
    assert!(row["billing_entity_version_id"].is_string());
    s.call(
        "PUT",
        &format!(
            "/account/billing_entities/{}",
            doc["billing_entity_id"].as_str().unwrap()
        ),
        json!({"name":"Renamed"}),
        &[],
        200,
    );
    assert_eq!(export(&s, &models), issued);
    s.control(json!({"op":"advance","to":"2026-03-01T02:00:00Z"}));
    s.call(
        "PUT",
        &format!("/invoices/{}", id(&doc)),
        json!({"metadata":{"region":"west"}}),
        &[],
        200,
    );
    s.control(json!({"op":"advance","to":"2026-03-01T03:00:00Z"}));
    let updated = export(&s, &models);
    let row = &updated["invoice_metadata"][id(&doc)];
    assert_eq!(row["updated_at"], "2026-03-01T02:00:00Z");
    assert_eq!(row["metadata"]["region"], "west");
}

#[test]
fn retry_keeps_the_failed_attempt_unsettled() {
    let s = Server::configured(
        None,
        json!({"providers":{
            "adapters":{"export_capacity":1},
            "stripe":{"methods":{"legacy":{"cus":[{"external_payment_method_id":"card","payment_method_type":"card","default":true}]}}},
            "payments":{"outcomes":{"card":["declined","succeeded"]}}
        }}),
    );
    let c = s.post(
        "/customers",
        json!({"name":"Synthetic","email":"a@example.invalid","currency":"USD",
        "payment_provider":"stripe_charge","payment_provider_id":"cus"}),
    );
    s.call(
        "POST",
        &format!("/customers/{}/sync_payment_methods_from_gateway", id(&c)),
        Value::Null,
        &[],
        204,
    );
    let (doc, _) = invoice(&s, &c, "8", 1, true);
    let models = ["payment_attempt", "payment_application"];
    let declined = export(&s, &models);
    let first = declined["payment_attempt"].values().next().unwrap();
    assert_eq!(first["status"], "failed");
    assert_eq!(first["initiating_action"], "auto_collection");
    assert_eq!(first.get("amount_captured"), Some(&Value::Null));
    assert_eq!(first.get("settled_at"), Some(&Value::Null));
    assert!(!declined.contains_key("payment_application"));
    s.control(json!({"op":"advance","to":"2026-03-02T00:00:00Z"}));
    let paid = s.get(&format!("/invoices/{}", id(&doc)));
    let retry = id(&paid["payment_attempts"][0]);
    let view = export(&s, &models);
    assert_eq!(view["payment_attempt"].len(), 2);
    assert_eq!(view["payment_attempt"][id(first)], *first);
    assert_eq!(
        view["payment_attempt"][retry]["initiating_action"],
        "dunning"
    );
    assert_eq!(view["payment_attempt"][retry]["amount_captured"], "6.00");
    assert_eq!(view["payment_application"].len(), 1);
    assert_eq!(
        view["payment_application"][retry]["payment_attempt_id"],
        retry
    );
}

#[test]
fn export_columns_after_delayed_settlement() {
    let s = Server::configured(
        None,
        json!({"providers":{
            "adapters":{"export_capacity":1},
            "stripe":{"methods":{"legacy":{"cus":[{"external_payment_method_id":"card","payment_method_type":"card","default":true}]}}},
            "payments":{"outcomes":{"card":["processing"]}}
        }}),
    );
    let c = s.post(
        "/customers",
        json!({"name":"Synthetic","email":"a@example.invalid","currency":"USD",
        "payment_provider":"stripe_charge","payment_provider_id":"cus"}),
    );
    s.call(
        "POST",
        &format!("/customers/{}/sync_payment_methods_from_gateway", id(&c)),
        Value::Null,
        &[],
        204,
    );
    let (doc, _) = invoice(&s, &c, "8", 1, true);
    let pending = s.get(&format!("/invoices/{}", id(&doc)));
    let attempt = &pending["payment_attempts"][0];
    let models = ["payment_attempt", "payment_application"];
    let initial = export(&s, &models);
    let processing = &initial["payment_attempt"][id(attempt)];
    assert_eq!(processing["status"], "processing");
    assert_eq!(processing["initiating_action"], "auto_collection");
    assert_eq!(processing["payment_method_type"], "card");
    assert_eq!(processing["reference_id"], attempt["payment_provider_id"]);
    assert_eq!(processing["amount"], "6.00");
    for key in [
        "amount_captured",
        "settled_at",
        "deleted_at",
        "error_details",
        "description",
    ] {
        assert_eq!(processing.get(key), Some(&Value::Null), "{key}");
    }
    assert!(!initial.contains_key("payment_application"));
    s.control(json!({"op":"advance","to":"2026-03-01T00:02:00Z"}));
    let received = "2026-03-01T00:01:00Z";
    let callback = json!({"op":"payment","action":{"kind":"settlement","transaction":attempt["payment_provider_id"],"success":true,"received":received}});
    assert_eq!(s.control(callback.clone())["applied"], true);
    assert_eq!(s.control(callback)["applied"], false);
    let view = export(&s, &models);
    assert_eq!(view["payment_application"].len(), 1);
    let app = view["payment_application"].values().next().unwrap();
    let row = &view["payment_attempt"][id(attempt)];
    assert_eq!(app["payment_attempt_id"], attempt["id"]);
    assert_eq!(app["applied_at"], "2026-03-01T00:02:00Z");
    assert_eq!(row["status"], "success");
    assert_eq!(row["invoice_id"], doc["id"]);
    assert_eq!(row["amount_captured"], "6.00");
    assert_eq!(row["updated_at"], "2026-03-01T00:02:00Z");
    assert_eq!(row["payment_method_type"], "card");
    assert_eq!(app["invoice_id"], doc["id"]);
    assert_eq!(app["amount"], "6.00");
    assert_eq!(app["created_at"], app["applied_at"]);
    assert_eq!(app["updated_at"], app["applied_at"]);
    assert_eq!(app.get("deleted_at"), Some(&Value::Null));
    let updated = s.call(
        "PUT",
        &format!("/customers/{}", id(&c)),
        json!({"payment_provider_id":"cus_replaced"}),
        &[],
        200,
    );
    assert!(updated.body["default_payment_method"].is_null());
    assert_eq!(export(&s, &models), view);
    // Required fields from sources/llms-full.txt 7584, 7602-7609.
    assert_eq!(
        json!([
            row["currency"],
            app["currency"],
            row["customer_id"],
            row["provider"],
            row["attempted_at"],
            row["settled_at"]
        ]),
        json!([
            "USD",
            "USD",
            c["id"],
            "stripe",
            attempt["created_at"],
            received
        ])
    );
}
