//! Synthetic catalog scenarios through the production HTTP listener and SQLite.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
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
    let c = client(None);
    let t = &c.twin;
    let item = item(t);
    let plan = post(
        t,
        "/plans",
        json!({"name":"Seats","currency":"USD",
        "prices":[license_fee(&item,"Original")]}),
    );
    let root = format!("/plans/{}", id(&plan));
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
    assert_eq!(t.get(&format!("{versions}/2")).status, 404);
    assert_eq!(get(t, &root), plan);

    let saved = put(t, &draft, json!({"add_prices":[extra]}));
    call(t, "POST", &publish, json!({"set_as_default":true}), 400);
    assert_eq!(get(t, &draft), saved);
    assert_eq!(t.get(&format!("{versions}/2")).status, 404);
    assert_eq!(get(t, &root)["version"], 1);
    let mut replacement = license_fee(&item, "Replacement");
    replacement["replaces_price_id"] = plan["prices"][0]["id"].clone();
    let repaired = put(t, &draft, json!({"replace_prices":[replacement]}));
    let published = post(t, &publish, json!({"set_as_default":true}));
    assert_eq!(published["prices"], repaired["prices"]);
    assert_eq!(get(t, &root)["version"], 2);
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
    call(
        t,
        "POST",
        "/plans",
        json!({"name":"Invalid","currency":"USD","prices":[{"price_id":id(&price)}]}),
        400,
    );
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
    call(t, "POST", &path, batch.clone(), 400);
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
    assert_eq!(t.get(alias).status, 404);
    assert_eq!(
        put(t, &root, json!({"metadata":{"key":"ok"}}))["metadata"]["key"],
        "ok"
    );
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
fn replacement_draft_overlays_latest_and_leaves_default_pinned() {
    let t = &Twin::start();
    let item = item(t);
    let plan = post(
        t,
        "/plans",
        json!({"name":"Starter","external_plan_id":"starter","currency":"USD","prices":[add(&item,"A")]}),
    );
    let root = format!("/plans/{}", id(&plan));
    let alias = "/plans/external_plan_id/starter";
    let draft = format!("{root}/draft");
    let other = format!("{alias}/draft");
    let versions = format!("{root}/versions");
    let one = get(t, &format!("{versions}/1"));
    assert_eq!(t.get(&draft).status, 404);
    call(t, "POST", &versions, json!({"version":3}), 400);
    let two = post(
        t,
        &versions,
        json!({"version":2,"add_prices":[add(&item,"B")]}),
    );
    assert_eq!(get(t, &format!("{alias}/versions/2")), two);
    assert_eq!(get(t, alias)["version"], 1);
    let first = put(
        t,
        &draft,
        json!({"description":"old","add_prices":[add(&item,"C")]}),
    );
    let second = put(
        t,
        &other,
        json!({"description":"new","remove_prices":[{"price_id":one["prices"][0]["id"]}]}),
    );
    assert_eq!(second["prices"], json!([two["prices"][1]]));
    assert_eq!(second["base_version"], 2);
    assert_eq!(get(t, &draft), second);
    assert_eq!(get(t, &other), second);
    assert_eq!(get(t, &root)["has_draft"], true);
    call(
        t,
        "POST",
        &format!("{alias}/versions"),
        json!({"version":3}),
        400,
    );
    let three = post(t, &format!("{other}/publish"), Value::Null);
    assert_eq!(three["version"], 3);
    assert_eq!(get(t, &format!("{versions}/3")), three);
    assert_eq!(get(t, &format!("{versions}/1")), one);
    assert_eq!(get(t, &root), plan);
    assert_eq!(t.get(&draft).status, 404);
    let dropped = &first["prices"][2];
    assert_eq!(get(t, &format!("/prices/{}", id(dropped))), *dropped);
    let promote = format!("{alias}/set_default_version");
    call(t, "POST", &promote, json!({"version":4}), 400);
    assert_eq!(
        call(t, "POST", &promote, json!({"version":3}), 200)["version"],
        3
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
        &format!("{alias}/versions"),
        json!({"version":4,"set_as_default":true}),
    );
    assert_eq!(four["prices"], three["prices"]);
    assert_eq!(get(t, alias)["version"], 4);
    assert_eq!(get(t, &format!("{versions}/2")), two);
}

#[test]
fn invalid_publication_retains_draft_and_discard_retains_price() {
    let c = client(None);
    let t = &c.twin;
    let item = item(t);
    let plan = post(
        t,
        "/plans",
        json!({"name":"Base","external_plan_id":"plan","currency":"USD","prices":[]}),
    );
    let root = format!("/plans/{}", id(&plan));
    let draft = format!("{root}/draft");
    let alias = "/plans/external_plan_id/plan/draft";
    let saved = put(
        t,
        &draft,
        json!({"add_prices":[add(&item,"Archived before publish")]}),
    );
    let added = &saved["prices"][0];
    call(
        t,
        "POST",
        &format!("/items/{item}/archive"),
        Value::Null,
        200,
    );
    call(
        t,
        "POST",
        &format!("{draft}/publish"),
        json!({"set_as_default":true}),
        400,
    );
    assert_eq!(get(t, alias), saved);
    assert_eq!(t.get(&format!("{root}/versions/2")).status, 404);
    call(t, "DELETE", alias, Value::Null, 204);
    assert_eq!(t.get(&draft).status, 404);
    assert_eq!(get(t, &format!("/prices/{}", id(added))), *added);
    assert_eq!(get(t, &root), plan);
    put(t, alias, json!({"description":"second draft"}));
    call(t, "DELETE", &draft, Value::Null, 204);
    call(t, "DELETE", &draft, Value::Null, 404);
    put(t, alias, json!({"description":"third draft"}));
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
    let t = &Twin::start();
    let item = item(t);
    let mut first = unit(&item, "Intro");
    first["reference_id"] = json!("intro");
    let plan = post(
        t,
        "/plans",
        json!({"name":"Ramp","currency":"USD",
        "plan_phases":[{"order":1,"duration":2,"duration_unit":"monthly"},{"order":2,"duration":null}],
        "prices":[{"price":first,"plan_phase_order":1},{"price":unit(&item,"Regular"),"plan_phase_order":2}],
        "adjustments":[{"plan_phase_order":1,"adjustment":{"adjustment_type":"percentage_discount",
            "percentage_discount":0.2,"applies_to_price_ids":["intro"]}}]}),
    );
    let root = format!("/plans/{}", id(&plan));
    let versions = format!("{root}/versions");
    let old = id(&plan["prices"][0]);
    let discount = id(&plan["adjustments"][0]);
    assert_eq!(plan["adjustments"][0]["applies_to_price_ids"], json!([old]));
    for i in [0, 1] {
        assert_eq!(
            plan["plan_phases"][i]["price_ids"],
            json!([plan["prices"][i]["id"]])
        );
    }
    call(
        t,
        "POST",
        &versions,
        json!({"version":2,"remove_prices":[{"price_id":old,"plan_phase_order":2}]}),
        400,
    );
    call(
        t,
        "POST",
        &versions,
        json!({"version":2,"remove_prices":[{"price_id":old,"plan_phase_order":1}]}),
        400,
    );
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
    assert_eq!(get(t, &root), plan);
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
    assert_eq!(post(t, &path, batch), actual);
}
