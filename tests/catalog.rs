//! Synthetic catalog scenarios through the production HTTP listener and SQLite.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "webhooks/receiver.rs"]
mod receiver;
#[path = "vcr/strict.rs"]
mod strict;

use common::{Options, Twin};
use control::Client;
use serde_json::{Value, json};
use std::path::Path;

fn client(db: Option<&Path>) -> Client {
    let c = Client::launch(
        db,
        json!({"run":"catalog","account":"synthetic","mode":"test"}),
    );
    c.ok(
        json!({"op":"initialize","revision":"synthetic-1","settings":{
            "providers":{"catalog":{
                "shared_prices":{
                    "basic":[{"external_price_id":"calls/price"}],
                    "pro":[{"external_price_id":"calls/price"}],
                    "wrong":[{"external_price_id":"calls/price"}]
                },
                "metrics":{"calls":null},
                "billing_entities":["seller"],
                "licenses":{"seats":{"name":"Seats","grouping_key":"seat_id"}}
            }}
        }}),
    );
    c
}

// Synthetic wire expectations. Only the local dispatcher fixes the error text.
#[track_caller]
fn invalid(response: Value, field: &str) {
    assert_eq!(
        response,
        json!({
            "status":400,"type":"https://docs.withorb.com/reference/error-responses#400-request-validation-errors",
            "title":"Invalid request","detail":"Invalid request",
            "validation_errors":[format!("Invalid or missing {field}")]
        })
    );
}

fn missing(t: &Twin, path: &str) {
    assert_eq!(
        call(t, "GET", path, Value::Null, 404),
        json!({
            "status":404,"type":"https://docs.withorb.com/reference/error-responses#404-resource-not-found",
            "title":"Catalog resource not found","detail":"Catalog resource not found"
        })
    );
}

fn duplicate(response: Value) {
    assert_eq!(
        response,
        json!({"status":400,"type":"https://docs.withorb.com/reference/error-responses#400-duplicate-resource-creation",
        "title":"External ID already exists","detail":"External ID already exists"})
    );
}

fn observe(c: &Client, event: &str) -> (receiver::Recorder, String) {
    let url = "https://catalog.example.invalid/changes";
    let endpoint = post(
        &c.twin,
        "/webhook_endpoints",
        json!({
        "url":url,"payload_style":"expanded","enabled_event_types":[event]}),
    );
    (
        receiver::Recorder::attach(c, url, []),
        endpoint["secret"].as_str().unwrap().into(),
    )
}

fn plan_paths(plan: &Value, by_alias: bool) -> (String, String) {
    let direct = format!("/plans/{}", id(plan));
    let external = format!(
        "/plans/external_plan_id/{}",
        plan["external_plan_id"].as_str().unwrap()
    );
    if by_alias {
        (external, direct)
    } else {
        (direct, external)
    }
}

fn call(t: &Twin, method: &str, path: &str, body: Value, status: u16) -> Value {
    let r = t.call(
        path,
        Options {
            method,
            body: (!body.is_null()).then_some(body),
            ..Default::default()
        },
    );
    assert_eq!(r.status, status, "{method} {path}: {}", r.body);
    r.body
}
fn get(t: &Twin, path: &str) -> Value {
    call(t, "GET", path, Value::Null, 200)
}
fn post(t: &Twin, path: &str, body: Value) -> Value {
    call(t, "POST", path, body, 201)
}
fn put(t: &Twin, path: &str, body: Value) -> Value {
    call(t, "PUT", path, body, 200)
}
fn id(row: &Value) -> &str {
    row["id"].as_str().unwrap()
}
fn item(t: &Twin) -> String {
    id(&post(
        t,
        "/items",
        json!({"name":"Calls","metadata":{"a":"first","b":"second"}}),
    ))
    .into()
}
fn unit(item: &str, name: &str) -> Value {
    json!({"model_type":"unit","name":name,"item_id":item,"cadence":"monthly",
           "unit_config":{"unit_amount":"0.015"},"fixed_price_quantity":2,"billed_in_advance":true})
}
fn add(item: &str, name: &str) -> Value {
    json!({"price":unit(item,name)})
}

fn license_fee(item: &str, name: &str) -> Value {
    let mut fee = unit(item, name);
    fee["license_type_id"] = json!("seats");
    fee["license_allocations"] = json!([{"amount":"5","currency":"credits"}]);
    json!({"license_allocation_price":fee})
}

#[test]
fn composite_prices_retain_their_type_and_reject_metrics() {
    let c = client(None);
    let t = &c.twin;
    let item = item(t);
    let percent = json!({"model_type":"percent","name":"Fee","item_id":item,
        "cadence":"monthly","currency":"USD","percent_config":{"percent":0.08}});
    let minimum = json!({"model_type":"minimum_composite","name":"Minimum","item_id":item,
        "cadence":"monthly","currency":"USD","minimum_composite_config":{"minimum_amount":"5"}});
    for mut def in [percent, minimum] {
        let price = post(t, "/prices", def.clone());
        assert_eq!(price["price_type"], "composite_price");
        assert_eq!(get(t, &format!("/prices/{}", id(&price))), price);
        let plan = post(
            t,
            "/plans",
            json!({"name":"Fees","currency":"USD",
            "prices":[add(&item,"Base"),{"price":def}]}),
        );
        let version = get(t, &format!("/plans/{}/versions/1", id(&plan)));
        assert_eq!(version["prices"], plan["prices"]);
        assert_eq!(version["prices"][0]["price_type"], "fixed_price");
        assert_eq!(version["prices"][1]["price_type"], "composite_price");

        def["billable_metric_id"] = json!("calls");
        call(t, "POST", "/prices", def.clone(), 400);
        call(
            t,
            "POST",
            "/plans",
            json!({"name":"Invalid","currency":"USD",
            "prices":[{"price":def}]}),
            400,
        );
    }
    assert_eq!(get(t, "/prices")["data"].as_array().unwrap().len(), 2);
    assert_eq!(get(t, "/plans")["data"].as_array().unwrap().len(), 2);
}

#[test]
fn license_fee_allows_ordinary_and_eligible_unit_usage_only() {
    let c = client(None);
    let t = &c.twin;
    let item = item(t);
    let fee = license_fee(&item, "Seats");
    let usage = json!({"name":"Calls","cadence":"monthly","item_id":item,"billable_metric_id":"calls",
        "model_type":"unit","unit_config":{"unit_amount":"0.02"}});
    let mut eligible = usage.clone();
    eligible["name"] = json!("Covered calls");
    eligible["license_type_id"] = json!("seats");
    eligible["currency"] = json!("credits");
    let plan = post(
        t,
        "/plans",
        json!({"name":"Seats","currency":"USD",
        "prices":[{"price":usage},fee,{"price":eligible},add(&item,"Base")]}),
    );
    assert_eq!(plan["prices"][2]["price_type"], "usage_price");
    assert_eq!(plan["prices"][2]["license_type"]["id"], "seats");

    let mut grouped = usage.clone();
    grouped["invoice_grouping_key"] = json!("region");
    let tiered = json!({"name":"Tiered","cadence":"monthly","item_id":item,"billable_metric_id":"calls",
        "model_type":"tiered","tiered_config":{"tiers":[{"first_unit":0,"last_unit":null,"unit_amount":"1"}]}});
    let composite = json!({"name":"Fee","cadence":"monthly","item_id":item,
        "model_type":"percent","percent_config":{"percent":0.08}});
    for incompatible in [
        license_fee(&item, "More seats"),
        json!({"price":grouped}),
        json!({"price":tiered}),
        json!({"price":composite}),
    ] {
        call(
            t,
            "POST",
            "/plans",
            json!({"name":"Invalid","currency":"USD",
            "prices":[incompatible,fee]}),
            400,
        );
    }
    assert_eq!(get(t, "/plans")["data"], json!([plan]));
    // Both usage configurations remain valid on an unlicensed plan.
    post(
        t,
        "/plans",
        json!({"name":"Usage","currency":"USD",
        "prices":[{"price":grouped},{"price":tiered}]}),
    );

    for mut invalid in [unit(&item, "Missing type"), eligible] {
        invalid["license_allocations"] = json!([{"amount":"5","currency":"credits"}]);
        call(
            t,
            "POST",
            "/plans",
            json!({"name":"Invalid","currency":"USD",
            "prices":[{"license_allocation_price":invalid}]}),
            400,
        );
    }
}

#[test]
fn license_checks_apply_to_resulting_terms_and_preserve_failed_drafts() {
    license_draft(false);
    license_draft(true);
}

fn license_draft(by_alias: bool) {
    let c = client(None);
    let t = &c.twin;
    let item = item(t);
    let plan = post(
        t,
        "/plans",
        json!({"name":"Seats","external_plan_id":"seats-plan","currency":"USD",
        "prices":[license_fee(&item,"Original")]}),
    );
    let (root, alternate) = plan_paths(&plan, by_alias);
    let versions = format!("{root}/versions");
    let draft = format!("{root}/draft");
    let publish = format!("{draft}/publish");
    let original = get(t, &format!("{versions}/1"));
    let mut extra = add(&item, "Extra");
    extra["price"]["license_type_id"] = json!("seats");
    extra["price"]["external_price_id"] = json!("extra");
    call(
        t,
        "POST",
        &versions,
        json!({"version":2,"add_prices":[extra],"set_as_default":true}),
        400,
    );
    assert_eq!(t.get("/prices/external_price_id/extra").status, 404);
    missing(t, &format!("{versions}/2"));
    assert_eq!(get(t, &root), plan);

    let saved = put(t, &draft, json!({"add_prices":[extra]}));
    let mut broken = license_fee(&item, "No type");
    broken["license_allocation_price"]
        .as_object_mut()
        .unwrap()
        .remove("license_type_id");
    invalid(
        call(t, "PUT", &draft, json!({"add_prices":[broken]}), 400),
        "license_type_id",
    );
    assert_eq!(get(t, &format!("{alternate}/draft")), saved);
    invalid(
        call(t, "POST", &publish, json!({"set_as_default":true}), 400),
        "license_type_id",
    );
    assert_eq!(get(t, &draft), saved);
    missing(t, &format!("{versions}/2"));
    assert_eq!(get(t, &root)["version"], 1);
    assert_eq!(get(t, &root)["prices"], original["prices"]);
    let mut replacement = license_fee(&item, "Replacement");
    replacement["replaces_price_id"] = plan["prices"][0]["id"].clone();
    let repaired = put(t, &draft, json!({"replace_prices":[replacement]}));
    let published = post(t, &publish, json!({"set_as_default":true}));
    assert_eq!(published["prices"], repaired["prices"]);
    assert_eq!(get(t, &root)["version"], 2);
    missing(t, &draft);
    assert_eq!(get(t, &format!("{alternate}/versions/2")), published);
    assert_eq!(get(t, &format!("{versions}/1")), original);
}

#[test]
fn shared_price_keeps_its_id_after_item_archive_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("catalog.db");
    let c = client(Some(&db));
    let t = &c.twin;
    let item = item(t);
    let path = format!("/items/{item}");
    let mapping =
        |provider: &str| json!({"external_connection_name":provider,"external_entity_id":"fake"});
    put(
        t,
        &path,
        json!({"external_connections":[mapping("stripe"),mapping("anrok")]}),
    );
    let mut def = unit(&item, "Calls");
    def["external_price_id"] = json!("calls/price");
    def["currency"] = json!("USD");
    let price = post(t, "/prices", def.clone());
    assert_eq!(price["billing_mode"], "in_advance");
    let alias = "/prices/external_price_id/calls%2Fprice";
    assert_eq!(get(t, alias), price);
    call(t, "POST", "/prices", def.clone(), 400);
    call(
        t,
        "PUT",
        alias,
        json!({"unit_config":{"unit_amount":"9"}}),
        400,
    );
    put(t, alias, json!({"metadata":{"one":"1","two":"2"}}));
    let ppath = format!("/prices/{}", id(&price));
    let p = put(t, &ppath, json!({"metadata":{"two":null}}));
    assert_eq!(p["metadata"], json!({"one":"1"}));
    assert_eq!(p["unit_config"], price["unit_config"]);
    // The pinned schema rejects guide-only direct references.
    invalid(
        call(
            t,
            "POST",
            "/plans",
            json!({"name":"Invalid","currency":"USD","prices":[{"price_id":id(&price)},add(&item,"Inline")]}),
            400,
        ),
        "body.prices",
    );
    assert_eq!(get(t, "/plans")["data"], json!([]));
    call(
        t,
        "POST",
        "/plans",
        json!({"name":"Other","external_plan_id":"wrong","currency":"EUR","prices":[]}),
        400,
    );
    let mut plans = Vec::new();
    for (name, prices) in [("basic", json!([])), ("pro", json!([add(&item, "Extra")]))] {
        let plan = post(
            t,
            "/plans",
            json!({"name":name,"external_plan_id":name,"currency":"USD","prices":prices}),
        );
        assert_eq!(plan["prices"].as_array().unwrap().last().unwrap(), &p);
        plans.push(format!("/plans/{}", id(&plan)));
    }
    assert_eq!(get(t, "/prices")["data"], json!([p]));
    let row = put(
        t,
        &path,
        json!({"metadata":{"b":null},"external_connections":[mapping("netsuite")]}),
    );
    assert_eq!(row["metadata"], json!({"a":"first"}));
    assert_eq!(
        get(t, &path)["external_connections"],
        json!([mapping("netsuite")])
    );
    assert_eq!(
        put(t, &path, json!({"metadata":null}))["metadata"],
        json!({})
    );
    let archive = format!("{path}/archive");
    assert!(call(t, "POST", &archive, Value::Null, 200)["archived_at"].is_string());
    call(t, "POST", &archive, Value::Null, 400);
    def["external_price_id"] = Value::Null;
    call(t, "POST", "/prices", def, 400);
    call(
        t,
        "POST",
        "/plans",
        json!({"name":"Blocked","currency":"USD","prices":[add(&item,"New")]}),
        400,
    );
    drop(c);
    let reopened = client(Some(&db));
    let t = &reopened.twin;
    for plan in plans {
        let row = get(t, &plan);
        assert_eq!(
            row["prices"].as_array().unwrap().last().unwrap()["id"],
            price["id"]
        );
        assert_eq!(
            get(t, &format!("{plan}/versions/1"))["prices"],
            row["prices"]
        );
    }
    assert_eq!(get(t, &ppath), p);
    assert_eq!(
        get(t, "/items")["data"][0]["external_connections"],
        json!([mapping("netsuite")])
    );
    assert_eq!(
        put(t, &path, json!({"external_connections":null}))["external_connections"],
        json!([])
    );
}

#[test]
fn dimensional_batch_is_ordered_atomic_and_filtered() {
    let c = client(None);
    let t = &c.twin;
    let item_id = item(t);
    let group = post(
        t,
        "/dimensional_price_groups",
        json!({"name":"Traffic","dimensions":["region","size"],
        "external_dimensional_price_group_id":"geo","billable_metric_id":"calls"}),
    );
    let root = format!("/dimensional_price_groups/{}", id(&group));
    let alias = "/dimensional_price_groups/external_dimensional_price_group_id/geo";
    let path = format!("{root}/prices");
    let mut batch = json!({"item_id":item_id,"currency":"USD","cadence":"monthly","model_type":"tiered",
        "tiers":[{"first_unit":0,"last_unit":10},{"first_unit":10,"last_unit":null}],
        "prices":[{"name":"West","dimension_values":["west","s"],"amounts":[0.5,0.1]},
                  {"dimension_values":["east","m"],"amounts":[3]}]});
    invalid(call(t, "POST", &path, batch.clone(), 400), "amounts");
    assert_eq!(get(t, alias)["price_count"], 0);
    assert_eq!(get(t, &path)["data"], json!([]));
    batch["prices"][1]["amounts"] = json!([3, 1]);
    let data = post(t, &path, batch.clone())["data"].clone();
    assert_eq!(data.as_array().unwrap().len(), 2);
    assert_eq!(data[0]["name"], "West");
    assert_eq!(data[0]["tiered_config"]["tiers"][1]["unit_amount"], "0.1");
    assert_eq!(data[1]["tiered_config"]["tiers"][0]["unit_amount"], "3");
    assert_eq!(
        data[1]["dimensional_price_configuration"]["dimension_values"],
        json!(["east", "m"])
    );
    assert_eq!(get(t, &root)["price_count"], 2);
    assert_eq!(get(t, "/prices")["data"], json!([]));
    batch["item_id"] = json!(item(t));
    call(t, "POST", &path, batch, 400);
    let mut unit = json!({"item_id":item_id,"currency":"USD","cadence":"annual","model_type":"unit",
        "prices":[{"dimension_values":["south"],"amounts":[1]}]});
    call(t, "POST", &path, unit.clone(), 400);
    unit["prices"][0]["dimension_values"] = json!(["south", "s"]);
    assert_eq!(
        post(t, &path, unit)["data"][0]["unit_config"]["unit_amount"],
        "1"
    );
    let single = json!({"name":"North","item_id":item_id,"currency":"USD","cadence":"monthly",
        "model_type":"unit","unit_config":{"unit_amount":"1.0"},"billable_metric_id":"calls",
        "dimensional_price_configuration":{"external_dimensional_price_group_id":"geo","dimension_values":["north","s"]}});
    let one = post(t, "/prices", single);
    assert_eq!(
        one["dimensional_price_configuration"]["dimensional_price_group_id"],
        group["id"]
    );
    assert_eq!(
        put(
            t,
            alias,
            json!({"external_dimensional_price_group_id":"zones"})
        )["price_count"],
        4
    );
    missing(t, alias);
    assert_eq!(
        put(t, &root, json!({"metadata":{"key":"ok"}}))["metadata"]["key"],
        "ok"
    );
    let zones = "/dimensional_price_groups/external_dimensional_price_group_id/zones";
    assert_eq!(get(t, zones), get(t, &root));
    let edited = put(t, zones, json!({"metadata":{"key":null}}));
    assert_eq!(edited["metadata"], json!({}));
    assert_eq!(get(t, &root), edited);
    let list = get(t, "/dimensional_price_groups?billable_metric_id=calls");
    assert_eq!(list["data"][0], get(t, &root));
    assert_eq!(
        get(t, "/dimensional_price_groups?billable_metric_id=other")["data"],
        json!([])
    );
    assert_eq!(
        get(t, &format!("{path}?limit=2"))["pagination_metadata"]["has_more"],
        true
    );
    call(
        t,
        "POST",
        &format!("/items/{item_id}/archive"),
        Value::Null,
        200,
    );
    assert_eq!(get(t, &root)["price_count"], 0);
    assert_eq!(get(t, &path)["data"], json!([]));
    for status in ["archived", "all"] {
        assert_eq!(
            get(t, &format!("{path}?status={status}"))["data"]
                .as_array()
                .unwrap()
                .len(),
            4
        );
    }
    assert_eq!(get(t, &format!("/prices/{}", id(&data[0]))), data[0]);
}

#[test]
fn catalog_05_integral_version_numbers_preserve_exact_selection() {
    let c = client(None);
    let t = &c.twin;
    let item = item(t);
    let plan = post(
        t,
        "/plans",
        json!({"name":"Integral","external_plan_id":"integral","currency":"USD","prices":[add(&item,"A")]}),
    );
    let (root, alias) = plan_paths(&plan, false);
    let versions = format!("{root}/versions");
    let promote = format!("{alias}/set_default_version");
    // This fraction rounds to 2 in binary64, but is not a valid version.
    let fraction: Value = serde_json::from_str(r#"{"version":2.000000000000000001}"#).unwrap();
    call(t, "POST", &versions, fraction.clone(), 400);
    missing(t, &format!("{alias}/versions/2"));
    assert_eq!(get(t, &root), plan);

    let two = post(
        t,
        &versions,
        json!({"version":2.0,"add_prices":[add(&item,"B")],"set_as_default":false}),
    );
    assert_eq!(two["version"], 2);
    assert_eq!(get(t, &format!("{alias}/versions/2")), two);
    call(t, "POST", &promote, fraction, 400);
    assert_eq!(get(t, &root), plan);
    let exact = serde_json::from_str(r#"{"version":20e-1}"#).unwrap();
    let promoted = call(t, "POST", &promote, exact, 200);
    assert_eq!(promoted["version"], 2);
    assert_eq!(promoted["prices"], two["prices"]);
    assert_eq!(get(t, &root), promoted);
    assert_eq!(get(t, &format!("{versions}/1"))["prices"], plan["prices"]);
}

#[test]
fn replacement_draft_overlays_latest_and_leaves_default_pinned() {
    version_draft(false);
    version_draft(true);
}

fn version_draft(by_alias: bool) {
    let c = client(None);
    let t = &c.twin;
    let item = item(t);
    let plan = post(
        t,
        "/plans",
        json!({"name":"Starter","external_plan_id":"starter","currency":"USD","prices":[add(&item,"A")]}),
    );
    let (root, alternate) = plan_paths(&plan, by_alias);
    let draft = format!("{root}/draft");
    let other = format!("{alternate}/draft");
    let versions = format!("{root}/versions");
    let one = get(t, &format!("{versions}/1"));
    missing(t, &draft);
    invalid(
        call(t, "POST", &versions, json!({"version":3}), 400),
        "version",
    );
    assert_eq!(get(t, &root), plan);
    let two = post(
        t,
        &versions,
        json!({"version":2,"set_as_default":false,"add_prices":[add(&item,"B")]}),
    );
    assert_eq!(get(t, &format!("{alternate}/versions/2")), two);
    assert_eq!(get(t, &alternate)["version"], 1);
    let customer = post(
        t,
        "/customers",
        json!({"name":"Buyer","email":"buyer@example.invalid"}),
    );
    let sub = post(
        t,
        "/subscriptions",
        json!({"customer_id":id(&customer),"plan_id":id(&plan)}),
    );
    assert_eq!(sub["plan"]["version"], 1);
    let (recorder, secret) = observe(&c, "plan.version_created");
    let first = put(
        t,
        &draft,
        json!({"description":"old","add_prices":[add(&item,"C")]}),
    );
    assert_eq!(get(t, &other), first);
    assert_eq!(first["prices"].as_array().unwrap().len(), 3);
    let second = put(
        t,
        &other,
        json!({"remove_prices":[{"price_id":one["prices"][0]["id"]}]}),
    );
    assert_eq!(second["prices"], json!([two["prices"][1]]));
    assert_eq!(second["base_version"], 2);
    assert_eq!(second["plan_id"], plan["id"]);
    assert_eq!(second["description"], Value::Null);
    assert_eq!(get(t, &draft), second);
    assert_eq!(get(t, &other), second);
    assert_eq!(get(t, &root)["has_draft"], true);
    invalid(
        call(
            t,
            "POST",
            &format!("{alternate}/versions"),
            json!({"version":3}),
            400,
        ),
        "version",
    );
    assert_eq!(get(t, &draft), second);
    missing(t, &format!("{versions}/3"));
    let publish = |promote: bool| {
        t.call(
            &format!("{other}/publish"),
            Options {
                method: "POST",
                headers: &[("Idempotency-Key", "publish-v3")],
                body: Some(json!({"set_as_default":promote})),
                ..Default::default()
            },
        )
    };
    let result = publish(false);
    assert_eq!(result.status, 201);
    assert_eq!(result.headers["idempotency-key"], "publish-v3");
    assert!(!result.headers.contains_key("idempotent-replayed"));
    let three = result.body;
    assert_eq!(three["prices"], second["prices"]);
    assert_eq!(get(t, &root)["has_draft"], false);
    c.ok(json!({"op":"advance","to":"2026-03-02T23:00:00Z"}));
    let conflict = publish(true);
    assert_eq!(conflict.status, 409);
    assert_eq!(
        conflict.body,
        json!({"status":409,"type":"https://docs.withorb.com/reference/error-responses#409-resource-conflict",
        "title":"Request key already in use","detail":"Request key already in use"})
    );
    assert_eq!(get(t, &root), plan);
    let retry = publish(false);
    assert_eq!(retry.status, 201);
    assert_eq!(retry.headers["idempotent-replayed"], "true");
    assert_eq!(retry.headers["idempotency-key"], "publish-v3");
    assert_eq!(retry.body, three);
    c.ok(json!({"op":"drain","limit":500}));
    let event = recorder.next().checked(&secret);
    assert_eq!(event["type"], "plan.version_created");
    assert_eq!(event["plan"]["id"], id(&plan));
    assert_eq!(event["properties"]["plan_version_number"], 3);
    recorder.empty();
    missing(t, &format!("{versions}/4"));
    assert_eq!(three["version"], 3);
    assert_eq!(get(t, &format!("{versions}/3")), three);
    assert_eq!(get(t, &format!("{versions}/1")), one);
    assert_eq!(get(t, &root), plan);
    missing(t, &draft);
    let dropped = &first["prices"][2];
    assert_eq!(get(t, &format!("/prices/{}", id(dropped))), *dropped);
    let promote = format!("{alternate}/set_default_version");
    invalid(
        call(t, "POST", &promote, json!({"version":4}), 400),
        "version",
    );
    assert_eq!(get(t, &root), plan);
    let promoted = call(t, "POST", &promote, json!({"version":3}), 200);
    assert_eq!(promoted["version"], 3);
    assert_eq!(get(t, &root), promoted);
    assert_eq!(promoted["prices"], three["prices"]);
    invalid(
        call(t, "POST", &promote, json!({"version":4}), 400),
        "version",
    );
    assert_eq!(get(t, &root), promoted);
    let pinned = get(t, &format!("/subscriptions/{}", id(&sub)));
    assert_eq!(pinned["plan"]["version"], 1);
    assert_eq!(
        pinned["price_intervals"][0]["price"]["id"],
        one["prices"][0]["id"]
    );
    assert_eq!(
        call(
            t,
            "POST",
            &format!("{root}/set_default_version"),
            json!({"version":2}),
            200
        )["version"],
        2
    );
    let four = post(
        t,
        &format!("{alternate}/versions"),
        json!({"version":4,"set_as_default":true}),
    );
    assert_eq!(four["prices"], three["prices"]);
    assert_eq!(get(t, &alternate)["version"], 4);
    assert_eq!(get(t, &format!("{versions}/2")), two);
}

#[test]
fn invalid_publication_retains_draft_and_discard_retains_price() {
    archive_draft(false);
    archive_draft(true);
}

fn archive_draft(by_alias: bool) {
    let c = client(None);
    let t = &c.twin;
    let item = item(t);
    let plan = post(
        t,
        "/plans",
        json!({"name":"Base","external_plan_id":"plan","currency":"USD","prices":[]}),
    );
    let (root, alternate) = plan_paths(&plan, by_alias);
    let draft = format!("{root}/draft");
    let alternate = format!("{alternate}/draft");
    let group = post(
        t,
        "/dimensional_price_groups",
        json!({
        "name":"New","dimensions":["region"],"billable_metric_id":"calls"}),
    );
    let g = format!("/dimensional_price_groups/{}", id(&group));
    let mut usage = json!({"name":"Archived before publish","item_id":item,"cadence":"monthly",
        "model_type":"unit","unit_config":{"unit_amount":"0.015"},"billable_metric_id":"calls",
        "dimensional_price_configuration":{"dimensional_price_group_id":id(&group),"dimension_values":["west"]}});
    let saved = put(t, &draft, json!({"add_prices":[{"price":usage}]}));
    let added = &saved["prices"][0];
    assert_eq!(get(t, &g)["price_count"], 1);
    let active = get(t, &format!("{g}/prices"));
    assert_eq!(active["data"], json!([added]));
    c.ok(json!({"op":"advance","to":"2026-03-01T00:01:00Z"}));
    let archive = format!("/items/{item}/archive");
    let archived = call(t, "POST", &archive, Value::Null, 200);
    assert_eq!(archived["archived_at"], "2026-03-01T00:01:00Z");
    invalid(call(t, "POST", &archive, Value::Null, 400), "item_id");
    assert_eq!(get(t, &format!("/items/{item}")), archived);
    usage["currency"] = json!("USD");
    invalid(call(t, "POST", "/prices", usage, 400), "item_id");
    assert_eq!(get(t, &g)["price_count"], 0);
    assert_eq!(get(t, &format!("{g}/prices"))["data"], json!([]));
    for status in ["archived", "all"] {
        assert_eq!(get(t, &format!("{g}/prices?status={status}")), active);
    }
    invalid(
        call(
            t,
            "POST",
            &format!("{draft}/publish"),
            json!({"set_as_default":true}),
            400,
        ),
        "price_id",
    );
    assert_eq!(get(t, &alternate), saved);
    assert_eq!(get(t, &root)["has_draft"], true);
    missing(t, &format!("{root}/versions/2"));
    call(t, "DELETE", &alternate, Value::Null, 204);
    missing(t, &draft);
    assert_eq!(get(t, &format!("/prices/{}", id(added))), *added);
    assert_eq!(get(t, &root), plan);
    put(t, &alternate, json!({"description":"second draft"}));
    call(t, "DELETE", &draft, Value::Null, 204);
    call(t, "DELETE", &draft, Value::Null, 404);
    put(t, &alternate, json!({"description":"third draft"}));
    assert_eq!(
        post(
            t,
            &format!("{draft}/publish"),
            json!({"set_as_default":true})
        )["version"],
        2
    );
    assert_eq!(get(t, &root)["version"], 2);
}

#[test]
fn phase_prices_and_adjustments_follow_lineage_across_versions() {
    phase_lineage(false);
    phase_lineage(true);
}

fn phase_lineage(by_alias: bool) {
    let t = &Twin::start();
    let item = item(t);
    let mut first = unit(&item, "Intro");
    first["reference_id"] = json!("intro");
    let plan = post(
        t,
        "/plans",
        json!({"name":"Ramp","external_plan_id":"ramp","currency":"USD",
        "plan_phases":[{"order":1,"duration":2,"duration_unit":"monthly"},{"order":2,"duration":null}],
        "prices":[{"price":first,"plan_phase_order":1},{"price":unit(&item,"Regular"),"plan_phase_order":2}],
        "adjustments":[{"plan_phase_order":1,"adjustment":{"adjustment_type":"percentage_discount",
            "percentage_discount":0.2,"applies_to_price_ids":["intro"]}}]}),
    );
    let (root, alternate) = plan_paths(&plan, by_alias);
    let versions = format!("{root}/versions");
    let one = get(t, &format!("{alternate}/versions/1"));
    assert_eq!(plan["version"], 1);
    assert_eq!(one["adjustments"][0]["percentage_discount"], 0.2);
    let old = id(&plan["prices"][0]);
    let discount = id(&plan["adjustments"][0]);
    assert_eq!(plan["adjustments"][0]["applies_to_price_ids"], json!([old]));
    for i in [0, 1] {
        assert_eq!(
            plan["plan_phases"][i]["price_ids"],
            json!([plan["prices"][i]["id"]])
        );
    }
    for (phase, field) in [(2, "price_id"), (1, "applies_to_price_ids")] {
        invalid(
            call(
                t,
                "POST",
                &versions,
                json!({"version":2,"remove_prices":[{"price_id":old,"plan_phase_order":phase}]}),
                400,
            ),
            field,
        );
        missing(t, &format!("{versions}/2"));
        assert_eq!(get(t, &format!("{versions}/1")), one);
    }
    let two = post(
        t,
        &versions,
        json!({"version":2,"replace_prices":[{
        "replaces_price_id":old,"price":unit(&item,"New"),"plan_phase_order":1}]}),
    );
    let new = id(&two["prices"][0]);
    assert_ne!(old, new);
    assert_eq!(two["prices"][0]["replaces_price_id"], old);
    assert_eq!(two["adjustments"][0]["applies_to_price_ids"], json!([new]));
    assert_eq!(two["adjustments"][0]["filters"][0]["values"], json!([new]));
    assert_eq!(two["plan_phases"][0]["price_ids"], json!([new]));
    assert_eq!(two["plan_phases"][1], one["plan_phases"][1]);
    assert_eq!(two["prices"][1], one["prices"][1]);
    assert_eq!(get(t, &format!("{alternate}/versions/2")), two);
    assert_eq!(get(t, &format!("{versions}/1")), one);
    assert_eq!(get(t, &root), plan);
    let renamed = put(t, &root, json!({"name":"New ramp"}));
    assert_eq!(get(t, &alternate), renamed);
    assert_eq!(renamed["name"], "New ramp");
    let three = post(
        t,
        &versions,
        json!({"version":3,"replace_adjustments":[{
        "replaces_adjustment_id":discount,"plan_phase_order":1,"adjustment":{"adjustment_type":"minimum",
            "minimum_amount":"4.00","item_id":item,"currency":"USD","applies_to_all":true}}]}),
    );
    let min = &three["adjustments"][0];
    assert_eq!(min["replaces_adjustment_id"], discount);
    assert_eq!(min["prorated"], true);
    let four = post(
        t,
        &versions,
        json!({"version":4,"set_as_default":true,
        "remove_adjustments":[{"adjustment_id":min["id"],"plan_phase_order":1}],
        "remove_prices":[{"price_id":new,"plan_phase_order":1}],
        "add_adjustments":[{"plan_phase_order":2,"adjustment":{"adjustment_type":"maximum",
            "maximum_amount":"12","filters":[{"field":"currency","operator":"includes","values":["USD"]}]}}]}),
    );
    assert_eq!(four["prices"], json!([plan["prices"][1]]));
    assert_eq!(four["adjustments"][0]["maximum_amount"], "12");
    assert_eq!(four["plan_phases"][0]["price_ids"], json!([]));
    assert_eq!(get(t, &format!("{versions}/2")), two);
    assert_eq!(get(t, &root)["prices"], four["prices"]);
    assert_eq!(get(t, &alternate)["name"], "New ramp");
}

#[test]
fn aliases_filters_metadata_and_creation_boundaries() {
    let c = client(None);
    let t = &c.twin;
    let mut body = json!({"name":"First","currency":"USD","external_plan_id":"first","billing_entity_id":"seller","prices":[]});
    let first = post(t, "/plans", body.clone());
    let root = format!("/plans/{}", id(&first));
    let alias = "/plans/external_plan_id/first";
    call(t, "PUT", &root, json!({"name":""}), 400);
    call(t, "PUT", alias, json!({"billing_entity_id":"unknown"}), 400);
    assert_eq!(get(t, &root), first);
    put(
        t,
        alias,
        json!({"name":"Edited","description":"base","metadata":{"k":"v"}}),
    );
    assert_eq!(
        put(t, &root, json!({"billing_entity_id":null}))["billing_entity_id"],
        Value::Null
    );
    c.ok(json!({"op":"advance","to":"2026-03-02T00:00:00Z"}));
    body["status"] = json!("draft");
    let draft = post(t, "/plans", body.clone());
    assert_eq!(get(t, alias)["name"], "Edited");
    assert_eq!(get(t, "/plans?status=draft")["data"], json!([draft]));
    assert_eq!(
        get(t, "/plans?created_at%5Bgt%5D=2026-03-01T00:00:00Z")["data"],
        json!([draft])
    );
    body["status"] = json!("active");
    let latest = post(t, "/plans", body);
    assert_eq!(get(t, alias), latest);
    let changed = put(t, alias, json!({"external_plan_id":"two/three"}));
    assert_eq!(get(t, "/plans/external_plan_id/two%2Fthree"), changed);
    assert_eq!(get(t, alias)["metadata"], json!({"k":"v"}));
    assert_eq!(
        get(t, "/plans?created_at%5Blte%5D=2026-03-01T00:00:00Z")["data"],
        json!([get(t, &root)])
    );
    let page = get(t, "/plans?limit=1&status=active");
    assert_eq!(page["data"], json!([changed]));
    assert_eq!(
        get(
            t,
            "/plans?created_at%5Bgte%5D=2026-03-02T00:00:00Z&status=active"
        )["data"],
        json!([changed])
    );
    assert_eq!(
        get(t, "/plans?created_at%5Blt%5D=2026-03-02T00:00:00Z")["data"],
        json!([get(t, &root)])
    );
    let cursor = page["pagination_metadata"]["next_cursor"].as_str().unwrap();
    let page2 = get(t, &format!("/plans?status=active&cursor={cursor}"));
    assert_eq!(page2["data"], json!([get(t, &root)]));
    assert_eq!(t.get(&format!("/plans?cursor={cursor}")).status, 400);
}

#[test]
fn metric_cycle_allocation_and_transaction_boundaries() {
    let c = client(None);
    let t = &c.twin;
    let item = item(t);
    let mut usage = json!({"item_id":item,"billable_metric_id":"unknown","name":"Calls","currency":"USD",
        "cadence":"custom","billing_cycle_configuration":{"duration":2,"duration_unit":"day"},
        "model_type":"unit","unit_config":{"unit_amount":"0.001"}});
    call(t, "POST", "/prices", usage.clone(), 400);
    usage["billable_metric_id"] = json!("metric_synthetic");
    let preview = t.call(
        "/prices",
        Options {
            method: "POST",
            body: Some(usage.clone()),
            headers: &[("Dry-Run", "True")],
            ..Default::default()
        },
    );
    assert_eq!(preview.status, 201);
    assert_eq!(get(t, "/prices")["data"], json!([]));
    let price = post(t, "/prices", usage.clone());
    assert_eq!(price, preview.body);
    assert_eq!(price["price_type"], "usage_price");
    assert_eq!(price["billing_cycle_configuration"]["duration"], 2);
    usage["billing_cycle_configuration"] = Value::Null;
    call(t, "POST", "/prices", usage, 400);
    let plan = post(
        t,
        "/plans",
        json!({"name":"Seats","currency":"USD","prices":[
            license_fee(&item,"Licensed"),
            {"allocation_price":{"amount":"8","currency":"credits","cadence":"monthly","expires_at_end_of_cadence":true}}
        ]}),
    );
    assert_eq!(plan["prices"][0]["license_type"]["id"], "seats");
    assert_eq!(
        plan["prices"][1]["credit_allocation"]["allows_rollover"],
        false
    );
    assert_eq!(get(t, "/prices")["data"], json!([price]));
    let mut keyed = unit(&item, "Attempt");
    keyed["external_price_id"] = json!("attempt");
    call(
        t,
        "POST",
        "/plans",
        json!({"name":"Fail","currency":"USD","prices":[{"price":keyed},{}]}),
        400,
    );
    assert_eq!(t.get("/prices/external_price_id/attempt").status, 404);
    call(
        t,
        "POST",
        "/plans",
        json!({"name":"Bad phases","currency":"USD","prices":[],
        "plan_phases":[{"order":1,"duration":1,"duration_unit":"monthly"}]}),
        400,
    );
}

#[test]
fn dimensional_dry_run_rollback_tiny_rates_and_checkpoint() {
    let c = client(None);
    let t = &c.twin;
    let item = item(t);
    let groups = "/dimensional_price_groups";
    let make_group = |alias: &str| {
        json!({"name":"Tiny","dimensions":["region"],
        "external_dimensional_price_group_id":alias,"billable_metric_id":"metric_synthetic"})
    };
    let g = post(t, groups, make_group("first"));
    duplicate(call(t, "POST", groups, make_group("first"), 400));
    assert_eq!(get(t, groups)["data"], json!([g]));
    let other = post(t, groups, make_group("second"));
    let root = format!("{groups}/{}", id(&g));
    let path = format!("{root}/prices");
    call(
        t,
        "PUT",
        &root,
        json!({"external_dimensional_price_group_id":"second"}),
        400,
    );
    assert_eq!(get(t, &root), g);
    let page = get(t, "/dimensional_price_groups?limit=1");
    let cursor = page["pagination_metadata"]["next_cursor"].as_str().unwrap();
    let next = get(t, &format!("{groups}?cursor={cursor}"));
    assert_ne!(page["data"][0], next["data"][0]);
    assert!([g.clone(), other].contains(&next["data"][0]));
    let batch = json!({"item_id":item,"currency":"USD","cadence":"monthly","model_type":"unit",
        "prices":[{"dimension_values":["green"],"amounts":[0.00000001]}]});
    let preview = t.call(
        &path,
        Options {
            method: "POST",
            body: Some(batch.clone()),
            headers: &[("Dry-Run", "True")],
            ..Default::default()
        },
    );
    assert_eq!(preview.status, 201);
    assert_eq!(get(t, &root), g);
    c.ok(json!({"op":"checkpoint","label":"group"}));
    let actual = post(t, &path, batch.clone());
    assert_eq!(actual, preview.body);
    assert_eq!(
        actual["data"][0]["unit_config"]["unit_amount"],
        "0.00000001"
    );
    assert_eq!(get(t, &root)["price_count"], 1);
    c.ok(json!({"op":"restore","label":"group"}));
    assert_eq!(get(t, &root), g);
    assert_eq!(post(t, &path, batch.clone()), actual);
    // Duplicate tuples are unresolved on hosted Orb. Locally they get distinct IDs.
    let duplicate = post(t, &path, batch);
    assert_ne!(duplicate["data"][0]["id"], actual["data"][0]["id"]);
    assert_eq!(get(t, &root)["price_count"], 2);
    let rows = get(t, &path);
    for expected in [actual, duplicate] {
        assert!(
            rows["data"]
                .as_array()
                .unwrap()
                .contains(&expected["data"][0])
        );
    }
}

#[test]
fn catalog_01_item_connections_and_metadata_replay() {
    let tape = serde_json::from_str(include_str!("parity/41/items.json")).unwrap();
    let path = "/items/{{calls}}";
    let create = |body: Value| {
        json!({"method":"POST","account":"synthetic","target":"/items",
        "headers":{"idempotency-key":"calls-item"},"body":body})
    };
    let calls = create(json!({"name":"Calls","metadata":{"a":"1","b":"2"}}));
    let read =
        |target: &str| json!({"method":"GET","account":"synthetic","headers":{},"target":target});
    let edit = |body: Value| json!({"method":"PUT","account":"synthetic","headers":{},"target":path,"body":body});
    let stripe = json!({"external_connection_name":"stripe","external_entity_id":"inert-stripe"});
    let anrok = json!({"external_connection_name":"anrok","external_entity_id":"inert-anrok"});
    let requests = [
        (
            0,
            json!({"method":"POST","account":"synthetic","headers":{},"target":"/items","body":{"name":"Storage"}}),
        ),
        (1, calls.clone()),
        (2, calls),
        (2, create(json!({"name":"Changed"}))),
        (2, read(path)),
        (3, edit(json!({"external_connections":[stripe,anrok]}))),
        (3, read(path)),
        (
            4,
            edit(json!({"external_connections":[anrok],"metadata":{"a":null}})),
        ),
        (4, read(path)),
        (
            5,
            edit(json!({"external_connections":null,"metadata":null})),
        ),
        (5, read(path)),
        (6, read("/items")),
    ];
    let replies = strict::replay("catalog-items", &tape, &requests).unwrap();
    assert_eq!(replies[1]["body"], replies[4]["body"]);
    assert_eq!(
        replies[11]["body"]["data"],
        json!([replies[10]["body"], replies[0]["body"]])
    );
}

#[test]
fn catalog_03_exact_dimensional_rates_and_boundaries() {
    let c = client(None);
    let t = &c.twin;
    let item = item(t);
    let group = post(
        t,
        "/dimensional_price_groups",
        json!({
        "name":"Precision","dimensions":["region"],"billable_metric_id":"calls"}),
    );
    let path = format!("/dimensional_price_groups/{}/prices", id(&group));
    let rate: Value = serde_json::from_str("1.234567890123456789e-9").unwrap();
    let mut batch = json!({"item_id":item,"currency":"USD","cadence":"monthly","model_type":"tiered",
        "tiers":[{"first_unit":0,"last_unit":9007199254740992_u64},
                 {"first_unit":9007199254740993_u64,"last_unit":null}],
        "prices":[{"dimension_values":["west"],"amounts":[rate,1]}]});
    // Adjacent integers above 2^53 must not compare equal.
    invalid(call(t, "POST", &path, batch.clone(), 400), "first_unit");
    assert_eq!(get(t, &path)["data"], json!([]));
    batch["tiers"][1]["first_unit"] = batch["tiers"][0]["last_unit"].clone();
    let prices = post(t, &path, batch);
    assert_eq!(
        prices["data"][0]["tiered_config"]["tiers"][0]["unit_amount"],
        "0.000000001234567890123456789"
    );
    assert_eq!(get(t, &path)["data"], prices["data"]);
}

#[test]
fn catalog_03_subscription_override_stays_out_of_group() {
    let c = client(None);
    let t = &c.twin;
    let item = item(t);
    let group = post(
        t,
        "/dimensional_price_groups",
        json!({
        "name":"Traffic","dimensions":["region"],"billable_metric_id":"calls"}),
    );
    let root = format!("/dimensional_price_groups/{}", id(&group));
    let path = format!("{root}/prices?status=all");
    let mut usage = json!({"name":"West","item_id":item,"cadence":"monthly",
        "model_type":"unit","unit_config":{"unit_amount":"0.015"},"billable_metric_id":"calls",
        "dimensional_price_configuration":{"dimensional_price_group_id":id(&group),"dimension_values":["west"]}});
    let plan = post(
        t,
        "/plans",
        json!({"name":"Standard","currency":"USD","prices":[{"price":usage}]}),
    );
    let published = &plan["prices"][0];
    assert_eq!(get(t, &path)["data"], json!([published]));
    let customer = post(
        t,
        "/customers",
        json!({"name":"Buyer","email":"buyer@example.invalid"}),
    );
    usage["unit_config"]["unit_amount"] = json!("0.01");
    let sub = post(
        t,
        "/subscriptions",
        json!({"customer_id":id(&customer),"plan_id":id(&plan),
        "replace_prices":[{"replaces_price_id":id(published),"price":usage}]}),
    );
    let interval = &sub["price_intervals"][0]["price"];
    assert_ne!(id(interval), id(published));
    assert_eq!(interval["unit_config"]["unit_amount"], "0.01");
    assert_eq!(get(t, &root)["price_count"], 1);
    assert_eq!(get(t, &path)["data"], json!([published]));
    assert_eq!(
        get(t, &format!("/prices/{}", id(interval)))["unit_config"],
        interval["unit_config"]
    );
    call(
        t,
        "POST",
        &format!("/items/{item}/archive"),
        Value::Null,
        200,
    );
    assert_eq!(get(t, &root)["price_count"], 0);
    assert_eq!(
        get(t, &format!("{root}/prices?status=archived"))["data"],
        json!([published])
    );
}

#[test]
fn catalog_02_standalone_price_edits_preserve_terms_and_emit_once() {
    let c = client(None);
    let t = &c.twin;
    let item = item(t);
    let (recorder, secret) = observe(&c, "price.edited");
    let def = json!({"model_type":"unit","name":"Calls","item_id":item,"cadence":"monthly",
        "unit_config":{"unit_amount":"0.015"},"fixed_price_quantity":2,"currency":"USD","external_price_id":"calls"});
    let price = post(t, "/prices", def.clone());
    let path = format!("/prices/{}", id(&price));
    let alias = "/prices/external_price_id/calls";
    let check = |row: &Value| {
        assert_eq!(get(t, &path), *row);
        assert_eq!(get(t, alias), *row);
        assert_eq!(get(t, "/prices")["data"], json!([row]));
        assert_eq!(row["unit_config"], def["unit_config"]);
        assert_eq!(row["currency"], "USD");
        assert_eq!(row["fixed_price_quantity"], 2);
        assert_eq!(id(row), id(&price));
    };
    check(&price);
    duplicate(call(t, "POST", "/prices", def.clone(), 400));
    check(&price);
    for url in [alias, path.as_str()] {
        invalid(
            call(
                t,
                "PUT",
                url,
                json!({"metadata":{"lost":"yes"},"unit_config":{"unit_amount":"8"}}),
                400,
            ),
            "body",
        );
        check(&price);
    }
    c.ok(json!({"op":"drain","limit":500}));
    recorder.empty();
    let changes = json!({"metadata":{"a":"1"}});
    let tagged = put(t, alias, changes.clone());
    check(&tagged);
    assert_eq!(put(t, &path, changes), tagged);
    check(&tagged);
    c.ok(json!({"op":"drain","limit":500}));
    let event = recorder.next().checked(&secret);
    assert_eq!(event["type"], "price.edited");
    assert_eq!(event["price"], tagged);
    assert_eq!(
        event["properties"]["previous_attributes"],
        json!({"metadata":{}})
    );
    recorder.empty();
    let cleared = put(t, &path, json!({"metadata":null}));
    assert_eq!(cleared, price);
    check(&price);
    c.ok(json!({"op":"drain","limit":500}));
    let event = recorder.next().checked(&secret);
    assert_eq!(event["price"], price);
    assert_eq!(
        event["properties"]["previous_attributes"]["metadata"],
        tagged["metadata"]
    );
    recorder.empty();
}
