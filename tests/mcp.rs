//! Exercise the compiled service over loopback using synthetic credentials.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "mcp/sdk.rs"]
mod sdk;
#[path = "mcp/server.rs"]
mod server;
#[path = "vcr/strict.rs"]
mod strict;

use common::{KEY, Options};
use serde_json::{Value, json};
use server::{NONE, READ, Server};

#[track_caller]
fn problem(body: &Value, status: u16, kind: &str) {
    assert_eq!(body["status"], status);
    assert_eq!(
        body["type"],
        format!("https://docs.withorb.com/reference/error-responses#{status}-{kind}")
    );
    if kind == "request-validation-errors" {
        assert!(!body["validation_errors"].as_array().unwrap().is_empty());
    }
}

#[test]
fn discovery_agrees_with_guide_openapi_and_both_inventories() {
    let s = Server::start(false);
    let list = s.rpc(READ, "tools/list", json!({}));
    assert_eq!(list.status, 200);
    // Local discovery is independent of permission. Invocation is scoped.
    for key in [NONE, KEY] {
        assert_eq!(s.rpc(key, "tools/list", json!({})).body, list.body);
    }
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
        s.call(
            NONE,
            c[0],
            args.clone(),
            if c[0] == "ping" { 200 } else { 403 },
        );
        let tool = tools.iter().find(|t| t["name"] == c[0]).unwrap();
        jsonschema::validator_for(&tool["inputSchema"]).unwrap();
        assert_eq!(
            tool["description"],
            format!("Inferred from {} /v1{}", c[2], c[3])
        );
        let schema = &tool["inputSchema"];
        assert_eq!(schema["additionalProperties"], false);
        for field in args.as_object().unwrap().keys() {
            assert!(
                schema["required"]
                    .as_array()
                    .unwrap()
                    .contains(&json!(field))
            );
            assert!(schema["properties"][field].is_object());
        }
        let key = schema["properties"].get("idempotency_key");
        assert_eq!(key.is_some(), c[2] == "POST");
        if let Some(key) = key {
            assert_eq!(key["maxLength"], 64);
        }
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
        problem(&reply.body, 401, "authentication-error");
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
    for (requested, selected) in [("2025-03-26", "2025-03-26"), ("unknown", "2025-06-18")] {
        let init = s.rpc(READ, "initialize", json!({"protocolVersion":requested}));
        assert_eq!(init.body["result"]["protocolVersion"], selected);
    }
    let notification = json!({"jsonrpc":"2.0","method":"notifications/initialized"});
    assert_eq!(s.post(READ, notification.clone(), &[]).status, 202);
    assert_eq!(
        s.rpc(READ, "tools/list", json!({})).body["result"]["tools"]
            .as_array()
            .unwrap()
            .len(),
        114
    );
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
    assert_eq!(
        s.call(READ, "list_customers", json!({}), 200)["data"],
        json!([])
    );
    assert_eq!(
        s.call(
            READ,
            "get_event_volume",
            json!({"timeframe_start":"2026-02-28T23:00:00Z"}),
            200
        )["data"][0]["count"],
        0
    );
}

#[test]
fn scoped_customer_edit_and_once_encoded_alias_share_rest_state() {
    let s = Server::start(false);
    let alias = "a/b%2F+?&界";
    let row = s.create(alias);
    let id = &row["id"];
    let path = format!("/customers/{}", id.as_str().unwrap());
    let external = "/customers/external_customer_id/a%2Fb%252F%2B%3F%26%E7%95%8C";
    for target in [path.as_str(), external] {
        let reply = s.rest(target, Options::default());
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, row);
    }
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
    let forbidden = s.rest(
        &path,
        Options {
            method: "PUT",
            key: Some(READ),
            body: Some(json!({"name":"Edited","metadata":{"origin":"tool"}})),
            ..Default::default()
        },
    );
    assert_eq!(forbidden.status, 403);
    assert_eq!(denial, forbidden.body);
    assert_eq!(s.rest(&path, Options::default()).body, row);
    assert_eq!(s.events(), before);
    let updated = s.call(KEY, "update_customer", args, 200);
    assert_eq!(updated["name"], "Edited");
    assert_eq!(s.rest(&path, Options::default()).body, updated);
    assert_eq!(s.rest(external, Options::default()).body, updated);
    let events = s.events();
    assert_eq!(events.as_array().unwrap().len(), 2);
    assert_eq!(events[1]["payload"]["type"], "customer.edited");
    assert_eq!(
        events[1]["payload"]["properties"]["previous_attributes"]["name"],
        alias
    );
    let missing = s.call(
        READ,
        "fetch_customer",
        json!({"customer_id":"unknown"}),
        404,
    );
    problem(&missing, 404, "resource-not-found");
    let raw = s.rest("/customers/unknown", Options::default());
    assert_eq!(raw.status, 404);
    assert_eq!(missing, raw.body);
    assert_eq!(s.events(), events);
}

#[test]
fn post_replay_conflict_revocation_and_one_event() {
    let s = Server::start(false);
    let body = json!({"name":"Twin","email":"a@example.invalid","metadata":null});
    let mut args = body.clone();
    let key = "x".repeat(64);
    args["idempotency_key"] = json!("x".repeat(65));
    let invalid = s.call(KEY, "create_customer", args.clone(), 400);
    problem(&invalid, 400, "request-validation-errors");
    assert_eq!(
        s.call(READ, "list_customers", json!({}), 200)["data"],
        json!([])
    );
    assert_eq!(s.events(), json!([]));
    args["idempotency_key"] = json!(key);
    let row = s.call(KEY, "create_customer", args.clone(), 201);
    let path = format!("/customers/{}", row["id"].as_str().unwrap());
    assert_eq!(s.rest(&path, Options::default()).body, row);
    s.control(json!({"op":"advance","to":"2026-03-02T23:59:59Z"}));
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
    assert_eq!(replay.headers["idempotency-key"], key);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, row);
    s.call(READ, "create_customer", args.clone(), 403);
    let mut other = args.clone();
    other["name"] = json!("changed");
    let conflict = s.call(KEY, "create_customer", other, 409);
    problem(&conflict, 409, "resource-conflict");
    s.control(json!({"op":"revoke","key":KEY}));
    let revoked = s.rpc(
        KEY,
        "tools/call",
        json!({"name":"create_customer","arguments":args}),
    );
    assert_eq!(revoked.status, 401);
    problem(&revoked.body, 401, "authentication-error");
    assert_eq!(s.rpc(KEY, "tools/list", json!({})).status, 401);
    assert_eq!(
        s.call(READ, "list_customers", json!({}), 200)["data"],
        json!([row])
    );
    let events = s.events();
    assert_eq!(events.as_array().unwrap().len(), 1);
    assert_eq!(events[0]["payload"]["type"], "customer.created");
    assert_eq!(events[0]["payload"]["customer"]["id"], row["id"]);
}

#[test]
fn cash_replay_across_mcp_and_rest_preserves_one_exact_increment() {
    let s = Server::start(false);
    let customer = s.call(
        KEY,
        "create_customer",
        json!({"name":"Cash","email":"cash@example.invalid","currency":"USD"}),
        201,
    );
    let id = customer["id"].as_str().unwrap();
    let path = format!("/customers/{id}");
    let history = format!("{path}/balance_transactions");
    assert_eq!(s.rest(&path, Options::default()).body, customer);
    assert_eq!(customer["balance"], "0.00");
    let args =
        json!({"customer_id":id,"type":"increment","amount":"3.50","idempotency_key":"cash"});
    let tool = "create_customer_balance_transaction";
    let tx = s.call(KEY, tool, args.clone(), 200);
    assert_eq!(tx["amount"], "3.50");
    assert_eq!(tx["starting_balance"], "0.00");
    assert_eq!(tx["ending_balance"], "3.50");
    let check = || {
        let page = s.rest(&history, Options::default());
        assert_eq!(page.status, 200);
        assert_eq!(page.body["data"], json!([tx]));
        assert_eq!(
            page.body["pagination_metadata"],
            json!({"has_more":false,"next_cursor":null})
        );
        let current = s.rest(&path, Options::default());
        assert_eq!(current.status, 200);
        assert_eq!(current.body["currency"], "USD");
        assert_eq!(current.body["balance"], "3.50");
    };
    check();
    let before = s.events();
    assert_eq!(s.call(KEY, tool, args.clone(), 200), tx);
    check();
    let post = |amount: &str| {
        s.rest(
            &history,
            Options {
                method: "POST",
                headers: &[("Idempotency-Key", "cash")],
                body: Some(json!({"type":"increment","amount":amount})),
                ..Default::default()
            },
        )
    };
    let mut changed = args;
    changed["amount"] = json!("3.51");
    let denied = s.call(KEY, tool, changed, 409);
    problem(&denied, 409, "resource-conflict");
    check();
    let conflict = post("3.51");
    assert_eq!(conflict.status, 409);
    assert_eq!(conflict.body, denied);
    assert!(!conflict.headers.contains_key("idempotent-replayed"));
    check();
    let retry = post("3.50");
    assert_eq!(retry.status, 200);
    assert_eq!(retry.headers["idempotency-key"], "cash");
    assert_eq!(retry.headers["idempotent-replayed"], "true");
    assert_eq!(retry.body, tx);
    check();
    assert_eq!(s.events(), before);
}

#[test]
fn quotas_and_filter_bounds_cross_transports() {
    let s = Server::start(true);
    let row = s.create("first");
    let before = s.events();
    assert_eq!(before.as_array().unwrap().len(), 1);
    assert_eq!(before[0]["payload"]["type"], "customer.created");
    assert_eq!(before[0]["payload"]["customer"]["id"], row["id"]);
    let at = &row["created_at"];
    let error = s.call(
        KEY,
        "create_customer",
        json!({"name":"second","email":"a@example.invalid"}),
        429,
    );
    problem(&error, 429, "too-many-requests");
    for (op, expected) in [("gte", json!([row])), ("gt", json!([]))] {
        let path = format!("/customers?created_at%5B{op}%5D={}", at.as_str().unwrap());
        let raw = s.rest(&path, Options::default());
        assert_eq!(raw.status, 200);
        assert_eq!(raw.body["data"], expected);
        assert_eq!(
            s.call(
                READ,
                "list_customers",
                json!({format!("created_at_{op}"):at}),
                200
            ),
            raw.body
        );
    }
    for (args, query) in [
        (json!({"limit":0}), "limit=0"),
        (json!({"limit":101}), "limit=101"),
        (json!({"cursor":"broken"}), "cursor=broken"),
    ] {
        let error = s.call(READ, "list_customers", args, 400);
        problem(&error, 400, "request-validation-errors");
        let raw = s.rest(&format!("/customers?{query}"), Options::default());
        assert_eq!(raw.status, 400);
        assert_eq!(raw.body, error);
    }
    assert_eq!(s.events(), before);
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
    let found = s.call(READ, "search_events", args.clone(), 200);
    assert_eq!(found["data"].as_array().unwrap().len(), 1);
    assert_eq!(found["data"][0]["id"], "evt");
    let too_early = json!({"event_ids":["evt"],"timeframe_start":"2026-01-29T23:59:59.999Z"});
    let error = s.call(READ, "search_events", too_early.clone(), 400);
    problem(&error, 400, "request-validation-errors");
    assert_eq!(
        error["validation_errors"],
        json!(["Invalid or missing timeframe (maximum 30 days)"])
    );
    s.call(READ, "search_events", json!({"event_ids":[]}), 400);
    // The guide's 30-day restriction applies to MCP. The twin still accepts
    // this same interval through REST (spec/events.md, event search).
    let raw = s.rest(
        "/events/search",
        Options {
            method: "POST",
            key: Some(READ),
            body: Some(too_early),
            ..Default::default()
        },
    );
    assert_eq!(raw.status, 200);
    assert_eq!(raw.body, found);
    assert_eq!(s.call(READ, "search_events", args, 200), found);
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
    let initial = s.events();
    let denial = s.call(READ, "create_price", price.clone(), 403);
    assert_eq!(denial["type"], "about:blank");
    assert_eq!(
        s.call(READ, "list_prices", json!({}), 200)["data"],
        json!([])
    );
    assert_eq!(s.events(), initial);
    let stored = s.call(KEY, "create_price", price.clone(), 201);
    assert_eq!(
        s.call(READ, "list_prices", json!({}), 200)["data"],
        json!([stored])
    );

    // A real subscription and one stored unit make a leaking preview visible
    // both in event volume and the customer's independent cost projection.
    let plan = s.call(
        KEY,
        "create_plan",
        json!({"name":"Calls","currency":"USD","prices":[{"price":price}]}),
        201,
    );
    let sub = s.call(
        KEY,
        "create_subscription",
        json!({"customer_id":customer["id"],"plan_id":plan["id"]}),
        201,
    );
    assert_eq!(sub["plan"]["id"], plan["id"]);
    let start = "2026-03-01T00:00:00Z";
    let end = "2026-03-02T00:00:00Z";
    let accepted = s.rest(
        "/ingest",
        Options {
            method: "POST",
            body: Some(
                json!({"events":[{"customer_id":customer["id"],"event_name":"call",
            "timestamp":start,"properties":{"units":1},"idempotency_key":"stored"}]}),
            ),
            ..Default::default()
        },
    );
    assert_eq!(accepted.status, 200);
    assert_eq!(accepted.body["validation_failed"], json!([]));
    s.control(json!({"op":"advance","to":end}));
    let before = s.events();
    let mut args =
        json!({"customer_id":customer["id"],"timeframe_start":start,"timeframe_end":end});
    let read = |path: &str| {
        let reply = s.rest(path, Options::default());
        assert_eq!(reply.status, 200);
        reply.body
    };
    let query = format!("timeframe_start={start}&timeframe_end={end}");
    let costs_path = format!(
        "/customers/{}/costs?{query}",
        customer["id"].as_str().unwrap()
    );
    let volume_path = format!("/events/volume?{query}&limit=100");
    let costs = read(&costs_path);
    assert_eq!(costs["data"][0]["total"], "2.00");
    let volume = read(&volume_path);
    assert_eq!(
        volume["data"]
            .as_array()
            .unwrap()
            .iter()
            .map(|hour| hour["count"].as_u64().unwrap())
            .sum::<u64>(),
        1
    );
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
    assert_eq!(raw.body["data"][0]["amount"], "2.00");
    args["price_id"] = stored["id"].clone();
    assert_eq!(s.call(READ, "evaluate_price", args.clone(), 200), raw.body);
    args.as_object_mut().unwrap().remove("price_id");
    args["price_evaluations"] = json!([{"price_id":stored["id"]}]);
    let multiple = s.call(READ, "evaluate_multiple_prices", args.clone(), 200);
    assert_eq!(multiple["data"][0]["price_groups"], raw.body["data"]);
    args["events"] =
        json!([{"event_name":"call","timestamp":"2026-03-01T01:00:00Z","properties":{"units":2}}]);
    let preview = s.call(READ, "evaluate_preview_events", args.clone(), 200);
    let preview_rest = s.rest(
        "/prices/evaluate_preview_events",
        Options {
            method: "POST",
            key: Some(READ),
            body: Some(args),
            ..Default::default()
        },
    );
    assert_eq!(preview_rest.status, 200);
    assert_eq!(preview_rest.body, preview);
    assert_eq!(preview["data"].as_array().unwrap().len(), 1);
    assert_eq!(preview["data"][0]["price_id"], stored["id"]);
    assert_eq!(preview["data"][0]["currency"], "USD");
    assert_eq!(
        preview["data"][0]["price_groups"].as_array().unwrap().len(),
        1
    );
    assert_eq!(preview["data"][0]["price_groups"][0]["quantity"], 2);
    assert_eq!(preview["data"][0]["price_groups"][0]["amount"], "4.00");
    assert_eq!(read(&costs_path), costs);
    assert_eq!(read(&volume_path), volume);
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
    assert_eq!(reply.status, 200);
    let result = &reply.body["result"];
    assert_eq!(result["isError"], true);
    assert!(
        result["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("smaller limit")
    );
    let first = s.call(READ, "list_customers", json!({"limit":1}), 200);
    assert_eq!(first["data"].as_array().unwrap().len(), 1);
    assert_eq!(first["pagination_metadata"]["has_more"], true);
    let cursor = first["pagination_metadata"]["next_cursor"]
        .as_str()
        .unwrap();
    let next = s.rest(&format!("/customers?cursor={cursor}"), Options::default());
    assert_eq!(next.status, 200);
    assert_eq!(next.body["data"].as_array().unwrap().len(), 1);
    assert_ne!(first["data"][0]["id"], next.body["data"][0]["id"]);
    assert_eq!(
        next.body["pagination_metadata"].get("next_cursor"),
        Some(&Value::Null)
    );
    assert_eq!(next.body["pagination_metadata"]["has_more"], false);
}

// Twin-only probe. The guide says "about 1 MB" and leaves both the encoding
// and the measured part of the JSON-RPC response unspecified.
#[test]
fn local_mcp_size_limit_counts_encoded_result_bytes() {
    let s = Server::start(false);
    let id = s.create("size")["id"].as_str().unwrap().to_owned();
    let path = format!("/customers/{id}");
    let fetch = || {
        let reply = s.rpc(
            READ,
            "tools/call",
            json!({"name":"fetch_customer","arguments":{"customer_id":id}}),
        );
        assert_eq!(reply.status, 200);
        reply.body["result"].clone()
    };
    let set_memo = |memo: &str| {
        let updated = s.rest(
            &path,
            Options {
                method: "PUT",
                body: Some(json!({"metadata":{"memo":memo}})),
                ..Default::default()
            },
        );
        assert_eq!(updated.status, 200);
        let raw = s.rest(&path, Options::default());
        assert_eq!(raw.status, 200);
        assert_eq!(
            raw.body["metadata"]["memo"].as_str().unwrap().len(),
            memo.len()
        );
        assert!(raw.body["metadata"]["memo"] == memo);
    };
    // Include a multibyte character and a quote escaped twice in the result.
    let mut memo = String::from("界\"");
    set_memo(&memo);
    let baseline = fetch();
    assert_eq!(baseline["isError"], false);
    let bytes = serde_json::to_vec(&baseline).unwrap().len();
    memo.push_str(&"a".repeat(1_000_000 - bytes));
    set_memo(&memo);
    let exact = fetch();
    assert_eq!(exact["isError"], false);
    assert_eq!(serde_json::to_vec(&exact).unwrap().len(), 1_000_000);
    memo.push('a');
    set_memo(&memo);
    let over = fetch();
    assert_eq!(over["isError"], true);
    assert!(
        over["content"][0]["text"]
            .as_str()
            .unwrap()
            .contains("narrower filter")
    );
}

#[test]
#[ignore = "install both SDKs per sdk/README.md and orb v0.2.0 on PATH"]
fn shared_customer_pages() {
    let twin = Server::start(false);
    assert_eq!(twin.orb(&["version"])["version"], "v0.2.0");
    let pages = sdk::check(&twin, &mut [sdk::python(), sdk::typescript()]);
    let cursor = pages[0]["cursor"].as_str().unwrap();
    for (page, args) in [
        (0, vec!["customers", "list", "--limit", "20"]),
        (
            1,
            vec!["customers", "list", "--limit", "20", "--cursor", cursor],
        ),
    ] {
        let rows = twin.orb(&args);
        let ids = rows
            .as_array()
            .unwrap()
            .iter()
            .map(|row| &row["id"])
            .collect::<Vec<_>>();
        assert_eq!(json!(ids), pages[page]["ids"]);
    }
    assert_eq!(twin.events().as_array().unwrap().len(), 21);
}
