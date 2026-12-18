//! Synthetic account and customer gateway fixtures. All public operations
//! go through Hyper, the pinned validators and the SQLite dispatcher.
#[allow(dead_code)]
#[path = "ledger/server.rs"]
mod billing;
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[allow(dead_code)]
#[path = "customers/server.rs"]
mod server;

use common::{KEY, Options};
use orb_twin::customers::{gateways, portal};
use orb_twin::{http, runtime};
use serde_json::{Value, json};
use server::{Server, path, problem};
include!(concat!(env!("OUT_DIR"), "/routes.rs"));

const E: &str = "/account/billing_entities";
const G: &str = "/account/payment_gateway_connections";
const EX: &str = "/account/billing_entities/external_billing_entity_id/s%2F%252F%2B%3F";
const CX: &str = "/customers/external_customer_id/c%2F%252F%2B%3F";
const MAP: &str = "payment_gateway_connections";
const CONN: &str = "payment_gateway_connection_id";
const DEFAULT: &str = "default_payment_gateway_connection_id";

fn call(s: &Server, method: &str, url: &str, body: Value, expected: u16) -> Value {
    let reply = s.send(method, url, body, &[]);
    assert_eq!(reply.status, expected, "{method} {url}");
    reply.body
}
fn get(s: &Server, url: &str) -> Value {
    call(s, "GET", url, Value::Null, 200)
}
fn post(s: &Server, url: &str, body: Value) -> Value {
    call(s, "POST", url, body, 201)
}
fn action(s: &Server, url: &str) -> Value {
    call(s, "POST", url, Value::Null, 200)
}
fn seller() -> Value {
    json!({"name":"A","legal_name":"Alpha","address":{"country":"DE","line1":"Street"},
    "invoice_settings":{"memo":"Local"},"external_billing_entity_id":"s/%2F+?",
    "tax_registrations":[{"code":"DE VAT","value":"synthetic"}]})
}
fn customer(s: &Server) -> Value {
    s.create(json!({"external_customer_id":"c/%2F+?"}))
}
fn id(row: &Value) -> &str {
    row["id"].as_str().unwrap()
}
fn default(s: &Server) -> Value {
    get(s, E)["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["is_default"] == true)
        .unwrap()
        .clone()
}
fn stripes(s: &Server) -> Vec<Value> {
    get(s, &format!("{G}?provider_type=stripe"))["data"]
        .as_array()
        .unwrap()
        .clone()
}
fn link(g: &Value) -> Value {
    json!({"payment_gateway_connection_id":g["id"],"payment_provider_type":g["provider_type"]})
}
fn versions(s: &Server, row: &Value) -> Vec<Value> {
    let mut result = vec![];
    s.seed(|state| {
        result = state.resources[&format!("seller.versions.{}", id(row))]
            .as_array()
            .unwrap()
            .clone()
    });
    result
}

#[test]
fn seller_permissions_versions_alias_replacement_and_restoration() {
    let s = Server::new(
        None,
        "synthetic",
        "test",
        json!({"keys":[KEY,"twin-writer"],"permissions":{
        "twin-writer":{"resources":{"billing_entities":"write","customers":"write"}}}}),
    );
    let initial = default(&s);
    let account = format!("{E}/{}", id(&initial));
    problem(
        s.send("POST", &format!("{account}/archive"), Value::Null, &[]),
        400,
        "constraint-violation",
    );
    let writer = |method, url: &str, body| {
        s.call(
            url,
            Options {
                method,
                key: Some("twin-writer"),
                body,
                ..Default::default()
            },
        )
    };
    let forbidden = |reply: common::Reply| {
        assert_eq!(reply.status, 403);
        assert_eq!(reply.body["status"], 403);
        assert_eq!(reply.body["type"], "about:blank");
    };
    let initial_page = get(&s, E);
    let allowed = writer("GET", E, None);
    assert_eq!(allowed.status, 200);
    assert_eq!(allowed.body, initial_page);
    forbidden(writer("GET", G, None));
    forbidden(writer("POST", E, Some(seller())));
    assert_eq!(get(&s, E), initial_page);
    let row = post(&s, E, seller());
    let created_page = get(&s, E);
    let by_id = format!("{E}/{}", id(&row));
    assert_eq!(get(&s, EX), row);
    assert_eq!(row["tax_registrations"][0]["applies_to"], Value::Null);
    forbidden(writer("PUT", EX, Some(json!({"name":"forbidden"}))));
    forbidden(writer("POST", &format!("{by_id}/archive"), None));
    assert_eq!(get(&s, E), created_page);
    problem(
        s.send("POST", E, seller(), &[]),
        400,
        "duplicate-resource-creation",
    );
    assert_eq!(get(&s, E), created_page);
    let history = versions(&s, &row);
    assert_eq!(history.len(), 1);
    let memo = call(
        &s,
        "PUT",
        EX,
        json!({"invoice_settings":{"memo":null}}),
        200,
    );
    assert!(memo["invoice_settings"]["memo"].is_null());
    assert_eq!(versions(&s, &row), history);
    let patch = json!({"name":"B","address":{"country":"CA"},"tax_registrations":[{"code":"CA QST","value":"fixture"}]});
    let edited = call(&s, "PUT", &by_id, patch.clone(), 200);
    assert_eq!(edited["legal_name"], "Alpha");
    assert_eq!(edited["address"]["line1"], Value::Null);
    assert_eq!(
        edited["tax_registrations"],
        json!([{"code":"CA QST","value":"fixture","applies_to":null}])
    );
    assert_eq!(call(&s, "PUT", EX, patch, 200), edited);
    let history = versions(&s, &row);
    assert_eq!(history.len(), 2);
    assert_eq!(history[0]["name"], "A");
    assert_eq!(history[0]["is_current"], false);
    assert_eq!(history[1]["version_number"], 2);
    assert_eq!(history[1]["is_current"], true);
    assert_ne!(id(&history[0]), id(&history[1]));
    let events = s.events();
    assert_eq!(events.len(), 3);
    assert_eq!(events[0]["type"], "billing_entity.created");
    assert_eq!(
        events[2]["properties"]["previous_attributes"],
        json!({"name":"A","address":row["address"],"tax_registrations":row["tax_registrations"]})
    );
    let archived = action(&s, &format!("{EX}/archive"));
    assert_eq!(action(&s, &format!("{by_id}/archive")), archived);
    assert_eq!(
        get(&s, &format!("{E}?status=archived"))["data"],
        json!([archived])
    );
    assert_eq!(
        get(&s, &format!("{E}?status=active"))["data"],
        json!([initial])
    );
    forbidden(writer("POST", &format!("{EX}/unarchive"), None));
    problem(
        s.send("PUT", EX, json!({"name":"blocked"}), &[]),
        400,
        "constraint-violation",
    );
    let c = customer(&s);
    let assign = json!({"billing_entity_id":row["id"]});
    problem(
        s.edit(&path(&c), assign.clone()),
        400,
        "constraint-violation",
    );
    assert!(get(&s, CX)["billing_entity_id"].is_null());
    assert_eq!(get(&s, &by_id), archived);
    assert_eq!(action(&s, &format!("{by_id}/unarchive")), edited);
    assert_eq!(action(&s, &format!("{EX}/unarchive")), edited);
    assert_eq!(versions(&s, &row), history);
    assert_eq!(s.events()[3]["type"], "billing_entity.archived");
    assert_eq!(s.events().len(), 5);
    assert_eq!(s.edit(&path(&c), assign).status, 200);
    let restored = call(&s, "PUT", EX, json!({"name":"restored"}), 200);
    assert_eq!(get(&s, &by_id), restored);
    assert_eq!(versions(&s, &row).len(), 3);
}

#[test]
fn busy_connection_rolls_back_rename_removals_history_and_customer_mappings() {
    let s = Server::start();
    let original = default(&s);
    let url = format!("{E}/{}", id(&original));
    let c = customer(&s);
    let maps = format!("{CX}/{MAP}");
    let links = original[MAP].as_array().unwrap();
    let busy = links[2][CONN].as_str().unwrap();
    let mapped = post(
        &s,
        &maps,
        json!({CONN:links[0][CONN],"provider_customer_id":"existing"}),
    );
    // Both connections will be removed. The second must never become
    // effective for this customer during the replacement.
    let unlinked = s.create(json!({}));
    let other_maps = format!("{}/{MAP}", path(&unlinked));
    post(&s, &other_maps, json!({CONN:links[0][CONN]}));
    post(
        &s,
        &other_maps,
        json!({CONN:busy,"provider_customer_id":"standby"}),
    );
    // This customer's standby survives. Removing the cleared default must
    // not opt them back into collection when that standby takes over.
    let opted_out = path(&s.create(json!({})));
    let retained = format!("{opted_out}/{MAP}");
    post(
        &s,
        &retained,
        json!({CONN:busy,"provider_customer_id":"first"}),
    );
    post(
        &s,
        &retained,
        json!({CONN:links[1][CONN],"provider_customer_id":"next"}),
    );
    assert_eq!(
        s.edit(&opted_out, json!({"auto_collection":false})).status,
        200
    );
    call(
        &s,
        "PUT",
        &format!("{retained}/{busy}"),
        json!({"provider_customer_id":null}),
        200,
    );
    let before = get(&s, &opted_out);
    assert!(before["payment_provider_id"].is_null());
    let histories = versions(&s, &original);
    let events = s.events();
    let gateways = get(&s, G);
    let keep = get(&s, &format!("{G}/{}", links[1][CONN].as_str().unwrap()));
    let patch = json!({"name":"New","legal_name":"New Seller",MAP:[link(&keep)]});
    s.seed(|state| {
        state
            .resources
            .insert(format!("gateway.busy.{busy}"), json!(true));
    });
    problem(
        s.send("PUT", &url, patch.clone(), &[]),
        400,
        "constraint-violation",
    );
    assert_eq!(get(&s, &url), original);
    assert_eq!(get(&s, G), gateways);
    assert_eq!(get(&s, &maps)[MAP], json!([mapped]));
    assert_eq!(get(&s, &path(&c))["payment_provider_id"], "existing");
    assert!(get(&s, &opted_out) == before);
    assert_eq!(versions(&s, &original), histories);
    assert_eq!(s.events(), events);
    s.seed(|state| {
        state.resources.remove(&format!("gateway.busy.{busy}"));
    });
    let updated = call(&s, "PUT", &url, patch, 200);
    assert_eq!(updated["name"], "New");
    assert_eq!(updated[DEFAULT], keep["id"]);
    assert_eq!(updated[MAP].as_array().unwrap().len(), 1);
    assert_eq!(get(&s, &maps)[MAP], json!([]));
    assert_eq!(get(&s, &other_maps)[MAP], json!([]));
    assert!(get(&s, &path(&unlinked)) == unlinked);
    let after = get(&s, &opted_out);
    assert_eq!(after["payment_provider_id"], "next");
    assert_eq!(after["auto_collection"], false);
    assert!(get(&s, &path(&c))["payment_provider_id"].is_null());
    problem(s.get(&format!("{G}/{busy}")), 404, "resource-not-found");
    assert_eq!(get(&s, G)["data"][0]["is_default"], true);
    assert_eq!(versions(&s, &original).len(), 2);
    assert_eq!(
        s.events().last().unwrap()["properties"]["previous_attributes"][MAP],
        original[MAP]
    );
}

// SELLERS-04. Exercise the guard through the payment simulator, independently
// of the injected busy flag. A connection can have multiple attempts in flight.
#[test]
fn seller_disconnect_waits_for_the_last_processing_invoice() {
    let s = billing::Server::configured(
        None,
        json!({"providers":{
            "payments":{"outcomes":{"pm_a":["processing"]}},
            "stripe":{"methods":{"acct_a":{"cus_a":[{"external_payment_method_id":"pm_a",
                "payment_method_type":"card","default":true}]}}}
        }}),
    );
    let c = s.customer("buyer");
    let maps = format!("{c}/{MAP}");
    let original = s.get(E)["data"][0].clone();
    let seller_url = format!("{E}/{}", id(&original));
    let busy = original[DEFAULT].as_str().unwrap();
    let gateways = s.get(G);
    let keep = gateways["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["external_account_id"] == "acct_b")
        .unwrap();
    s.post(&maps, json!({CONN:busy,"provider_customer_id":"cus_a"}));
    let mut standby = s.post(
        &maps,
        json!({CONN:keep["id"],"provider_customer_id":"cus_b"}),
    );
    let mappings = s.get(&maps);
    s.call("PUT", &c, json!({"auto_collection":false}), &[], 200);
    s.call(
        "POST",
        &format!("{c}/sync_payment_methods_from_gateway"),
        Value::Null,
        &[],
        204,
    );
    let before = s.get(&c);
    assert_eq!(
        before["default_payment_method"]["external_payment_method_id"],
        "pm_a"
    );
    let item = s.post("/items", json!({"name":"Seats"}));
    let pending = ["2.00", "3.00"].map(|amount| {
        let doc = s.post("/invoices", json!({"external_customer_id":"buyer","currency":"USD",
            "invoice_date":"2026-03-01","will_auto_issue":true,"net_terms":0,"auto_collection":false,
            "line_items":[{"item_id":item["id"],"name":"Seats","quantity":1,"start_date":"2026-03-01",
                "end_date":"2026-04-01","model_type":"unit","unit_config":{"unit_amount":amount}}]}));
        let url = format!("/invoices/{}", id(&doc));
        s.call("POST", &format!("{url}/pay"), Value::Null, &[], 200);
        let issued = s.get(&url);
        assert_eq!(issued["status"], "issued");
        assert_eq!(issued["amount_due"], amount);
        (url, issued)
    });
    let edit = json!({"legal_name":"Replacement",MAP:[link(keep)]});
    for (url, issued) in &pending {
        problem(
            s.call("PUT", &seller_url, edit.clone(), &[], 400),
            400,
            "constraint-violation",
        );
        assert_eq!(s.get(&seller_url), original);
        assert_eq!(s.get(G), gateways);
        assert_eq!(s.get(&maps), mappings);
        assert!(s.get(&c) == before);
        assert!(s.get(url) == *issued);
        let tx = &issued["payment_attempts"][0]["payment_provider_id"];
        let result = s.control(json!({"op":"payment","action":{"kind":"settlement",
            "transaction":tx,"received":"2026-03-01T00:00:00Z","success":true}}));
        assert_eq!(result["applied"], true);
        assert_eq!(s.get(url)["status"], "paid");
    }
    let updated = s.call("PUT", &seller_url, edit, &[], 200).body;
    assert_eq!(updated["legal_name"], "Replacement");
    assert_eq!(updated[DEFAULT], keep["id"]);
    assert_eq!(s.get(&seller_url), updated);
    problem(
        s.call("GET", &format!("{G}/{busy}"), Value::Null, &[], 404),
        404,
        "resource-not-found",
    );
    standby["is_default"] = json!(true);
    assert_eq!(s.get(&maps)[MAP], json!([standby]));
    let after = s.get(&c);
    assert_eq!(after["payment_provider_id"], "cus_b");
    assert_eq!(after["auto_collection"], false);
    assert!(after["default_payment_method"].is_null());
    for (url, _) in pending {
        assert_eq!(s.get(&url)["status"], "paid");
    }
}

#[test]
fn seller_validation_filters_cursor_and_connection_reuse() {
    let s = Server::start();
    let initial = get(&s, E);
    // The setup guide calls address optional. The pinned POST schema requires it.
    problem(
        s.send("POST", E, json!({"name":"A","legal_name":"Alpha"}), &[]),
        400,
        "request-validation-errors",
    );
    assert_eq!(get(&s, E), initial);
    let mut body = seller();
    body["tax_registrations"] = json!(vec![json!({"code":"DE VAT","value":"X"}); 51]);
    problem(
        s.send("POST", E, body.clone(), &[]),
        400,
        "request-validation-errors",
    );
    assert_eq!(get(&s, E), initial);
    body["tax_registrations"].as_array_mut().unwrap().pop();
    let row = post(&s, E, body);
    assert_eq!(
        get(&s, EX)["tax_registrations"].as_array().unwrap().len(),
        50
    );
    let stripes = stripes(&s);
    assert_eq!(stripes.len(), 3);
    let (a, b) = (&stripes[0], &stripes[1]);
    for patch in [
        json!({"external_billing_entity_id":"immutable"}),
        json!({MAP:[]}),
        json!({MAP:null}),
        json!({MAP:[link(a),link(b)]}),
        json!({MAP:[link(a),link(a)],DEFAULT:a["id"]}),
        json!({MAP:[link(a)],DEFAULT:b["id"]}),
        json!({MAP:[{CONN:a["id"],"payment_provider_type":"adyen"}]}),
    ] {
        problem(
            s.send("PUT", EX, patch, &[]),
            400,
            "request-validation-errors",
        );
        assert_eq!(get(&s, EX), row);
    }
    call(
        &s,
        "PUT",
        EX,
        json!({MAP:[{CONN:"missing","payment_provider_type":"stripe"}]}),
        404,
    );
    assert_eq!(get(&s, EX), row);
    assert_eq!(stripes.len(), self::stripes(&s).len());
    let patch = json!({MAP:[link(a),link(b)],DEFAULT:b["id"]});
    let linked = call(&s, "PUT", EX, patch.clone(), 200);
    assert_eq!(call(&s, "PUT", EX, patch, 200), linked);
    assert_eq!(s.events().len(), 2);
    let own = linked[DEFAULT].as_str().unwrap();
    assert_ne!(own, id(b));
    let clone = get(&s, &format!("{G}/{own}"));
    assert_eq!(clone["external_account_id"], b["external_account_id"]);
    assert_eq!(clone["billing_entity_id"], row["id"]);
    assert_eq!(clone["is_default"], true);
    assert_eq!(get(&s, &format!("{G}/{}", id(b))), *b);
    let first = linked[MAP][0][CONN].as_str().unwrap();
    assert_eq!(
        call(&s, "PUT", EX, json!({DEFAULT:first}), 200)[DEFAULT],
        first
    );
    assert_eq!(get(&s, &format!("{G}/{own}"))["is_default"], false);
    assert_eq!(
        get(
            &s,
            &format!("{G}?billing_entity_id={}&provider_type=adyen", id(&row))
        )["data"],
        json!([])
    );
    for url in [
        format!("{E}?status=active"),
        format!("{G}?billing_entity_id={}&provider_type=stripe", id(&row)),
    ] {
        let page = get(&s, &format!("{url}&limit=1"));
        assert_eq!(page["pagination_metadata"]["has_more"], true);
        let cursor = page["pagination_metadata"]["next_cursor"].as_str().unwrap();
        let last = get(&s, &format!("{url}&cursor={cursor}"));
        for result in [&page, &last] {
            let rows = result["data"].as_array().unwrap();
            assert_eq!(rows.len(), 1);
            if url.starts_with(G) {
                assert_eq!(rows[0]["billing_entity_id"], row["id"]);
                assert_eq!(rows[0]["provider_type"], "stripe");
                assert_eq!(get(&s, &format!("{G}/{}", id(&rows[0]))), rows[0]);
            }
        }
        assert_ne!(page["data"][0]["id"], last["data"][0]["id"]);
        assert_eq!(
            last["pagination_metadata"],
            json!({"has_more":false,"next_cursor":null})
        );
        problem(
            s.get(&format!(
                "{}?cursor={cursor}",
                url.split('?').next().unwrap()
            )),
            400,
            "request-validation-errors",
        );
    }
    assert_eq!(
        get(&s, &format!("{G}?provider_type=adyen"))["data"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    call(
        &s,
        "GET",
        &format!("{E}?status=unexpected"),
        Value::Null,
        400,
    );
}

#[test]
fn oldest_mapping_wins_after_alias_delete_without_crossing_sellers() {
    let s = Server::start();
    let main = default(&s);
    let second = post(&s, E, seller());
    let c = customer(&s);
    let g = stripes(&s);
    let second_gateway = call(&s, "PUT", EX, json!({MAP:[link(&g[0])]}), 200)[DEFAULT]
        .as_str()
        .unwrap()
        .to_owned();
    let by_id = format!("{}/{MAP}", path(&c));
    let alias = format!("{CX}/{MAP}");
    let other = post(
        &s,
        &alias,
        json!({CONN:second_gateway,"is_default":false,"provider_customer_id":"other"}),
    );
    assert_eq!(other["is_default"], true);
    assert!(get(&s, CX)["payment_provider_id"].is_null());
    assert_eq!(get(&s, CX)["auto_collection"], false);
    // All three share an instant. Use a different order than the account page.
    let order = [&g[1], &g[0], &g[2]];
    for (n, item) in order.iter().enumerate() {
        let map = post(
            &s,
            &by_id,
            json!({CONN:item["id"],"provider_customer_id":format!("cus{n}"),"is_default":false}),
        );
        assert_eq!(map["is_default"], n == 0);
    }
    assert_eq!(get(&s, CX)["payment_provider_id"], "cus0");
    assert_eq!(get(&s, CX)["auto_collection"], true);
    assert_eq!(s.edit(CX, json!({"auto_collection":false})).status, 200);
    let newest = id(order[2]);
    let target = format!("{by_id}/{newest}");
    let before = get(&s, &by_id);
    problem(
        s.send("POST", &alias, json!({CONN:newest,"is_default":true}), &[]),
        400,
        "duplicate-resource-creation",
    );
    problem(
        s.send("PUT", &target, json!({"is_default":false}), &[]),
        400,
        "request-validation-errors",
    );
    assert_eq!(get(&s, &alias), before);
    assert_eq!(get(&s, CX)["payment_provider_id"], "cus0");
    let promoted = call(&s, "PUT", &target, json!({"is_default":true}), 200);
    assert_eq!(promoted["provider_customer_id"], "cus2");
    assert_eq!(get(&s, &path(&c))["payment_provider_id"], "cus2");
    let other_query = format!("{alias}?billing_entity_id={}", id(&second));
    assert_eq!(get(&s, &other_query)[MAP], json!([other]));
    assert_eq!(
        get(&s, &format!("{by_id}?{CONN}={newest}"))[MAP],
        json!([promoted])
    );
    assert_eq!(
        get(&s, &format!("{other_query}&{CONN}={newest}"))[MAP],
        json!([])
    );
    let delete = format!("{alias}/{newest}");
    assert_eq!(call(&s, "DELETE", &delete, Value::Null, 200), promoted);
    problem(s.delete(&delete), 404, "resource-not-found");
    assert_eq!(get(&s, &other_query)[MAP], json!([other]));
    let rows = get(&s, &format!("{alias}?billing_entity_id={}", id(&main)));
    assert_eq!(rows[MAP].as_array().unwrap().len(), 2);
    assert_eq!(rows[MAP][0][CONN], order[0]["id"]);
    assert_eq!(rows[MAP][0]["is_default"], true);
    assert_eq!(rows[MAP][1]["is_default"], false);
    assert_eq!(get(&s, CX)["payment_provider_id"], "cus0");
    assert_eq!(get(&s, CX)["auto_collection"], false);
    let first = id(order[0]);
    let cleared = call(
        &s,
        "PUT",
        &format!("{alias}/{first}"),
        json!({"provider_customer_id":null}),
        200,
    );
    assert!(cleared["provider_customer_id"].is_null());
    assert_eq!(cleared["is_default"], true);
    assert!(get(&s, CX)["payment_provider_id"].is_null());
    for (n, item) in order[..2].iter().enumerate() {
        assert_eq!(s.delete(&format!("{by_id}/{}", id(item))).status, 200);
        let current = get(&s, CX);
        assert_eq!(current["auto_collection"], false);
        assert_eq!(
            current["payment_provider_id"],
            if n == 0 { json!("cus1") } else { Value::Null }
        );
    }
    assert_eq!(get(&s, &by_id)[MAP], json!([other]));
    s.seed(|state| {
        assert_eq!(
            gateways::route(state, id(&c), id(&main)).unwrap()["id"],
            main[DEFAULT]
        );
        assert_eq!(
            gateways::route(state, id(&c), id(&second)).unwrap()["id"],
            second_gateway
        );
    });
}

#[test]
fn collection_starts_on_first_effective_mapping_and_respects_opt_out() {
    let s = Server::start();
    let g = stripes(&s);
    for promote in [false, true] {
        let c = s.create(json!({}));
        let maps = format!("{}/{MAP}", path(&c));
        post(&s, &maps, json!({CONN:g[0]["id"]}));
        let standby = post(
            &s,
            &maps,
            json!({CONN:g[1]["id"],"provider_customer_id":"second"}),
        );
        assert_eq!(standby["is_default"], false);
        assert_eq!(get(&s, &path(&c))["auto_collection"], false);
        let (target, patch) = if promote {
            (&g[1], json!({"is_default":true}))
        } else {
            (&g[0], json!({"provider_customer_id":"first"}))
        };
        let url = format!("{maps}/{}", id(target));
        let preview = s.send("PUT", &url, patch.clone(), &[("Dry-Run", "True")]);
        assert_eq!(preview.status, 200);
        assert!(get(&s, &path(&c)) == c);
        call(&s, "PUT", &url, patch.clone(), 200);
        assert_eq!(get(&s, &path(&c))["auto_collection"], true);
        assert_eq!(
            s.edit(&path(&c), json!({"auto_collection":false})).status,
            200
        );
        call(&s, "PUT", &url, patch, 200);
        call(
            &s,
            "PUT",
            &url,
            json!({"provider_customer_id":"updated"}),
            200,
        );
        assert_eq!(get(&s, &path(&c))["auto_collection"], false);
    }
    let legacy = s.create(json!({
        "payment_provider":"stripe_charge","payment_provider_id":"existing","auto_collection":false
    }));
    post(
        &s,
        &format!("{}/{MAP}", path(&legacy)),
        json!({CONN:g[0]["id"],"provider_customer_id":"new"}),
    );
    let mapped = get(&s, &path(&legacy));
    assert_eq!(mapped["payment_provider_id"], "new");
    assert_eq!(mapped["auto_collection"], false);
}

#[test]
fn stripe_fixture_sync_reuses_owned_methods_and_respects_gateway_identity() {
    let reply = json!([{"payment_method_type":"card","external_payment_method_id":"card_a","default":true},
        {"payment_method_type":"link","external_payment_method_id":"link_b"}]);
    let s = Server::new(
        None,
        "synthetic",
        "test",
        json!({"providers":{"stripe":{"methods":{
            "acct_a":{"cus_a":reply},"legacy":{"cus_old":reply}
        }}}}),
    );
    let c = customer(&s);
    let legacy =
        s.create(json!({"payment_provider":"stripe_charge","payment_provider_id":"cus_old"}));
    let sync = "sync_payment_methods_from_gateway";
    let by_id = format!("{}/{sync}", path(&c));
    let alias = format!("{CX}/{sync}");
    let map = format!("{CX}/{MAP}");
    let a = default(&s)[DEFAULT].as_str().unwrap().to_owned();
    post(&s, &map, json!({CONN:a,"provider_customer_id":"cus_a"}));
    assert_eq!(get(&s, CX)["auto_collection"], true);
    let sync_key = [("Idempotency-Key", "sync-once")];
    let sync_once = || {
        let (status, headers, bytes) = common::request_bytes(
            &s.base,
            &by_id,
            Options {
                method: "POST",
                headers: &sync_key,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(status, 204);
        assert!(bytes.is_empty());
        headers
    };
    assert!(!sync_once().contains_key("idempotent-replayed"));
    assert_eq!(get(&s, CX)["auto_collection"], true);
    let method = get(&s, CX)["default_payment_method"].clone();
    assert_eq!(method["customer_id"], c["id"]);
    assert_eq!(method["external_payment_method_id"], "card_a");
    assert_eq!(method["default"], true);
    assert_eq!(sync_once()["idempotent-replayed"], "true");
    assert_eq!(get(&s, CX)["default_payment_method"], method);
    assert_eq!(s.edit(CX, json!({"auto_collection":false})).status, 200);
    call(&s, "POST", &alias, Value::Null, 204);
    assert_eq!(get(&s, CX)["auto_collection"], false);
    assert_eq!(get(&s, CX)["default_payment_method"], method);
    let select = json!({"default_payment_method_id":method["id"]});
    problem(
        s.edit(&path(&legacy), select.clone()),
        400,
        "constraint-violation",
    );
    assert!(get(&s, &path(&legacy))["default_payment_method"].is_null());
    call(
        &s,
        "POST",
        &format!("{}/{sync}", path(&legacy)),
        Value::Null,
        204,
    );
    let old = get(&s, &path(&legacy))["default_payment_method"]["id"].clone();
    assert_ne!(old, method["id"]);
    assert!(old.is_string());
    let replaced = call(
        &s,
        "PUT",
        &path(&legacy),
        json!({"payment_provider_id":"cus_new"}),
        200,
    );
    assert!(replaced["default_payment_method"].is_null());
    problem(
        s.edit(&path(&legacy), json!({"default_payment_method_id":old})),
        400,
        "constraint-violation",
    );
    let adyen = get(&s, &format!("{G}?provider_type=adyen"))["data"][0].clone();
    post(
        &s,
        &map,
        json!({CONN:adyen["id"],"provider_customer_id":"cus_a","is_default":true}),
    );
    problem(
        s.send("POST", &alias, Value::Null, &[]),
        400,
        "constraint-violation",
    );
    assert!(get(&s, CX)["default_payment_method"].is_null());
    problem(s.edit(CX, select), 400, "constraint-violation");
    call(
        &s,
        "PUT",
        &format!("{map}/{a}"),
        json!({"is_default":true,"provider_customer_id":"missing"}),
        200,
    );
    let before = get(&s, CX);
    problem(
        s.send("POST", &by_id, Value::Null, &[]),
        400,
        "constraint-violation",
    );
    assert!(get(&s, CX) == before);
}

fn check_links(s: &Server, c: &Value, active: &[&Value], invalid: &[&Value]) {
    s.seed(|state| {
        for (urls, expected) in [(active, true), (invalid, false)] {
            for url in urls {
                assert_eq!(portal::valid(state, id(c), url.as_str().unwrap()), expected);
            }
        }
    });
}

#[test]
fn preview_links_stay_invalid_when_the_next_write_reuses_the_allocation() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("links.sqlite");
    let open = || Server::new(Some(&db), "synthetic", "test", json!({}));
    let s = open();
    let headers = [("Dry-Run", "tRuE")];
    let initial = s.send(
        "POST",
        "/customers",
        server::body(json!({"external_customer_id":"c/%2F+?"})),
        &headers,
    );
    assert_eq!(initial.status, 201);
    let a = customer(&s);
    assert_eq!(a["id"], initial.body["id"]);
    check_links(&s, &a, &[&a["portal_url"]], &[&initial.body["portal_url"]]);
    let b = s.create(json!({}));
    let mut links = vec![];
    for owner in [&a, &b] {
        for (op, body, status, field) in [
            (
                "portal_sessions",
                json!({"expires_in_minutes":1}),
                201,
                "url",
            ),
            ("reset_portal_url", Value::Null, 200, "portal_url"),
        ] {
            let preview = s.send("POST", &format!("{CX}/{op}"), body, &headers);
            assert_eq!(preview.status, status);
            assert_eq!(preview.headers["orb-dry-run"], "true");
            let committed = call(
                &s,
                "POST",
                &format!("{}/{op}", path(owner)),
                if op == "portal_sessions" {
                    json!({})
                } else {
                    Value::Null
                },
                status,
            );
            links.push((owner, preview.body[field].clone(), committed[field].clone()));
        }
    }
    drop(s);
    let s = open();
    s.control(json!({"op":"advance","to":"2026-03-01T00:02:00Z"}));
    for (owner, preview, committed) in links {
        check_links(&s, owner, &[&committed], &[&preview]);
        let other = if owner == &a { &b } else { &a };
        check_links(&s, other, &[], &[&preview, &committed]);
    }
}

#[test]
fn sessions_survive_rotation_restart_and_replay_until_revoked_or_expired() {
    let d = tempfile::tempdir().unwrap();
    let db = d.path().join("portal.sqlite");
    let open = || Server::new(Some(&db), "synthetic", "test", json!({}));
    let s = open();
    let c = customer(&s);
    let other = s.create(json!({}));
    let by_id = format!("{}/portal_sessions", path(&c));
    let alias = format!("{CX}/portal_sessions");
    let mint = json!({"invalidate_existing":false,"expires_in_minutes":180});
    let (one, two) = std::thread::scope(|scope| {
        let one = scope.spawn(|| {
            post(
                &s,
                &by_id,
                json!({"invalidate_existing":false,"expires_in_minutes":1}),
            )
        });
        let two = post(&s, &alias, mint.clone());
        (one.join().unwrap(), two)
    });
    let separate = post(&s, &format!("{}/portal_sessions", path(&other)), mint);
    let permanent = &c["portal_url"];
    assert_eq!(one["customer_id"], c["id"]);
    assert!(one["url"] != two["url"]);
    assert_eq!(one["expires_at"], "2026-03-01T00:01:00Z");
    assert_eq!(two["expires_at"], "2026-03-01T03:00:00Z");
    check_links(
        &s,
        &c,
        &[permanent, &one["url"], &two["url"]],
        &[&separate["url"]],
    );
    let reset = |s: &Server| {
        s.send(
            "POST",
            &format!("{CX}/reset_portal_url"),
            Value::Null,
            &[("Idempotency-Key", "rotate")],
        )
    };
    let rotated = reset(&s);
    assert_eq!(rotated.status, 200);
    let new = &rotated.body["portal_url"];
    assert!(new != permanent);
    assert!(get(&s, &path(&c)) == rotated.body);
    drop(s);
    let s = open();
    for minutes in [0, 181] {
        problem(
            s.send("POST", &alias, json!({"expires_in_minutes":minutes}), &[]),
            400,
            "request-validation-errors",
        );
        check_links(&s, &c, &[new, &one["url"], &two["url"]], &[permanent]);
    }
    let dry = s.send("POST", &alias, json!({}), &[("Dry-Run", "True")]);
    assert_eq!(dry.status, 201);
    check_links(
        &s,
        &c,
        &[new, &one["url"], &two["url"]],
        &[permanent, &dry.body["url"]],
    );
    let headers = [("Idempotency-Key", "session-key")];
    let last = s.send("POST", &alias, json!({}), &headers);
    assert_eq!(last.status, 201);
    assert!(!id(&last.body).is_empty());
    assert_eq!(last.body["customer_id"], c["id"]);
    assert_eq!(last.body["created_at"], "2026-03-01T00:00:00Z");
    assert_eq!(last.body["expires_at"], "2026-03-01T01:00:00Z");
    let url = &last.body["url"];
    check_links(&s, &c, &[url, new], &[permanent, &one["url"], &two["url"]]);
    let short = post(
        &s,
        &by_id,
        json!({"invalidate_existing":false,"expires_in_minutes":1}),
    );
    let replay = s.send("POST", &alias, json!({}), &headers);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert!(replay.body == last.body);
    let next = action(&s, &format!("{}/reset_portal_url", path(&c)));
    let final_link = &next["portal_url"];
    let old_reset = reset(&s);
    assert_eq!(old_reset.headers["idempotent-replayed"], "true");
    assert!(old_reset.body == rotated.body);
    assert!(get(&s, CX) == next);
    check_links(&s, &c, &[url, final_link, &short["url"]], &[new]);
    s.control(json!({"op":"advance","to":"2026-03-01T00:01:00Z"}));
    check_links(&s, &c, &[url, final_link], &[&short["url"]]);
    s.control(json!({"op":"advance","to":"2026-03-01T00:59:59.999999999Z"}));
    check_links(&s, &c, &[url, final_link], &[]);
    s.control(json!({"op":"advance","to":"2026-03-01T01:00:00Z"}));
    check_links(&s, &c, &[final_link], &[url]);
    check_links(
        &s,
        &other,
        &[&separate["url"], &other["portal_url"]],
        &[final_link],
    );
    s.control(json!({"op":"advance","to":"2026-03-01T03:00:00Z"}));
    check_links(&s, &other, &[&other["portal_url"]], &[&separate["url"]]);
    assert!(
        !s.control(json!({"op":"inspect"}))
            .to_string()
            .contains("portal.invalid")
    );
    assert_eq!(s.delete(&path(&c)).status, 204);
    check_links(&s, &c, &[], &[final_link]);
    problem(
        s.send("POST", &alias, json!({}), &[]),
        404,
        "resource-not-found",
    );
    problem(s.get(&format!("{CX}/{MAP}")), 404, "resource-not-found");
}

#[test]
fn sessions_only_and_cross_account_access() {
    let s = Server::new(
        None,
        "synthetic",
        "test",
        json!({"flags":{"portal_sessions_only":true}}),
    );
    let c = customer(&s);
    assert!(c["portal_url"].is_null());
    problem(
        s.send("POST", &format!("{CX}/reset_portal_url"), Value::Null, &[]),
        400,
        "constraint-violation",
    );
    let session = post(&s, &format!("{CX}/portal_sessions"), json!({}));
    assert!(get(&s, CX)["portal_url"].is_null());
    check_links(&s, &c, &[&session["url"]], &[]);
    let other = Server::new(None, "other", "test", json!({}));
    let other_c = customer(&other);
    check_links(&other, &other_c, &[], &[&session["url"]]);
    problem(
        other.get(&format!("{E}/{}", id(&default(&s)))),
        404,
        "resource-not-found",
    );
    problem(
        other.get(&format!("{G}/{}", id(&stripes(&s)[0]))),
        404,
        "resource-not-found",
    );
    problem(
        other.send(
            "POST",
            &format!("{CX}/{MAP}"),
            json!({CONN:stripes(&s)[0]["id"]}),
            &[],
        ),
        404,
        "resource-not-found",
    );
}

#[test]
fn seller_replay_and_dry_run_preserve_issued_version_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("seller.sqlite");
    let open = || Server::new(Some(&db), "synthetic", "test", json!({}));
    let s = open();
    let headers = [("Idempotency-Key", "new-seller")];
    let row = s.send("POST", E, seller(), &headers);
    assert_eq!(row.status, 201);
    let initial = versions(&s, &row.body);
    let invoice = json!({"status":"issued","billing_entity_id":row.body["id"],
        "billing_entity_version_id":initial[0]["id"]});
    s.seed(|state| {
        state
            .resources
            .insert("customer.invoice.frozen".into(), invoice.clone());
    });
    let patch =
        json!({"legal_name":"Replacement","tax_registrations":[],MAP:[link(&stripes(&s)[0])]});
    let original = get(&s, G);
    let preview = s.send("PUT", EX, patch.clone(), &[("Dry-Run", "True")]);
    assert_eq!(preview.status, 200);
    assert_eq!(preview.headers["orb-dry-run"], "true");
    assert_eq!(versions(&s, &row.body), initial);
    assert_eq!(get(&s, G), original);
    assert_eq!(s.events().len(), 1);
    let updated = call(&s, "PUT", EX, patch, 200);
    assert_eq!(updated, preview.body);
    let archived = action(&s, &format!("{EX}/archive"));
    drop(s);
    let s = open();
    let replay = s.send("POST", E, seller(), &headers);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, row.body);
    assert_eq!(get(&s, EX), archived);
    let history = versions(&s, &row.body);
    assert_eq!(history.len(), 2);
    assert_eq!(history[0]["id"], invoice["billing_entity_version_id"]);
    assert_eq!(history[0]["legal_name"], "Alpha");
    assert_eq!(history[1]["legal_name"], "Replacement");
    assert_eq!(history[1]["tax_registrations"], json!([]));
    assert_eq!(s.events().len(), 3);
    s.seed(|state| assert_eq!(state.resources["customer.invoice.frozen"], invoice));
}

// Full router, including the production invoice and subscription handlers.
fn seller_plan(s: &billing::Server, entity: &Value) -> Value {
    let item = s.post("/items", json!({"name":"Seats"}));
    s.post(
        "/plans",
        json!({"name":"Seats","currency":"USD","billing_entity_id":entity,
        "prices":[{"price":{"item_id":item["id"],"name":"Seat","cadence":"monthly",
        "model_type":"unit","unit_config":{"unit_amount":"0.335"},
        "fixed_price_quantity":3,"billed_in_advance":true}}]}),
    )
}

#[test]
fn seller_precedence_uses_live_plan_and_customer_defaults_and_pins_existing_subscriptions() {
    let s = billing::Server::open(None);
    let account = s.get(E)["data"][0]["id"].clone();
    let entity = |name: &str| {
        s.post(
            E,
            json!({"name":name,"legal_name":name,
        "address":{"country":"DE"},"external_billing_entity_id":name}),
        )["id"]
            .clone()
    };
    let explicit = entity("explicit");
    let customer = entity("customer");
    let plan = entity("plan");
    let p = seller_plan(&s, &plan);
    let plan_url = format!("/plans/{}", id(&p));
    assert_eq!(s.get(&plan_url)["billing_entity_id"], plan);
    let c = s.customer("buyer");
    let cx = "/customers/external_customer_id/buyer";
    let assign = |url: &str, expected: &Value| {
        let edited = s.call("PUT", url, json!({"billing_entity_id":expected}), &[], 200);
        assert_eq!(edited.body["billing_entity_id"], *expected);
        assert_eq!(s.get(url)["billing_entity_id"], *expected);
    };
    assign(cx, &customer);
    let base = json!({"customer_id":s.get(&c)["id"],"plan_id":p["id"]});
    let mut chosen = base.clone();
    chosen["external_billing_entity_id"] = json!("explicit");
    let mut conflict = chosen.clone();
    conflict["billing_entity_id"] = plan.clone();
    // Simultaneous selectors have no documented precedence.
    problem(
        s.call("POST", "/subscriptions", conflict, &[], 400),
        400,
        "request-validation-errors",
    );
    assert_eq!(s.get("/subscriptions")["data"], json!([]));
    let subscribe = |body: Value, expected: &Value| {
        let sub = s.post("/subscriptions", body);
        let path = format!("/subscriptions/{}", id(&sub));
        assert_eq!(sub["billing_entity_id"], *expected);
        assert_eq!(s.get(&path)["billing_entity_id"], *expected);
        path
    };
    let a = subscribe(chosen, &explicit);
    let b = subscribe(base.clone(), &customer);
    assign(&c, &Value::Null);
    assert!(s.get(cx)["billing_entity_id"].is_null());
    let d = subscribe(base.clone(), &plan);
    assign(&plan_url, &Value::Null);
    let e = subscribe(base, &account);
    assign(&plan_url, &explicit);
    s.call(
        "POST",
        &format!("{E}/{}/archive", plan.as_str().unwrap()),
        Value::Null,
        &[],
        200,
    );
    problem(
        s.call(
            "PUT",
            &plan_url,
            json!({"billing_entity_id":plan}),
            &[],
            400,
        ),
        400,
        "request-validation-errors",
    );
    assert_eq!(s.get(&plan_url)["billing_entity_id"], explicit);
    problem(
        s.call("PUT", &a, json!({"billing_entity_id":account}), &[], 400),
        400,
        "request-validation-errors",
    );
    for (url, expected) in [(a, explicit), (b, customer), (d, plan), (e, account)] {
        assert_eq!(s.get(&url)["billing_entity_id"], expected);
    }
}

#[test]
fn removing_a_mapping_keeps_an_active_subscription_and_unpaid_invoice() {
    let s = billing::Server::open(None);
    let c = s.customer("buyer");
    let alias = "/customers/external_customer_id/buyer";
    let maps = format!("{c}/{MAP}");
    let connection = s.get(E)["data"][0][DEFAULT].clone();
    let key = [("Idempotency-Key", "map-once")];
    let create = || {
        s.call(
            "POST",
            &maps,
            json!({CONN:connection,"provider_customer_id":"cus_a","is_default":false}),
            &key,
            201,
        )
    };
    let mapping = create().body;
    assert_eq!(mapping["is_default"], true);
    let who = s.get(alias)["id"].clone();
    assert_eq!(s.get(&maps), json!({"customer_id":who,MAP:[mapping]}));
    s.call("PUT", alias, json!({"auto_collection":false}), &[], 200);
    let p = seller_plan(&s, &Value::Null);
    let sub = s.post(
        "/subscriptions",
        json!({"customer_id":who,"plan_id":p["id"]}),
    );
    let sub_url = format!("/subscriptions/{}", id(&sub));
    let doc = s.get(&format!("/invoices?subscription_id={}", id(&sub)))["data"][0].clone();
    let invoice_url = format!("/invoices/{}", id(&doc));
    assert_eq!(doc["amount_due"], "1.01");
    assert_eq!(doc["currency"], "USD");
    assert_eq!(doc["status"], "issued");
    assert_eq!(s.get(&sub_url)["status"], "active");
    let removed = s.call(
        "DELETE",
        &format!("{alias}/{MAP}/{}", connection.as_str().unwrap()),
        Value::Null,
        &[],
        200,
    );
    assert_eq!(removed.body, mapping);
    assert_eq!(s.get(&maps)[MAP], json!([]));
    let replay = create();
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, mapping);
    assert_eq!(s.get(&maps)[MAP], json!([]));
    let read = s.get(&c);
    assert_eq!(read["auto_collection"], false);
    assert!(read["payment_provider_id"].is_null());
    assert_eq!(s.get(&sub_url)["status"], "active");
    assert!(s.get(&invoice_url) == doc);
}

#[test]
fn invoice_sellers_follow_drafts_and_refresh_only_on_pdf_regeneration() {
    let s = billing::Server::configured(
        None,
        json!({"providers":{"invoices":{"default_invoice_memo":"Account"}}}),
    );
    let c = s.customer("buyer");
    let seller = s.post(E, seller());
    let item = s.post("/items", json!({"name":"Seats"}));
    let body = json!({"customer_id":s.get(&c)["id"],"currency":"USD","billing_entity_id":seller["id"],
        "invoice_date":"2026-03-01","net_terms":30,
        "line_items":[{"item_id":item["id"],"name":"Seats","quantity":3,"start_date":"2026-03-01",
        "end_date":"2026-04-01","model_type":"unit","unit_config":{"unit_amount":"0.335"}}]});
    let draft = s.post("/invoices", body.clone());
    let path = format!("/invoices/{}", id(&draft));
    assert_eq!(draft["memo"], "Local");
    assert_eq!(draft["status"], "draft");
    assert!(s.get(&path) == draft);
    let mut custom = body.clone();
    custom["memo"] = json!("Override");
    let fixed = s.post("/invoices", custom);
    let mut auto = body;
    auto["will_auto_issue"] = json!(true);
    let issued = s.post("/invoices", auto);
    let frozen = format!("/invoices/{}", id(&issued));
    assert_eq!(issued["status"], "issued");
    assert_eq!(issued["amount_due"], "1.01");
    assert_eq!(issued["memo"], "Local");
    let renamed = s
        .call(
            "PUT",
            EX,
            json!({"legal_name":"Beta","invoice_settings":{"memo":null}}),
            &[],
            200,
        )
        .body;
    assert_eq!(s.get(EX), renamed);
    assert!(s.get(&frozen) == issued);
    assert_eq!(s.get(&path)["memo"], "Account");
    assert_eq!(
        s.get(&format!("/invoices/{}", id(&fixed)))["memo"],
        "Override"
    );
    problem(
        s.call(
            "POST",
            &format!("{path}/regenerate_invoice_pdf"),
            Value::Null,
            &[],
            400,
        ),
        400,
        "constraint-violation",
    );
    assert!(s.get(&path)["invoice_pdf"].is_null());
    let second = s
        .call("POST", &format!("{path}/issue"), Value::Null, &[], 200)
        .body;
    assert_eq!(second["memo"], "Account");
    assert!(s.get(&path) == second);
    let private = |key: &str, doc: &Value| {
        s.runtime()
            .read(|state| {
                Ok(state
                    .resources
                    .get(&format!("invoice.{key}.{}", id(doc)))
                    .cloned()
                    .unwrap_or_default())
            })
            .unwrap()
    };
    assert_eq!(private("seller", &second), renamed);
    assert_eq!(private("seller", &issued), seller);
    let regen = |headers: &[(&str, &str)]| {
        s.call(
            "POST",
            &format!("{frozen}/regenerate_invoice_pdf"),
            Value::Null,
            headers,
            200,
        )
    };
    regen(&[("Dry-Run", "True")]);
    assert!(s.get(&frozen) == issued);
    assert!(private("pdfs", &issued).is_null());
    let key = [("Idempotency-Key", "render")];
    let rendered = regen(&key).body;
    assert!(issued["invoice_pdf"] != rendered["invoice_pdf"]);
    assert!(s.get(&frozen) == rendered);
    assert_eq!(rendered["amount_due"], "1.01");
    assert_eq!(rendered["billing_entity_id"], seller["id"]);
    s.call("PUT", EX, json!({"legal_name":"Gamma"}), &[], 200);
    let replay = regen(&key);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert!(replay.body == rendered);
    assert!(s.get(&frozen) == rendered);
    assert!(private("pdfs", &issued) == json!([issued["invoice_pdf"]]));
    assert_eq!(private("seller", &issued), seller);
    let history = private("rendered_sellers", &issued);
    assert_eq!(history.as_array().unwrap().len(), 1);
    assert_eq!(history[0]["seller"], renamed);
    assert_eq!(history[0]["memo"], "Account");
    assert!(history[0]["pdf"] == rendered["invoice_pdf"]);
    assert_eq!(private("original", &issued)["memo"], "Local");
    let next = regen(&[]).body;
    let history = private("rendered_sellers", &issued);
    assert!(private("pdfs", &issued) == json!([issued["invoice_pdf"], rendered["invoice_pdf"]]));
    assert_eq!(history[0]["seller"], renamed);
    assert_eq!(history[1]["seller"]["legal_name"], "Gamma");
    assert!(history[1]["pdf"] == next["invoice_pdf"]);
    assert!(s.get(&frozen) == next);
}

#[test]
fn subscription_invoice_inherits_seller_memo_until_issue_unless_overridden() {
    let s = billing::Server::configured(
        None,
        json!({"providers":{"invoices":{"default_invoice_memo":"Account"}}}),
    );
    let c = s.customer("buyer");
    let seller = s.post(E, seller());
    let p = seller_plan(&s, &seller["id"]);
    let draft = |memo: Value| {
        let sub = s.post(
            "/subscriptions",
            json!({"customer_id":s.get(&c)["id"],
            "plan_id":p["id"],"auto_issuance":false,"default_invoice_memo":memo}),
        );
        let rows = s.get(&format!(
            "/invoices?status=draft&subscription_id={}",
            id(&sub)
        ));
        let doc = &rows["data"][0];
        assert_eq!(doc["billing_entity_id"], seller["id"]);
        format!("/invoices/{}", id(doc))
    };
    let inherited = draft(Value::Null);
    let fixed = draft(json!("Contract"));
    assert_eq!(s.get(&inherited)["memo"], "Local");
    assert_eq!(s.get(&fixed)["memo"], "Contract");
    s.call(
        "PUT",
        EX,
        json!({"invoice_settings":{"memo":null}}),
        &[],
        200,
    );
    assert_eq!(s.get(&inherited)["memo"], "Account");
    assert_eq!(s.get(&fixed)["memo"], "Contract");
    let issued = s
        .call("POST", &format!("{inherited}/issue"), Value::Null, &[], 200)
        .body;
    assert_eq!(issued["amount_due"], "1.01");
    s.call(
        "PUT",
        EX,
        json!({"invoice_settings":{"memo":"Updated"}}),
        &[],
        200,
    );
    assert!(s.get(&inherited) == issued);
    assert_eq!(s.get(&fixed)["memo"], "Contract");
}
