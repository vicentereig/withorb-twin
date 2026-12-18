//! CUSTOMERS-04..08 against the production routes, including the billing jobs.
use super::{Options, Value, body, common, control::Client, json, path, problem};
use common::Twin;

fn send(t: &Twin, method: &str, target: &str, data: Value) -> common::Reply {
    t.call(
        target,
        Options {
            method,
            body: Some(data),
            ..Default::default()
        },
    )
}
fn get(t: &Twin, target: &str) -> Value {
    let r = t.get(target);
    assert_eq!(r.status, 200, "GET {target} {r:?}");
    r.body
}
fn create(t: &Twin, target: &str, data: Value) -> Value {
    let r = send(t, "POST", target, data);
    assert_eq!(r.status, 201, "POST {target} {r:?}");
    r.body
}
fn put(t: &Twin, target: &str, data: Value, other: &str) -> Value {
    let r = send(t, "PUT", target, data);
    assert_eq!(r.status, 200, "PUT {target} {r:?}");
    assert_eq!(get(t, other), r.body);
    r.body
}
fn url(resource: &str, row: &Value) -> String {
    format!("/{resource}/{}", row["id"].as_str().unwrap())
}
fn plan(t: &Twin, currency: &str, usage: bool) -> Value {
    let item = create(t, "/items", json!({"name":currency}));
    let mut price = json!({"item_id":item["id"],"name":currency,"model_type":"unit",
        "unit_config":{"unit_amount":"1.25"},"cadence":"monthly"});
    if usage {
        let metric = create(
            t,
            "/metrics",
            json!({"name":"Calls","description":null,
            "item_id":item["id"],"sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
        );
        price["billable_metric_id"] = metric["id"].clone();
    } else {
        price["fixed_price_quantity"] = json!(1);
        price["billed_in_advance"] = json!(true);
    }
    create(
        t,
        "/plans",
        json!({"name":currency,"currency":currency,"prices":[{"price":price}]}),
    )
}

#[test]
fn currency_assignment_and_rejections_preserve_subscription_and_balance() {
    let t = &Twin::start();
    let usd = plan(t, "USD", false);
    let eur = plan(t, "EUR", false);
    for explicit in [false, true] {
        let alias = if explicit { "explicit" } else { "implicit" };
        let external = format!("/customers/external_customer_id/{alias}");
        let c = create(t, "/customers", body(json!({"external_customer_id":alias})));
        let id = path(&c);
        assert!(c["currency"].is_null());
        if explicit {
            assert_eq!(
                put(t, &external, json!({"currency":"USD"}), &id)["currency"],
                "USD"
            );
        }
        let subscribe = |p: &Value| json!({"customer_id":c["id"],"plan_id":p["id"]});
        let s = create(t, "/subscriptions", subscribe(&usd));
        let before = get(t, &id);
        assert_eq!(before["currency"], "USD");
        assert_eq!(before["balance"], "0.00");
        assert_eq!(get(t, &external), before);
        let list = format!("/subscriptions?customer_id[]={}", c["id"].as_str().unwrap());
        let rows = get(t, &list);
        assert_eq!(rows["data"], json!([s]));
        let unchanged = || {
            assert_eq!(get(t, &list), rows);
            assert_eq!(get(t, &external), before);
            assert_eq!(get(t, &id), before);
        };
        problem(
            send(t, "PUT", &id, json!({"name":"rejected","currency":"EUR"})),
            400,
            "constraint-violation",
        );
        unchanged();
        let mismatched = send(t, "POST", "/subscriptions", subscribe(&eur));
        assert_eq!(
            mismatched.body["validation_errors"],
            json!(["Invalid or missing currency"])
        );
        problem(mismatched, 400, "request-validation-errors");
        unchanged();
    }
}

#[test]
fn linking_an_alias_reassesses_historical_usage_once() {
    // Local probe. The tutorial mentions three months but does not define the
    // API cut-off. Keep issuance off to isolate age from the usage invoice ban.
    for start in ["2026-03-01T00:00:00Z", "2025-11-30T00:00:00Z"] {
        let c = Client::start(
            None,
            json!({"run":"link","account":"synthetic","mode":"test"}),
        );
        let t = &c.twin;
        let customer = create(t, "/customers", body(json!({"auto_issuance":false})));
        let plan = plan(t, "USD", true);
        let sub = create(
            t,
            "/subscriptions",
            json!({"customer_id":customer["id"],"plan_id":plan["id"],"start_date":start}),
        );
        let usage = format!("{}/usage", url("subscriptions", &sub));
        c.ok(json!({"op":"advance","to":"2026-03-01T01:00:00Z"}));
        let r = send(
            t,
            "POST",
            "/ingest",
            json!({"events":[{"timestamp":"2026-03-01T00:30:00Z",
            "event_name":"calls","external_customer_id":"late","properties":{"units":7},"idempotency_key":"old"}]}),
        );
        assert_eq!(r.status, 200);
        assert_eq!(r.body["validation_failed"], json!([]));
        let quantity = || get(t, &usage)["data"][0]["usage"][0]["quantity"].clone();
        assert_eq!(quantity(), 0);
        let id = path(&customer);
        let alias = "/customers/external_customer_id/late";
        let edit = json!({"external_customer_id":"late"});
        let linked = put(t, &id, edit.clone(), alias);
        assert_eq!(quantity(), 7);
        assert_eq!(put(t, alias, edit, &id), linked);
        assert_eq!(quantity(), 7);
        problem(
            send(
                t,
                "PUT",
                alias,
                json!({"name":"rejected","external_customer_id":"other"}),
            ),
            400,
            "constraint-violation",
        );
        assert_eq!(get(t, &id), linked);
        assert_eq!(quantity(), 7);
        let other = create(
            t,
            "/customers",
            body(json!({"external_customer_id":"other"})),
        );
        assert_eq!(get(t, "/customers/external_customer_id/other"), other);
    }
}

#[test]
fn issued_usage_blocks_alias_without_reserving_it() {
    let c = Client::start(
        None,
        json!({"run":"issue","account":"synthetic","mode":"test"}),
    );
    let t = &c.twin;
    let owner = create(t, "/customers", body(json!({"auto_issuance":true})));
    let meter = plan(t, "USD", true);
    create(
        t,
        "/subscriptions",
        json!({"customer_id":owner["id"],"plan_id":meter["id"]}),
    );
    let r = send(
        t,
        "POST",
        "/ingest",
        json!({"events":[{
            "timestamp":"2026-03-01T00:00:00Z","event_name":"calls",
            "customer_id":owner["id"],"properties":{"units":7},"idempotency_key":"bill"
        }]}),
    );
    assert_eq!(r.status, 200);
    assert_eq!(r.body["validation_failed"], json!([]));
    c.ok(json!({"op":"advance","to":"2026-04-01T12:00:01Z"}));
    let invoice = get(t, "/invoices")["data"][0].clone();
    assert_eq!(invoice["status"], "issued");
    assert_eq!(
        invoice["line_items"][0]["price"]["price_type"],
        "usage_price"
    );
    assert_eq!(invoice["total"], "8.75");
    let id = path(&owner);
    let before = get(t, &id);
    let edit = json!({"external_customer_id":"available","name":"rejected"});
    problem(send(t, "PUT", &id, edit), 400, "constraint-violation");
    assert_eq!(get(t, &id), before);
    assert_eq!(get(t, &url("invoices", &invoice)), invoice);
    let next = create(
        t,
        "/customers",
        body(json!({"external_customer_id":"available"})),
    );
    assert_eq!(get(t, "/customers/external_customer_id/available"), next);
}

#[test]
fn draft_and_issued_tax_ids_then_async_cleanup_on_real_routes() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("billing.sqlite");
    let open = || {
        Client::start(
            Some(&db),
            json!({"run":"delete","account":"synthetic","mode":"test"}),
        )
    };
    let c = open();
    let t = &c.twin;
    let alias = "/customers/external_customer_id/billed";
    let ca = json!({"country":"CA","type":"ca_bn","value":"prior"});
    let us = json!({"country":"US","type":"us_ein","value":"synthetic"});
    let customer = create(
        t,
        "/customers",
        body(json!({"external_customer_id":"billed","auto_issuance":false,"tax_ids":[ca]})),
    );
    let id = path(&customer);
    let plan = plan(t, "USD", false);
    let s = create(
        t,
        "/subscriptions",
        json!({"customer_id":customer["id"],"plan_id":plan["id"]}),
    );
    let sub = url("subscriptions", &s);
    let inv = url("invoices", &get(t, "/invoices?status=draft")["data"][0]);
    let draft = get(t, &inv);
    assert_eq!(draft["status"], "draft");
    assert_eq!(draft["customer_tax_ids"], json!([ca]));
    let edited = put(t, alias, json!({"tax_ids":[us]}), &id);
    assert_eq!(edited["tax_ids"], json!([us]));
    let updated = get(t, &inv);
    assert_eq!(updated["customer_tax_ids"], json!([us]));
    assert_eq!(updated["customer_tax_id"], us);
    assert_eq!(updated["total"], "1.25");
    let r = send(
        t,
        "POST",
        &format!("{inv}/issue"),
        json!({"synchronous":true}),
    );
    assert_eq!(r.status, 200, "{r:?}");
    let issued = get(t, &inv);
    assert_eq!(issued["status"], "issued");
    assert_eq!(issued["customer_tax_ids"], json!([us]));
    assert_eq!(issued["customer_tax_id"], us);
    let last = put(t, &id, json!({"tax_ids":[]}), alias);
    assert_eq!(last["tax_ids"], json!([]));
    assert_eq!(get(t, &inv), issued);
    let terms = get(t, &sub);
    let delete = |t: &Twin| {
        let (status, _, bytes) = common::request_bytes(
            t.startup["baseUrl"].as_str().unwrap(),
            &id,
            Options {
                method: "DELETE",
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(status, 204);
        assert!(bytes.is_empty());
    };
    delete(t);
    drop(c);
    let c = open();
    let t = &c.twin;
    delete(t);
    for target in [&id[..], alias] {
        assert_eq!(get(t, target), json!({"id":customer["id"],"deleted":true}));
    }
    assert_eq!(get(t, "/customers")["data"], json!([]));
    assert_eq!(get(t, &sub), terms);
    assert_eq!(get(t, &inv), issued);
    assert_eq!(get(t, "/subscriptions")["data"], json!([terms]));
    assert_eq!(get(t, "/invoices")["data"], json!([issued]));
    for target in [&sub, &inv] {
        problem(
            send(t, "PUT", target, json!({"metadata":{"bad":"edit"}})),
            404,
            "resource-not-found",
        );
        assert_eq!(get(t, &sub), terms);
        assert_eq!(get(t, &inv), issued);
    }
    c.ok(json!({"op":"drain","limit":100}));
    for target in [&id[..], alias, &sub, &inv] {
        problem(t.get(target), 404, "resource-not-found");
    }
    for target in ["/subscriptions", "/invoices"] {
        assert_eq!(get(t, target)["data"], json!([]));
    }
}

#[test]
fn simulated_live_deletion_preserves_issued_owner_and_freezes_late_alias_until_drain() {
    let c = Client::start(
        None,
        json!({"run":"delete-live","account":"synthetic","mode":"live"}),
    );
    let t = &c.twin;
    let plan = plan(t, "USD", false);
    let subscribe = |alias: &str| {
        let customer = create(t, "/customers", body(json!({"auto_issuance":false})));
        let sub = create(
            t,
            "/subscriptions",
            json!({"customer_id":customer["id"],"plan_id":plan["id"]}),
        );
        let id = path(&customer);
        let external = format!("/customers/external_customer_id/{alias}");
        let owner = put(t, &id, json!({"external_customer_id":alias}), &external);
        let drafts = get(
            t,
            &format!("/invoices?status=draft&external_customer_id={alias}"),
        );
        assert_eq!(drafts["data"].as_array().unwrap().len(), 1);
        let inv = url("invoices", &drafts["data"][0]);
        (id, external, owner, url("subscriptions", &sub), inv)
    };
    let delete = |id: &str| {
        t.call(
            id,
            Options {
                method: "DELETE",
                ..Default::default()
            },
        )
    };
    let (keep, keep_alias, survivor, keep_sub, keep_inv) = subscribe("issued");
    let (id, alias, owner, sub, inv) = subscribe("late");
    let issue = |target: &str| {
        send(
            t,
            "POST",
            &format!("{target}/issue"),
            json!({"synchronous":true}),
        )
    };
    assert_eq!(issue(&keep_inv).status, 200);
    let issued = get(t, &keep_inv);
    assert_eq!(issued["status"], "issued");
    let active = get(t, &keep_sub);
    let check_survivor = || {
        assert_eq!(get(t, &keep), survivor);
        assert_eq!(get(t, &keep_alias), survivor);
        assert_eq!(get(t, &keep_inv), issued);
        assert_eq!(get(t, &keep_sub), active);
    };
    problem(delete(&keep), 400, "constraint-violation");
    check_survivor();

    let draft = get(t, &inv);
    assert_eq!(draft["status"], "draft");
    assert_eq!(draft["customer"]["external_customer_id"], "late");
    let terms = get(t, &sub);
    assert_eq!(terms["customer"], owner);
    assert_eq!(delete(&id).status, 204);
    for target in [&id, &alias] {
        assert_eq!(get(t, target), json!({"id":owner["id"],"deleted":true}));
    }
    problem(issue(&inv), 404, "resource-not-found");
    assert_eq!(get(t, &inv), draft);
    assert_eq!(get(t, &sub), terms);
    let invoices = "/invoices?status=draft&external_customer_id=late";
    let subscriptions = "/subscriptions?external_customer_id[]=late";
    assert_eq!(get(t, invoices)["data"], json!([draft]));
    assert_eq!(get(t, subscriptions)["data"], json!([terms]));
    c.ok(json!({"op":"drain","limit":100}));
    for target in [&id, &alias, &inv, &sub] {
        problem(t.get(target), 404, "resource-not-found");
    }
    problem(delete(&id), 404, "resource-not-found");
    for target in [invoices, subscriptions] {
        assert_eq!(get(t, target)["data"], json!([]));
    }
    assert_eq!(get(t, "/customers")["data"], json!([survivor]));
    check_survivor();
}
