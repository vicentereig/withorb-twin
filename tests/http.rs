//! Exercise the real pipeline over loopback. Only this integration binary
//! registers the synthetic customer resource, with the archived wire shapes.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "http/public.rs"]
mod public;
#[path = "vcr/strict.rs"]
mod strict;

use anyhow::Result;
use common::{KEY, Options, Reply, request};
use hyper::{Method, server::conn::http1, service::service_fn};
use hyper_util::rt::TokioIo;
use orb_twin::{
    fixture,
    http::{self, App, Input, Routes},
    runtime::{Control, Instant, State},
};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Read, Write},
    net::TcpStream,
    path::Path,
    sync::Arc,
    time::Duration,
};
use tempfile::TempDir;

fn create(input: &Input, state: &mut State) -> Result<http::Reply> {
    let body = input.body.as_ref().unwrap();
    let id = state.allocate("cust")?;
    let row = json!({
        "id":id,"created_at":state.now(),"name":body["name"],"email":body["email"],
        "external_customer_id":body["external_customer_id"],"timezone":"UTC","balance":"0.00",
        "payment_provider_id":null,"payment_provider":null,"shipping_address":null,
        "billing_address":null,"metadata":{},"tax_id":null,"tax_ids":[],"currency":null,
        "auto_collection":false,"auto_issuance":null,"exempt_from_automated_tax":null,
        "email_delivery":false,"additional_emails":[],"portal_url":null,
        "hierarchy":{"parent":null,"children":[]}
    });
    state.resources.insert(format!("row.{id}"), row.clone());
    state.emit(&id, json!({"created":id}), None)?;
    match input
        .headers
        .get("x-fixture-outcome")
        .and_then(|v| v.to_str().ok())
    {
        Some("error") => anyhow::bail!("synthetic internal failure"),
        Some("malformed") => Ok(http::json(201, json!({"id":id}))),
        Some("conflict") => Ok(http::problem(409, "resource-conflict", "Busy")),
        _ => Ok(http::json(201, row).header("x-fixture-id", &id)),
    }
}

fn list(input: &Input, state: &mut State) -> Result<http::Reply> {
    let mut rows = vec![];
    for (key, row) in &state.resources {
        if !key.starts_with("row.") {
            continue;
        }
        let at: Instant = serde_json::from_value(row["created_at"].clone())?;
        if let Some(from) = input.param("created_at[gte]")
            && at < from.parse::<Instant>()?
        {
            continue;
        }
        if let Some(until) = input.param("created_at[lt]")
            && at >= until.parse::<Instant>()?
        {
            continue;
        }
        rows.push(row.clone());
    }
    input.page(rows)
}

fn routes() -> Result<Routes> {
    let mut routes = Routes::load()?;
    routes.add(Method::GET, "/ping", |_, _| {
        Ok(http::json(200, json!({"response":"pong"})))
    })?;
    routes.add(Method::POST, "/customers", create)?;
    routes.add(Method::GET, "/customers", list)?;
    routes.add(Method::PUT, "/customers/{customer_id}", |input, state| {
        let id = &input.params["customer_id"];
        let row = state.resources.get_mut(&format!("row.{id}")).unwrap();
        row["name"] = input.body.as_ref().unwrap()["name"].clone();
        Ok(http::json(200, row.clone()))
    })?;
    routes.add(
        Method::DELETE,
        "/customers/{customer_id}",
        |input, state| {
            state
                .resources
                .remove(&format!("row.{}", input.params["customer_id"]));
            Ok(http::json(204, Value::Null))
        },
    )?;
    // Register the overlapping credit route first to exercise prefix precedence.
    routes.add(Method::GET, "/customers/{customer_id}/credits", |_, _| {
        Ok(http::problem(404, "feature-not-available", "Disabled"))
    })?;
    routes.add(
        Method::GET,
        "/customers/external_customer_id/{external_customer_id}",
        |input, state| {
            Ok(state
                .resources
                .values()
                .find(|r| r["external_customer_id"] == input.params["external_customer_id"])
                .map(|r| http::json(200, r.clone()))
                .unwrap_or_else(|| http::problem(404, "resource-not-found", "Missing")))
        },
    )?;
    for (method, path) in [
        (Method::POST, "/events/search"),
        (Method::POST, "/account/billing_entities"),
    ] {
        routes.add(method, path, |_, _| {
            Ok(http::problem(404, "feature-not-available", "Disabled"))
        })?;
    }
    routes.add(Method::POST, "/ingest", |_, s| {
        s.emit("fixture", json!({"batch":true}), None)?;
        Ok(http::json(200, json!({"validation_failed":[]})))
    })?;
    Ok(routes)
}

struct Server {
    _runtime: tokio::runtime::Runtime,
    dir: TempDir,
    scope: Value,
    base: String,
}

impl Server {
    fn start() -> Self {
        Self::new(None, "synthetic", "test", json!({}))
    }
    fn new(db: Option<&Path>, account: &str, mode: &str, settings: Value) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let dir = tempfile::tempdir().unwrap();
        let scope = json!({"run":"http","account":account,"mode":mode});
        let base = runtime.block_on(async {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let base = format!("http://{}/v1", listener.local_addr().unwrap());
            let startup = fixture::load(fixture::Options::default()).unwrap();
            let active =
                Control::start(startup, base.clone(), Some(&dir.path().join("ctl")), db).unwrap();
            let app = Arc::new(App {
                active,
                routes: routes().unwrap(),
            });
            tokio::spawn(async move {
                while let Ok((stream, _)) = listener.accept().await {
                    let app = app.clone();
                    tokio::spawn(async move {
                        let _ = http1::Builder::new()
                            .serve_connection(
                                TokioIo::new(stream),
                                service_fn(move |req| app.clone().serve(req)),
                            )
                            .await;
                    });
                }
            });
            base
        });
        let server = Self {
            dir,
            scope,
            base,
            _runtime: runtime,
        };
        server.control(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
        server
    }
    fn control(&self, command: Value) -> Value {
        let result = control::exchange(
            &self.dir.path().join("ctl/control.sock"),
            json!({"scope":self.scope,"command":command}),
        );
        assert!(result.get("error").is_none(), "{result}");
        result
    }
    fn inspect(&self) -> Value {
        self.control(json!({"op":"inspect"}))
    }
    fn call(&self, path: &str, options: Options) -> Reply {
        request(&self.base, path, options).unwrap()
    }
    fn get(&self, path: &str) -> Reply {
        self.call(path, Options::default())
    }
    fn observed_customers(&self) -> Value {
        let reply = self.call(
            "/customers",
            Options {
                key: Some("twin-reader"),
                ..Default::default()
            },
        );
        assert_eq!(reply.status, 200);
        reply.body["data"].clone()
    }
    fn post(&self, key: &str, body: Value) -> Reply {
        self.call(
            "/customers",
            Options {
                method: "POST",
                headers: &[("idempotency-key", key)],
                body: Some(body),
                ..Options::default()
            },
        )
    }
    fn advance(&self, to: &str) {
        self.control(json!({"op":"advance","to":to}));
    }
}

fn customer() -> Value {
    json!({"email":"a@example.invalid","name":"A"})
}
fn problem(reply: &Reply, status: u16, suffix: &str) {
    assert_eq!(reply.status, status, "{reply:?}");
    assert_eq!(reply.body["status"], status);
    assert_eq!(
        reply.body["type"],
        if status == 403 {
            "about:blank".to_owned()
        } else {
            format!("https://docs.withorb.com/reference/error-responses#{status}-{suffix}")
        }
    );
    for field in ["title", "detail"] {
        assert!(reply.body[field].is_string());
    }
    if suffix == "request-validation-errors" {
        assert!(reply.body["validation_errors"].is_array());
        // The item schema is unconstrained. Strings are a twin convention.
        assert!(reply.body["validation_errors"][0].is_string());
    }
}

#[test]
fn revocation_and_resource_permissions_precede_validation_and_replay() {
    let settings = json!({"keys":[KEY,"twin-reader","twin-writer","twin-none"],
        "permissions":{"twin-reader":{"resources":{"customers":"read","events":"read"}},
        "twin-writer":{"resources":{"customers":"write","billing_entities":"write"}},
        "twin-none":{"resources":{"customers":"none"}}}});
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("run.sqlite");
    let start = || Server::new(Some(&db), "synthetic", "test", settings.clone());
    let server = start();
    let original = server.post("mutate", customer());
    assert_eq!(original.status, 201, "{original:?}");
    let before = server.inspect();
    let attempt = |s: &Server, key| {
        s.call(
            "/customers",
            Options {
                key: Some(key),
                method: "POST",
                headers: &[("Idempotency-Key", "mutate")],
                body: Some(customer()),
            },
        )
    };
    let read = |s: &Server, key, path| {
        s.call(
            path,
            Options {
                key: Some(key),
                ..Options::default()
            },
        )
    };
    problem(&attempt(&server, "twin-reader"), 403, "");
    problem(&read(&server, "twin-none", "/customers?limit=0"), 403, "");
    assert_eq!(
        read(&server, "twin-reader", "/customers").body["data"][0],
        original.body
    );
    assert_eq!(read(&server, "twin-none", "/ping").status, 200);
    problem(
        &read(&server, "twin-reader", "/customers/x/credits"),
        404,
        "feature-not-available",
    );
    for (path, key, status) in [
        ("/account/billing_entities", "twin-writer", 403),
        ("/events/search", "twin-reader", 400),
        ("/ingest", "twin-reader", 403),
    ] {
        assert_eq!(
            server
                .call(
                    path,
                    Options {
                        method: "POST",
                        key: Some(key),
                        ..Options::default()
                    }
                )
                .status,
            status
        );
    }
    server.control(json!({"op":"revoke","key":KEY}));
    for current in [&server, &start()] {
        problem(&current.get("/ping"), 401, "authentication-error");
        let denied = current.post("mutate", customer());
        problem(&denied, 401, "authentication-error");
        assert!(!denied.headers.contains_key("idempotency-key"));
        assert!(!denied.headers.contains_key("idempotent-replayed"));
        let replay = attempt(current, "twin-writer");
        assert_eq!(replay.headers["idempotent-replayed"], "true");
        assert_eq!(replay.body, original.body);
        assert_eq!(current.inspect(), before);
        assert!(!current.inspect().to_string().contains(KEY));
    }
}

// Hyper sends 100 Continue when the application first polls the body. Wait for
// that signal to race a reserved key without sleeping or adding a service hook.
fn hold(server: &Server, key: &str, len: usize) -> BufReader<TcpStream> {
    let host = server
        .base
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix("/v1")
        .unwrap();
    let mut stream = TcpStream::connect(host).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    write!(stream,"POST /v1/customers HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {KEY}\r\nIdempotency-Key: {key}\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n").unwrap();
    let mut reader = BufReader::new(stream);
    let mut first = String::new();
    reader.read_line(&mut first).unwrap();
    assert_eq!(first, "HTTP/1.1 100 Continue\r\n");
    first.clear();
    reader.read_line(&mut first).unwrap();
    assert_eq!(first, "\r\n");
    reader
}

#[test]
fn in_flight_conflict_then_atomic_replay_expires_from_completion() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("shared.sqlite");
    let start = || {
        Server::new(
            Some(&db),
            "synthetic",
            "test",
            json!({"keys":[KEY,"twin-reader"]}),
        )
    };
    let server = start();
    let peer = start();
    let key = "z".repeat(64);
    let raw = r#"{ "name": "A", "email": "a@example.invalid" }"#;
    let mut upload = hold(&server, &key, raw.len());
    for s in [&server, &peer] {
        let conflict = s.post(&key, customer());
        problem(&conflict, 409, "resource-conflict");
        assert!(!conflict.headers.contains_key("idempotent-replayed"));
        assert_eq!(s.observed_customers(), json!([]));
        assert_eq!(s.inspect()["outbox"], json!([]));
    }
    peer.advance("2026-03-01T01:00:00Z");
    upload.get_mut().write_all(raw.as_bytes()).unwrap();
    let mut response = String::new();
    upload.read_to_string(&mut response).unwrap();
    let (headers, body) = response.split_once("\r\n\r\n").unwrap();
    assert!(headers.starts_with("HTTP/1.1 201"), "{response}");
    assert!(headers.contains(&format!("idempotency-key: {key}")));
    assert!(!headers.contains("idempotent-replayed"));
    let original: Value = serde_json::from_str(body).unwrap();
    drop(upload);
    drop(server);
    drop(peer);
    let server = start();
    let peer = start();
    for at in ["2026-03-03T00:00:00Z", "2026-03-03T00:59:59.999999999Z"] {
        server.advance(at);
        let replay = peer.post(&key, customer());
        assert_eq!(replay.status, 201);
        assert_eq!(replay.headers["idempotency-key"], key);
        assert_eq!(replay.headers["idempotent-replayed"], "true");
        assert_eq!(
            replay.headers["x-fixture-id"].to_str().unwrap(),
            original["id"]
        );
        assert_eq!(replay.body, original);
        let mut changed = customer();
        changed["metadata"] = Value::Null;
        problem(&server.post(&key, changed), 409, "resource-conflict");
        assert_eq!(server.inspect()["outbox"].as_array().unwrap().len(), 1);
        assert_eq!(server.inspect()["replay_count"], 1);
        assert_eq!(server.observed_customers(), json!([original]));
    }
    peer.advance("2026-03-03T01:00:00Z");
    let new = server.post(&key, customer());
    assert_eq!(new.status, 201);
    assert_ne!(new.body["id"], original["id"]);
    assert!(!new.headers.contains_key("idempotent-replayed"));
    assert_eq!(peer.inspect()["outbox"].as_array().unwrap().len(), 2);
    assert_eq!(peer.observed_customers(), json!([new.body, original]));
}

#[test]
fn tied_rows_resume_strictly_and_tokens_bind_scope_and_filters() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("shared.sqlite");
    let server = Server::new(Some(&db), "synthetic", "test", json!({}));
    let mut ids = Vec::new();
    for i in 0..21 {
        let r = server.post(&format!("row{i}"), customer());
        assert_eq!(r.status, 201, "{r:?}");
        ids.push(r.body["id"].as_str().unwrap().to_owned());
    }
    ids.sort();
    ids.reverse();
    let first = server.get("/customers").body;
    assert_eq!(first["data"].as_array().unwrap().len(), 20);
    assert_eq!(first["pagination_metadata"]["has_more"], true);
    let token = first["pagination_metadata"]["next_cursor"]
        .as_str()
        .unwrap();
    let next = format!("/customers?cursor={token}");
    let last = server.get(&next).body;
    let end = json!({"has_more":false,"next_cursor":null});
    assert_eq!(last["pagination_metadata"], end);
    assert_eq!(last["data"].as_array().unwrap().len(), 1);
    let got: Vec<_> = [&first, &last]
        .iter()
        .flat_map(|p| p["data"].as_array().unwrap())
        .map(|r| r["id"].as_str().unwrap())
        .collect();
    assert_eq!(got, ids);
    assert_eq!(
        server.get("/customers?limit=21").body["pagination_metadata"],
        end
    );
    for (account, mode) in [("other", "test"), ("synthetic", "live")] {
        let other = Server::new(Some(&db), account, mode, json!({}));
        problem(&other.get(&next), 400, "request-validation-errors");
        assert_eq!(
            other.get("/customers").body,
            json!({"data":[],"pagination_metadata":end})
        );
        let created = other.post("row0", customer());
        assert_eq!(created.status, 201);
        assert!(!created.headers.contains_key("idempotent-replayed"));
        assert!(!ids.contains(&created.body["id"].as_str().unwrap().to_owned()));
    }
    for query in [
        "limit=0",
        "limit=101",
        "limit=1&limit=2",
        "limit=1.1",
        "cursor=malformed",
        "cursor=%ff",
        "created_at%5Bgte%5D=bad",
        &format!("cursor={token}&created_at%5Bgte%5D=2026-03-01T00:00:00Z"),
    ] {
        problem(
            &server.get(&format!("/customers?{query}")),
            400,
            "request-validation-errors",
        );
    }
    server.advance("2026-03-01T00:00:01Z");
    let newest = server.post("new", customer());
    assert_eq!(
        server
            .get("/customers?created_at%5Bgte%5D=2026-03-01T00:00:01Z")
            .body["data"],
        json!([newest.body])
    );
    assert_eq!(
        server
            .get("/customers?created_at%5Blt%5D=2026-03-01T00:00:00Z")
            .body["data"],
        json!([])
    );
    assert_eq!(server.get(&next).body, last);
}

#[test]
fn customer_alias_can_equal_a_nested_route_literal() {
    let s = Server::start();
    let mut body = customer();
    body["external_customer_id"] = json!("credits");
    let created = s.post("alias", body);
    assert_eq!(created.status, 201);
    for alias in ["credits", "%63redits"] {
        let reply = s.get(&format!("/customers/external_customer_id/{alias}"));
        assert_eq!(reply.status, 200);
        assert_eq!(reply.body, created.body);
    }
    problem(
        &s.get("/customers/id/credits"),
        404,
        "feature-not-available",
    );
}

#[test]
fn dry_run_rejects_keys_even_for_methods_without_replay() {
    let s = Server::start();
    let created = s.post("new", customer());
    let path = format!("/customers/{}", created.body["id"].as_str().unwrap());
    for (method, status) in [("PUT", 200), ("DELETE", 204)] {
        let send = |headers| {
            s.call(
                &path,
                Options {
                    method,
                    headers,
                    body: (method == "PUT").then(|| json!({"name":"Preview"})),
                    ..Options::default()
                },
            )
        };
        let preview = send(&[("Dry-Run", "true")]);
        assert_eq!(preview.status, status);
        assert_eq!(preview.headers["orb-dry-run"], "true");
        problem(
            &send(&[("Dry-Run", "true"), ("Idempotency-Key", "dry")]),
            400,
            "request-validation-errors",
        );
        assert_eq!(s.get("/customers").body["data"], json!([created.body]));
    }
}

#[test]
fn dry_run_rolls_back_ids_outbox_and_rows_and_put_ignores_keys() {
    let s = Server::start();
    let empty = s.inspect();
    let mut body = customer();
    body["external_customer_id"] = json!("a/b%2F+c?");
    let dry = s.call(
        "/customers",
        Options {
            method: "POST",
            headers: &[("Dry-Run", "True")],
            body: Some(body.clone()),
            ..Options::default()
        },
    );
    assert_eq!(dry.status, 201);
    assert_eq!(dry.headers["orb-dry-run"], "true");
    problem(
        &s.call(
            "/customers",
            Options {
                method: "POST",
                headers: &[("Dry-Run", "true"), ("Idempotency-Key", "dry")],
                body: Some(body.clone()),
                ..Options::default()
            },
        ),
        400,
        "request-validation-errors",
    );
    assert_eq!(s.inspect(), empty);
    assert_eq!(s.get("/customers").body["data"], json!([]));
    let created = s.post("dry", body);
    assert_eq!(created.body, dry.body);
    let alias = "/customers/external_customer_id/a%2Fb%252F+c%3F";
    assert_eq!(s.get(alias).body, created.body);
    let path = format!("/customers/{}", created.body["id"].as_str().unwrap());
    for name in ["Edited", "Edited again"] {
        let put = s.call(
            &path,
            Options {
                method: "PUT",
                headers: &[("Idempotency-Key", "dry")],
                body: Some(json!({"name":name})),
                ..Options::default()
            },
        );
        assert_eq!(put.status, 200);
        assert_eq!(s.get(alias).body["name"], name);
        assert!(
            !put.headers.contains_key("idempotent-replayed")
                && !put.headers.contains_key("idempotency-key")
        );
    }
    let delete = s.call(
        &path,
        Options {
            method: "DELETE",
            headers: &[("Idempotency-Key", "dry")],
            ..Options::default()
        },
    );
    assert_eq!(delete.status, 204);
    assert_eq!(delete.body, Value::Null);
    assert!(
        !delete.headers.contains_key("content-type")
            && !delete.headers.contains_key("idempotency-key")
    );
    problem(&s.get(alias), 404, "resource-not-found");
}

#[test]
fn validation_failed_response_and_handler_errors_leave_no_effects() {
    let s = Server::new(
        None,
        "synthetic",
        "test",
        json!({"keys":[KEY,"twin-reader"]}),
    );
    let empty = s.inspect();
    let key = "x".repeat(64);
    for invalid in [
        Value::Null,
        json!({}),
        json!({"name":"A"}),
        json!({"email":"no","name":"x"}),
        json!({"email":"x@example.invalid","name":"y","id":"bad"}),
    ] {
        problem(&s.post(&key, invalid), 400, "request-validation-errors");
        assert_eq!(s.observed_customers(), json!([]));
        assert_eq!(s.inspect(), empty);
    }
    problem(
        &s.post(&"x".repeat(65), customer()),
        400,
        "request-validation-errors",
    );
    assert_eq!(s.observed_customers(), json!([]));
    assert_eq!(s.inspect(), empty);
    for (outcome, status) in [("error", 500), ("malformed", 500), ("conflict", 409)] {
        let failed = s.call(
            "/customers",
            Options {
                method: "POST",
                headers: &[("Idempotency-Key", &key), ("x-fixture-outcome", outcome)],
                body: Some(customer()),
                ..Options::default()
            },
        );
        if status == 500 {
            problem(&failed, 500, "internal-server-error");
            assert_eq!(failed.headers["transient-error"], "true");
        } else {
            problem(&failed, 409, "resource-conflict");
        }
        assert!(!failed.headers.contains_key("idempotent-replayed"));
        assert_eq!(s.observed_customers(), json!([]));
        assert_eq!(s.inspect(), empty);
    }
    let created = s.post(&key, customer());
    assert_eq!(created.status, 201);
    assert!(!created.headers.contains_key("idempotent-replayed"));
    let replay = s.post(&key, customer());
    assert_eq!(replay.status, 201);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, created.body);
    assert_eq!(s.observed_customers(), json!([created.body]));
    assert_eq!(s.inspect()["replay_count"], 1);
    assert_eq!(s.inspect()["outbox"].as_array().unwrap().len(), 1);
}

#[test]
fn opt_in_quota_recovers_on_virtual_boundary() {
    let s = Server::new(
        None,
        "synthetic",
        "test",
        json!({"flags":{"trial":true,"throttle":true}}),
    );
    assert_eq!(s.post("one", customer()).status, 201);
    problem(&s.post("two", customer()), 429, "too-many-requests");
    assert_eq!(s.get("/customers").status, 200);
    s.advance("2026-03-01T00:00:00.999999999Z");
    problem(&s.post("two", customer()), 429, "too-many-requests");
    s.advance("2026-03-01T00:00:01Z");
    assert_eq!(s.post("two", customer()).status, 201);
    assert_eq!(s.inspect()["outbox"].as_array().unwrap().len(), 2);
}

#[test]
fn archived_operation_inventory_compiles_offline() {
    let mut routes = Routes::load().unwrap();
    let mut count = 0;
    for line in include_str!("../spec/paths.tsv").lines().skip(1) {
        let mut row = line.split('\t');
        let method = row.next().unwrap();
        let path = row.next().unwrap();
        routes
            .add(method.parse().unwrap(), path, |_, _| unreachable!())
            .unwrap_or_else(|e| panic!("{method} {path}: {e}"));
        count += 1;
    }
    assert_eq!(count, 198);
    assert!(
        routes
            .add(Method::GET, "/v1/ping", |_, _| unreachable!())
            .is_err()
    );
}

#[test]
fn replay_compares_query_headers_arrays_and_path_and_restores_with_checkpoint() {
    let s = Server::start();
    let mut body = customer();
    body["additional_emails"] = json!(["one@example.invalid", "two@example.invalid"]);
    let send = |path, header, body| {
        s.call(
            path,
            Options {
                method: "POST",
                headers: &[
                    ("Idempotency-Key", "compare"),
                    ("Include-Changed-Resources", header),
                ],
                body: Some(body),
                ..Options::default()
            },
        )
    };
    s.control(json!({"op":"checkpoint","label":"before"}));
    let created = send("/customers?b=1&a=one%20two&a=two", "true", body.clone());
    assert_eq!(created.status, 201);
    let path = "/customers?a=two&a=one+two&b=1";
    let replay = send(path, "true", body.clone());
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, created.body);
    let mut reversed = body.clone();
    reversed["additional_emails"]
        .as_array_mut()
        .unwrap()
        .reverse();
    for conflict in [
        send(path, "true", reversed),
        send(path, "payable_invoices", body.clone()),
        send("/customers?a=two&b=1", "true", body.clone()),
        send("/events/search", "true", body.clone()),
    ] {
        problem(&conflict, 409, "resource-conflict");
    }
    assert_eq!(s.inspect()["outbox"].as_array().unwrap().len(), 1);
    s.control(json!({"op":"restore","label":"before"}));
    assert_eq!(s.inspect()["replay_count"], 0);
    let again = send(path, "true", body);
    assert!(!again.headers.contains_key("idempotent-replayed"));
    assert_eq!(again.body, created.body);
}

#[test]
fn injected_http_failures_and_unsupported_dry_run_do_not_conflate_event_and_request_keys() {
    let s = Server::start();
    s.control(
        json!({"op":"arrange","operation":"http","outcomes":["rejection","timeout","success"]}),
    );
    let event = json!({"event_name":"unit","idempotency_key":"event-only","external_customer_id":"a",
        "timestamp":"2026-03-01T00:00:00Z","properties":{}});
    let ingest = |key| {
        s.call(
            "/ingest",
            Options {
                method: "POST",
                headers: &[("Idempotency-Key", key), ("Dry-Run", "True")],
                body: Some(json!({"events":[event]})),
                ..Options::default()
            },
        )
    };
    problem(&ingest("http-key"), 429, "too-many-requests");
    problem(&ingest("http-key"), 408, "request-timeout");
    assert_eq!(s.inspect()["replay_count"], 0);
    let committed = ingest("http-key");
    assert_eq!(committed.status, 200, "{committed:?}");
    assert!(!committed.headers.contains_key("orb-dry-run"));
    assert_eq!(ingest("http-key").headers["idempotent-replayed"], "true");
    // This fixture counts invocations only. The ingestion owner handles event deduplication.
    assert_eq!(s.inspect()["outbox"].as_array().unwrap().len(), 1);
    assert!(!ingest("other").headers.contains_key("idempotent-replayed"));
    assert_eq!(s.inspect()["outbox"].as_array().unwrap().len(), 2);
}

#[test]
fn revoking_during_upload_prevents_commit() {
    let server = Server::new(
        None,
        "synthetic",
        "test",
        json!({"keys":[KEY,"twin-reader"]}),
    );
    let bytes = serde_json::to_vec(&customer()).unwrap();
    let mut upload = hold(&server, "revoked", bytes.len());
    server.control(json!({"op":"revoke","key":KEY}));
    upload.get_mut().write_all(&bytes).unwrap();
    let mut response = String::new();
    upload.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 401"), "{response}");
    assert_eq!(server.observed_customers(), json!([]));
    assert_eq!(server.inspect()["outbox"], json!([]));
    assert_eq!(server.inspect()["replay_count"], 0);
}
