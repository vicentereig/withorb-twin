use super::{Server, Value, body, json, path, problem};

const INVOICE: &str = "/invoices/inv_fixture";
const SUBSCRIPTION: &str = "/subscriptions/sub_fixture";
const ALIAS: &str = "/customers/external_customer_id/billed";

fn link(s: &Server, customer: &Value, issued: bool) {
    let now = &customer["created_at"];
    // The pinned deprecated discount component matches anything. A null
    // matches both oneOf branches, so use a concrete zero discount.
    let discount = json!({"discount_type":"amount","amount_discount":"0.00"});
    let invoice = json!({
        "id":"inv_fixture","metadata":{},"voided_at":null,"paid_at":null,
        "issued_at":issued.then_some(now),"scheduled_issue_at":null,
        "auto_collection":{"enabled":false,"next_attempt_at":null,"previously_attempted_at":null,"num_attempts":0},
        "issue_failed_at":null,"sync_failed_at":null,"payment_failed_at":null,
        "payment_started_at":null,"amount_due":"0.00","created_at":now,"currency":"USD",
        "customer":{"id":customer["id"],"external_customer_id":customer["external_customer_id"]},
        "billing_entity_id":null,"due_date":null,"service_period_start":null,"service_period_end":null,
        "invoice_pdf":null,"invoice_number":"TEST-001","subscription":{"id":"sub_fixture"},
        "total":"0.00","customer_balance_transactions":[],"status":if issued {"issued"} else {"draft"},
        "invoice_source":"subscription","shipping_address":null,"billing_address":null,
        "hosted_invoice_url":null,"will_auto_issue":false,"eligible_to_issue_at":null,
        "customer_tax_id":null,"customer_tax_ids":[],"memo":null,"credit_notes":[],
        "payment_received_at":null,"payment_attempts":[],"discount":discount,"discounts":[discount],
        "minimum":null,"minimum_amount":null,"maximum":null,"maximum_amount":null,
        "line_items":[],"hidden_line_item_count":0,"subtotal":"0.00","invoice_date":now
    });
    let subscription = json!({
        "metadata":{},"id":"sub_fixture","customer":customer,"plan":null,"name":"Fixture",
        "start_date":now,"end_date":null,"created_at":now,"current_billing_period_start_date":now,
        "current_billing_period_end_date":null,"status":"active","trial_info":{"end_date":null},
        "active_plan_phase_order":null,"fixed_fee_quantity_schedule":[],"default_invoice_memo":null,
        "auto_collection":false,"auto_issuance":null,"net_terms":0,"redeemed_coupon":null,
        "billing_cycle_day":1,"billing_cycle_anchor_configuration":{"day":1},"invoicing_threshold":null,
        "price_intervals":[],"adjustment_intervals":[],"discount_intervals":[],"minimum_intervals":[],
        "maximum_intervals":[],"pending_subscription_change":null,"billing_entity_id":null
    });
    s.seed(|state| {
        state
            .resources
            .insert("customer.invoice.inv_fixture".into(), invoice);
        state
            .resources
            .insert("customer.subscription.sub_fixture".into(), subscription);
    });
}

#[test]
fn first_alias_assignment_checks_issued_usage_only() {
    let s = Server::start();
    for (status, price_type, expected) in [
        ("draft", "usage_price", 200),
        ("issued", "fixed_price", 200),
        ("paid", "usage_price", 400),
        ("issued", "usage_price", 400),
    ] {
        let c = s.create(json!({}));
        let alias = format!("{status}-{price_type}");
        // Only the private issuance predicate consumes these partial fixtures.
        s.seed(|state| {
            state.resources.insert(
                format!("customer.invoice.{alias}"),
                json!({
                    "customer":{"id":c["id"]},"status":status,
                    "line_items":[{"price":{"price_type":price_type}}]
                }),
            );
        });
        let result = s.edit(
            &path(&c),
            json!({"external_customer_id":alias,"name":"changed"}),
        );
        if expected == 400 {
            problem(result, 400, "constraint-violation");
            assert_eq!(s.get(&path(&c)).body, c);
            problem(
                s.get(&format!("/customers/external_customer_id/{alias}")),
                404,
                "resource-not-found",
            );
            assert_eq!(
                s.create(json!({"external_customer_id":alias}))["external_customer_id"],
                alias
            );
        } else {
            assert_eq!(result.status, expected, "{result:?}");
            assert_eq!(result.body["external_customer_id"], alias);
            assert_eq!(result.body["name"], "changed");
        }
    }
}

#[test]
fn mode_specific_tombstones_survive_restart_and_cleanup_is_scoped() {
    for (mode, issued) in [("live", true), ("test", true), ("live", false)] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("customer.sqlite");
        let open = || Server::new(Some(&db), "synthetic", mode, json!({}));
        let s = open();
        let fields = json!({"external_customer_id":"billed","currency":"USD"});
        let row = s.create(fields.clone());
        let survivor = s.create(json!({}));
        let id = path(&row);
        link(&s, &row, issued);
        s.seed(|state| {
            for (resource, key) in [("invoice", "inv_fixture"), ("subscription", "sub_fixture")] {
                let mut other = state.resources[&format!("customer.{resource}.{key}")].clone();
                other["customer"]["id"] = survivor["id"].clone();
                other["id"] = json!("survivor");
                state
                    .resources
                    .insert(format!("customer.{resource}.survivor"), other);
            }
        });
        let invoice = s.get(INVOICE);
        let subscription = s.get(SUBSCRIPTION);
        assert_eq!(invoice.status, 200, "{invoice:?}");
        assert_eq!(subscription.status, 200, "{subscription:?}");
        assert_eq!(invoice.body["customer"]["id"], row["id"]);
        assert_eq!(subscription.body["customer"], row);
        let before = s.control(json!({"op":"inspect"}));
        if mode == "live" && issued {
            problem(s.delete(&id), 400, "constraint-violation");
            assert_eq!(s.control(json!({"op":"inspect"})), before);
            assert_eq!(s.get(&id).body, row);
            assert_eq!(s.get(ALIAS).body, row);
            assert_eq!(s.get(INVOICE).body, invoice.body);
            assert_eq!(s.get(SUBSCRIPTION).body, subscription.body);
            continue;
        }
        let dry = s.send("DELETE", &id, Value::Null, &[("Dry-Run", "True")]);
        assert_eq!(dry.status, 204);
        assert_eq!(dry.headers["orb-dry-run"], "true");
        assert_eq!(s.control(json!({"op":"inspect"})), before);
        assert_eq!(s.get(&id).body, row);
        let deleted = s.delete(&id);
        assert_eq!(deleted.status, 204);
        assert!(deleted.body.is_null());
        let pending = s.control(json!({"op":"inspect"}));
        assert_eq!(s.delete(&id).status, 204);
        assert_eq!(s.control(json!({"op":"inspect"})), pending);
        drop(s);
        let s = open();
        for p in [&id[..], ALIAS] {
            assert_eq!(s.get(p).body, json!({"id":row["id"],"deleted":true}));
            problem(s.edit(p, json!({"name":"lost"})), 404, "resource-not-found");
        }
        assert_eq!(s.get("/customers").body["data"], json!([survivor]));
        assert_eq!(s.get(INVOICE).body, invoice.body);
        assert_eq!(s.get(SUBSCRIPTION).body, subscription.body);
        s.control(json!({"op":"drain","limit":100}));
        for p in [&id[..], ALIAS, INVOICE, SUBSCRIPTION] {
            problem(s.get(p), 404, "resource-not-found");
        }
        problem(s.delete(&id), 404, "resource-not-found");
        problem(
            s.send("POST", "/customers", body(fields), &[]),
            400,
            "duplicate-resource-creation",
        );
        problem(
            s.edit(&path(&survivor), json!({"external_customer_id":"billed"})),
            400,
            "duplicate-resource-creation",
        );
        for p in ["/invoices/survivor", "/subscriptions/survivor"] {
            assert_eq!(s.get(p).body["customer"]["id"], survivor["id"]);
        }
    }
}
