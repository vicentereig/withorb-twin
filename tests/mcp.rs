//! Exercise the compiled service over loopback using synthetic credentials.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "mcp/server.rs"]
mod server;

use common::{KEY, Options};
use serde_json::json;
use server::{NONE, READ, Server};

#[test]
fn discovery_agrees_with_guide_openapi_and_both_inventories() {
    let s = Server::start(false);
    let list = s.rpc(READ, "tools/list", json!({}));
    assert_eq!(list.status, 200);
    let tools = list.body["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 114);
    let guide = include_str!("../spec/mcp.tsv");
    let paths = include_str!("../spec/paths.tsv");
    let coverage = include_str!("../planning/coverage.tsv");
    assert_eq!(
        coverage.lines().filter(|l| l.starts_with("MCP\t")).count(),
        114
    );
    assert_eq!(guide.lines().count(), 115);
    for row in guide.lines().skip(1) {
        let c: Vec<_> = row.split('\t').collect();
        let mut args = json!({});
        for segment in c[3].split('/') {
            if let Some(key) = segment.strip_prefix('{').and_then(|s| s.strip_suffix('}')) {
                args[key] = json!("example-id");
            }
        }
        // Every guide name must reach its registered REST route. A key
        // without scopes may ping, but nothing else can pass authorization.
        s.call(NONE, c[0], args, if c[0] == "ping" { 200 } else { 403 });
        let tool = tools.iter().find(|t| t["name"] == c[0]).unwrap();
        jsonschema::validator_for(&tool["inputSchema"]).unwrap();
        assert_eq!(
            tool["description"],
            format!("Inferred from {} /v1{}", c[2], c[3])
        );
        assert_eq!(
            tool["inputSchema"]["properties"]["idempotency_key"].is_object(),
            c[2] == "POST"
        );
        assert!(paths.lines().any(|line| {
            let p: Vec<_> = line.split('\t').collect();
            p[0] == c[2] && p[1] == c[3] && p[3] == c[1]
        }));
        assert!(
            coverage
                .lines()
                .any(|l| l == format!("MCP\t{}\t{}\tORB-26\torb-adapters", c[0], c[1]))
        );
    }
}

#[test]
fn handshake_authentication_and_protocol_errors_are_side_effect_free() {
    let s = Server::start(false);
    for key in ["", "twin-unknown"] {
        let reply = s.rpc(key, "tools/list", json!({}));
        assert_eq!(reply.status, 401);
        assert!(
            reply.body["type"]
                .as_str()
                .unwrap()
                .ends_with("401-authentication-error")
        );
    }
    let get = s.send("GET", READ, "", &[]);
    assert_eq!(get.status, 405);
    assert_eq!(get.headers["allow"], "POST");
    assert_eq!(s.send("POST", READ, "{", &[]).body["error"]["code"], -32700);
    assert_eq!(
        s.rpc(READ, "unknown", json!({})).body["error"]["code"],
        -32601
    );
    let init = s.rpc(READ,"initialize",json!({"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"test","version":"1"}}));
    assert_eq!(init.body["result"]["protocolVersion"], "2025-06-18");
    assert!(init.body["result"]["capabilities"]["tools"].is_object());
    let notification = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    assert_eq!(s.post(READ, notification.clone(), &[]).status, 202);
    assert_eq!(
        s.post(
            READ,
            notification.clone(),
            &[("Origin", "https://other.invalid")]
        )
        .status,
        403
    );
    assert_eq!(
        s.post(
            READ,
            notification.clone(),
            &[("Authorization", "Bearer twin-reader")]
        )
        .status,
        401
    );
    assert_eq!(
        s.post(READ, notification, &[("MCP-Protocol-Version", "unknown")])
            .status,
        400
    );
    assert_eq!(s.call(READ, "ping", json!({}), 200)["response"], "pong");
    for name in [
        "ingest",
        "ingest_events",
        "amend_event",
        "deprecate_event",
        "delete_customer",
        "/v1/customers",
    ] {
        let reply = s.rpc(KEY, "tools/call", json!({"name":name}));
        assert_eq!(reply.body["error"]["code"], -32602);
    }
    let create = json!({"name":"create_customer","arguments":{"email":"mcp@example.invalid","name":"unused"}});
    assert_eq!(
        s.post(
            KEY,
            json!({"jsonrpc":"2.0","method":"tools/call","params":create}),
            &[]
        )
        .status,
        202
    );
    assert_eq!(
        s.post(
            KEY,
            json!({"jsonrpc":"2.0","id":null,"method":"tools/call","params":create}),
            &[]
        )
        .body["error"]["code"],
        -32600
    );
    assert_eq!(
        s.post(
            KEY,
            json!({"jsonrpc":"2.0","id":9,"method":"tools/call","params":create,"result":{}}),
            &[]
        )
        .body["error"]["code"],
        -32600
    );
    assert_eq!(s.events(), json!([]));
}

#[test]
fn scoped_customer_edit_and_once_encoded_alias_share_rest_state() {
    let s = Server::start(false);
    let alias = "a/b%2F+?&界";
    let row = s.create(alias);
    let id = &row["id"];
    let path = format!("/customers/{}", id.as_str().unwrap());
    assert_eq!(
        s.call(READ, "fetch_customer", json!({"customer_id":id}), 200),
        row
    );
    assert_eq!(
        s.call(
            READ,
            "fetch_customer_external_id",
            json!({"external_customer_id":alias}),
            200
        ),
        row
    );
    let args = json!({"customer_id":id,"name":"Edited","metadata":{"origin":"tool"}});
    let before = s.events();
    let denial = s.call(READ, "update_customer", args.clone(), 403);
    assert_eq!(denial["type"], "about:blank");
    assert_eq!(s.rest(&path, Options::default()).body, row);
    assert_eq!(s.events(), before);
    let updated = s.call(KEY, "update_customer", args, 200);
    assert_eq!(updated["name"], "Edited");
    assert_eq!(s.rest(&path, Options::default()).body, updated);
    let missing = s.call(
        READ,
        "fetch_customer",
        json!({"customer_id":"unknown"}),
        404,
    );
    assert_eq!(
        missing,
        s.rest("/customers/unknown", Options::default()).body
    );
}

#[test]
fn post_replay_conflict_revocation_and_one_event() {
    let s = Server::start(false);
    let body = json!({"name":"Twin","email":"a@example.invalid","metadata":null});
    let mut args = body.clone();
    let key = "x".repeat(64);
    args["idempotency_key"] = json!("x".repeat(65));
    s.call(KEY, "create_customer", args.clone(), 400);
    args["idempotency_key"] = json!(key);
    let row = s.call(KEY, "create_customer", args.clone(), 201);
    let replay = s.rest(
        "/customers",
        Options {
            method: "POST",
            headers: &[("Idempotency-Key", &key)],
            body: Some(body),
            ..Default::default()
        },
    );
    assert_eq!(replay.status, 201);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, row);
    s.call(READ, "create_customer", args.clone(), 403);
    let mut other = args.clone();
    other["name"] = json!("changed");
    s.call(KEY, "create_customer", other, 409);
    s.control(json!({"op":"revoke","key":KEY}));
    assert_eq!(
        s.rpc(
            KEY,
            "tools/call",
            json!({"name":"create_customer","arguments":args})
        )
        .status,
        401
    );
    assert_eq!(s.rpc(KEY, "tools/list", json!({})).status, 401);
    let events = s.events();
    assert_eq!(events.as_array().unwrap().len(), 1);
    assert_eq!(events[0]["payload"]["type"], "customer.created");
    assert_eq!(events[0]["payload"]["customer"]["id"], row["id"]);
}

#[test]
fn quotas_and_filter_bounds_cross_transports() {
    let s = Server::start(true);
    let row = s.create("first");
    let at = &row["created_at"];
    let error = s.call(
        KEY,
        "create_customer",
        json!({"name":"second","email":"a@example.invalid"}),
        429,
    );
    assert!(
        error["type"]
            .as_str()
            .unwrap()
            .ends_with("429-too-many-requests")
    );
    assert_eq!(
        s.call(READ, "list_customers", json!({"created_at_gte":at}), 200)["data"],
        json!([row])
    );
    assert_eq!(
        s.call(READ, "list_customers", json!({"created_at_gt":at}), 200)["data"],
        json!([])
    );
    for args in [
        json!({"limit":0}),
        json!({"limit":101}),
        json!({"cursor":"broken"}),
    ] {
        s.call(READ, "list_customers", args, 400);
    }
    assert_eq!(s.events().as_array().unwrap().len(), 1);
}

#[test]
fn read_only_search_enforces_thirty_days_with_virtual_bounds() {
    let s = Server::start(false);
    let ingest = json!({"events":[{"idempotency_key":"evt","event_name":"usage","external_customer_id":"a",
        "timestamp":"2026-02-28T23:59:00Z","properties":{}}]});
    assert_eq!(
        s.rest(
            "/ingest",
            Options {
                method: "POST",
                body: Some(ingest),
                ..Default::default()
            }
        )
        .status,
        200
    );
    let args = json!({"event_ids":["evt"],"timeframe_start":"2026-01-30T00:00:00Z"});
    let found = s.call(READ, "search_events", args, 200);
    assert_eq!(found["data"][0]["id"], "evt");
    let too_early = json!({"event_ids":["evt"],"timeframe_start":"2026-01-29T23:59:59.999Z"});
    assert_eq!(s.call(READ, "search_events", too_early, 400)["status"], 400);
    s.call(READ, "search_events", json!({"event_ids":[]}), 400);
}

#[test]
fn arguments_cannot_select_another_operation_or_override_authorization() {
    let s = Server::start(false);
    s.call(KEY, "fetch_invoice", json!({"invoice_id":"summary"}), 400);
    s.call(KEY, "fetch_invoice", json!({"invoice_id":"upcoming"}), 400);
    for args in [
        json!({"authorization":"Bearer twin-synthetic-test"}),
        json!({"customer_id":"anything","method":"POST","path":"/ingest"}),
        json!({"customer_id":"anything","idempotency_key":"unavailable"}),
    ] {
        let reply = s.rpc(
            READ,
            "tools/call",
            json!({"name":"update_customer","arguments":args}),
        );
        assert_eq!(reply.body["error"]["code"], -32602);
    }
    let reply = s.rpc(
        KEY,
        "tools/call",
        json!({"name":"create_customer","arguments":{
        "name":"test","email":"a@example.invalid","idempotency_key":"invalid\r\nDry-Run: true"}}),
    );
    assert_eq!(reply.body["error"]["code"], -32602);
    assert_eq!(s.events(), json!([]));
}

#[test]
fn price_evaluation_shares_read_permissions_with_rest() {
    let s = Server::start(false);
    let customer = s.create("buyer");
    let item = s.call(KEY, "create_item", json!({"name":"Calls"}), 201);
    let metric = s.call(
        KEY,
        "create_metric",
        json!({"name":"Calls","item_id":item["id"],"description":null,
        "sql":"SELECT SUM(units) FROM events WHERE event_name = 'call'"}),
        201,
    );
    let price = json!({"name":"Calls","item_id":item["id"],"billable_metric_id":metric["id"],"model_type":"unit",
        "currency":"USD","cadence":"monthly","unit_config":{"unit_amount":"2"}});
    s.call(READ, "create_price", price.clone(), 403);
    let stored = s.call(KEY, "create_price", price, 201);
    let before = s.events();
    let mut args = json!({"customer_id":customer["id"],"timeframe_start":"2026-02-28T00:00:00Z",
        "timeframe_end":"2026-03-01T00:00:00Z"});
    let path = format!("/prices/{}/evaluate", stored["id"].as_str().unwrap());
    let raw = s.rest(
        &path,
        Options {
            method: "POST",
            key: Some(READ),
            body: Some(args.clone()),
            ..Default::default()
        },
    );
    assert_eq!(raw.status, 200);
    args["price_id"] = stored["id"].clone();
    assert_eq!(s.call(READ, "evaluate_price", args.clone(), 200), raw.body);
    args.as_object_mut().unwrap().remove("price_id");
    args["price_evaluations"] = json!([{"price_id":stored["id"]}]);
    let multiple = s.call(READ, "evaluate_multiple_prices", args.clone(), 200);
    assert_eq!(multiple["data"][0]["price_groups"], raw.body["data"]);
    args["events"] =
        json!([{"event_name":"call","timestamp":"2026-02-28T01:00:00Z","properties":{"units":2}}]);
    let preview = s.call(READ, "evaluate_preview_events", args, 200);
    assert_eq!(preview["data"][0]["price_groups"][0]["amount"], "4.00");
    assert_eq!(s.events(), before);
}

#[test]
fn oversized_page_is_an_error_and_can_be_split_by_cursor() {
    let s = Server::start(false);
    for name in ["first", "second"] {
        let created=s.rest("/customers",Options{method:"POST",
            body: Some(json!({"name":name,"email":"a@example.invalid","metadata":{"memo":"a".repeat(510_000)}})),
            ..Default::default()});
        assert_eq!(created.status, 201);
    }
    let reply = s.rpc(READ, "tools/call", json!({"name":"list_customers"}));
    let result = &reply.body["result"];
    assert_eq!(result["isError"], true);
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("smaller limit")
    );
    let first = s.call(READ, "list_customers", json!({"limit":1}), 200);
    let cursor = first["pagination_metadata"]["next_cursor"]
        .as_str()
        .unwrap();
    let next = s.rest(&format!("/customers?cursor={cursor}"), Options::default());
    assert_eq!(next.status, 200);
    assert_ne!(first["data"][0]["id"], next.body["data"][0]["id"]);
    assert_eq!(next.body["pagination_metadata"]["has_more"], false);
}
