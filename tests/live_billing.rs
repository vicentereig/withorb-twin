//! Real executable, HTTP/1.1 upgrade and local synthetic provider fixtures.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;

use async_tungstenite::tungstenite::{self, Message, WebSocket, client::IntoClientRequest};
use common::{KEY, Options, Twin};
use control::Client;
use serde_json::{Value, json};
use std::{
    io::{Read, Write},
    net::TcpStream,
    time::{Duration, Instant},
};

fn client(run: &str, settings: Value) -> Client {
    let c = Client::launch(None, json!({"run":run,"account":"synthetic","mode":"test"}));
    c.ok(json!({"op":"initialize","revision":"synthetic-1","settings":settings}));
    c
}

fn address(t: &Twin) -> &str {
    t.startup["baseUrl"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap()
        .strip_suffix("/v1")
        .unwrap()
}
fn tcp(addr: &str) -> TcpStream {
    assert!(addr.starts_with("127.0.0.1:"));
    let stream =
        TcpStream::connect_timeout(&addr.parse().unwrap(), Duration::from_secs(3)).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
}
fn open(t: &Twin, origin: &str) -> Result<WebSocket<TcpStream>, u16> {
    let addr = address(t);
    let mut request = format!("ws://{addr}/monitor/live")
        .into_client_request()
        .unwrap();
    request
        .headers_mut()
        .insert("origin", origin.parse().unwrap());
    match tungstenite::client(request, tcp(addr)) {
        Ok((socket, response)) => {
            assert_eq!(response.status(), 101);
            Ok(socket)
        }
        Err(tungstenite::HandshakeError::Failure(tungstenite::Error::Http(r))) => {
            Err(r.status().as_u16())
        }
        _ => panic!("websocket handshake failed"),
    }
}
fn subscribe(t: &Twin, body: Value) -> WebSocket<TcpStream> {
    let mut socket = open(t, &format!("http://{}", address(t))).unwrap();
    socket.send(Message::text(body.to_string())).unwrap();
    socket
}
fn receive(socket: &mut WebSocket<TcpStream>) -> Value {
    let msg = socket.read().unwrap();
    let text = msg.to_text().unwrap();
    assert!(
        !text.contains(KEY)
            && !text.contains("secret-fixture")
            && !text.contains("@example.invalid")
    );
    serde_json::from_str(text).unwrap()
}
fn cursor(frame: &Value) -> Value {
    json!({"sequence":frame["sequence"],"generation":frame["generation"]})
}
fn connect(t: &Twin) -> (WebSocket<TcpStream>, Value) {
    let mut ws = subscribe(t, json!({"type":"subscribe","key":KEY}));
    let initial = receive(&mut ws);
    assert_eq!(initial["type"], "snapshot", "{initial}");
    (ws, initial)
}
fn resume(t: &Twin, prior: &Value) -> WebSocket<TcpStream> {
    subscribe(
        t,
        json!({"type":"subscribe","key":KEY,"cursor":cursor(prior),"scope":prior["scope"]}),
    )
}
fn until(ws: &mut WebSocket<TcpStream>, kind: &str) -> Value {
    for _ in 0..256 {
        let v = receive(ws);
        assert_eq!(v["type"], "event", "{v}");
        if v["kind"] == kind {
            return v;
        }
    }
    panic!("missing {kind}")
}
fn call(
    t: &Twin,
    method: &str,
    path: &str,
    body: Value,
    headers: &[(&str, &str)],
    status: u16,
) -> Value {
    let reply = t.call(
        path,
        Options {
            method,
            body: (!body.is_null()).then_some(body),
            headers,
            ..Default::default()
        },
    );
    assert_eq!(reply.status, status, "{method} {path} {}", reply.body);
    reply.body
}
fn post(t: &Twin, path: &str, body: Value) -> Value {
    call(t, "POST", path, body, &[], 201)
}
fn customer(t: &Twin) -> Value {
    post(
        t,
        "/customers",
        json!({"name":"Synthetic","email":"secret-fixture@example.invalid","external_customer_id":"sample","timezone":"UTC"}),
    )
}
fn cassette() -> Value {
    serde_json::from_str(include_str!("vcr/usage.json")).unwrap()
}

#[test]
fn seven_unit_cassette_replay_resume_and_readback() {
    let c = client("usage", json!({}));
    let t = &c.twin;
    let (mut ws, initial) = connect(t);
    let vcr = cassette();
    assert_eq!(vcr["source"], "synthetic");
    assert_eq!(vcr["fixture"], t.startup["fingerprint"]);
    assert_eq!(initial["sequence"], 0);
    let started = Instant::now();
    for (i, pair) in vcr["interactions"].as_array().unwrap().iter().enumerate() {
        if i == 2 {
            ws.close(None).unwrap();
            c.ok(json!({"op":"advance","to":"2026-03-01T00:00:05Z"}));
        }
        let req = &pair["request"];
        let headers: Vec<_> = req["headers"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str().unwrap()))
            .collect();
        let reply = t.call(
            req["target"].as_str().unwrap(),
            Options {
                method: req["method"].as_str().unwrap(),
                body: req.get("body").cloned(),
                headers: &headers,
                ..Default::default()
            },
        );
        assert_eq!(
            reply.status,
            pair["reply"]["status"].as_u64().unwrap() as u16
        );
        assert_eq!(reply.body, pair["reply"]["body"]);
        for (k, v) in pair["reply"]["headers"].as_object().unwrap() {
            assert_eq!(reply.headers[k].to_str().unwrap(), v);
        }
        if i == 2 {
            ws = resume(t, &initial);
        }
        if i == 1 {
            let frame = until(&mut ws, "meter.updated");
            assert_eq!(frame["entity"]["quantity"], "7");
            assert_eq!(frame["delta"], "7");
            eprintln!(
                "cassette ping + upload to confirmed meter {:?}",
                started.elapsed()
            );
        }
    }
    let mut seen = vec![];
    loop {
        let frame = receive(&mut ws);
        assert_eq!(frame["generation"], initial["generation"]);
        if frame["type"] == "resumed" {
            assert_eq!(frame["sequence"], seen.len());
            break;
        }
        assert_eq!(frame["sequence"], seen.len() + 1);
        seen.push(frame);
    }
    for kind in [
        "request.replayed",
        "usage.accepted",
        "meter.updated",
        "clock.advanced",
    ] {
        assert_eq!(
            seen.iter().filter(|v| v["kind"] == kind).count(),
            1,
            "{seen:?}"
        );
    }
    let replay = seen
        .iter()
        .find(|f| f["kind"] == "request.replayed")
        .unwrap();
    assert!(replay["entity"].get("duplicates").is_none());
    // The post-resume read is itself observable. It describes the single
    // returned original, separately from any configured meter.
    // The watermark can be captured on either side of the HTTP search.
    let read = seen
        .iter()
        .find(|f| f["entity"]["path"] == "/events/search")
        .cloned()
        .unwrap_or_else(|| receive(&mut ws));
    assert_eq!(read["kind"], "request.accepted");
    assert_eq!(read["correlation_id"], replay["correlation_id"]);
    let result = &read["entity"];
    assert_eq!(read["correlation_type"], "event_id");
    assert_eq!(replay["correlation_type"], "event_id");
    assert_eq!(result["path"], "/events/search");
    assert_eq!(result["customer_id"], "sample");
    assert_eq!(result["event_id"], "row");
    assert_eq!(result["matches"], 1);
    assert_eq!(result["quantity"], "7");
    assert_eq!(result["unit"], "units");
    for bound in ["timeframe_start", "timeframe_end"] {
        assert_eq!(
            result[bound],
            vcr["interactions"][3]["request"]["body"][bound]
        );
    }
    let (_, snap) = connect(t);
    assert_eq!(
        snap["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["type"] == "meter")
            .unwrap()["quantity"],
        "7"
    );
}

#[test]
fn scope_revocation_reset_restore_and_isolation() {
    let c = client(
        "one",
        json!({"keys":[KEY,"twin-restricted"],"permissions":{"twin-restricted":{"resources":{"customers":"read"}}}}),
    );
    let t = &c.twin;
    assert_eq!(open(t, "http://other.invalid").err(), Some(403));
    for key in ["twin-restricted", "twin-wrong"] {
        let mut ws = subscribe(t, json!({"type":"subscribe","key":key}));
        assert_eq!(
            receive(&mut ws),
            json!({"type":"error","reason":"unauthorized"})
        );
    }
    let mut wrong = subscribe(
        t,
        json!({"type":"subscribe","key":KEY,"scope":{"run":"different","account":"synthetic","mode":"test"}}),
    );
    assert_eq!(receive(&mut wrong)["reason"], "scope");
    let (mut ws, initial) = connect(t);
    // An observer cannot write to the run, even as the synthetic admin.
    let mut bad = connect(t).0;
    bad.send(Message::text(
        r#"{"type":"advance","to":"2030-01-01T00:00:00Z"}"#,
    ))
    .unwrap();
    assert_eq!(receive(&mut bad)["reason"], "invalid");
    assert_eq!(c.inspect()["now"], initial["time"]);
    c.ok(json!({"op":"checkpoint","label":"before"}));
    customer(t);
    until(&mut ws, "customer.updated");
    let mut event = upload("safe", json!(1));
    event["event_name"] = json!(KEY);
    call(t, "POST", "/ingest", json!({"events":[event]}), &[], 200);
    assert_eq!(
        until(&mut ws, "usage.accepted")["entity"]["event_name"],
        "[redacted]"
    );
    until(&mut ws, "meter.updated");
    let other = client("two", json!({}));
    let other_head = connect(&other.twin).1;
    assert_ne!(other_head["generation"], initial["generation"]);
    assert_eq!(other_head["sequence"], 0);
    assert_eq!(other_head["entities"].as_array().unwrap().len(), 1);
    c.ok(json!({"op":"restore","label":"before"}));
    let gap = receive(&mut ws);
    assert_eq!(gap["type"], "resnapshot_required");
    assert_eq!(gap["reason"], "generation");
    assert_eq!(receive(&mut resume(t, &initial))["reason"], "generation");
    let (mut ws, restored) = connect(t);
    assert_eq!(restored["entities"], initial["entities"]);
    assert_eq!(restored["activity"], json!([]));
    c.ok(json!({"op":"reset","revision":"synthetic-1"}));
    assert_eq!(receive(&mut ws)["reason"], "generation");
    let (mut ws, reset) = connect(t);
    assert_ne!(reset["generation"], restored["generation"]);
    c.ok(json!({"op":"revoke","key":KEY}));
    assert_eq!(receive(&mut ws)["reason"], "unauthorized");
    assert_eq!(receive(&mut resume(t, &reset))["reason"], "unauthorized");
}

fn upload(id: &str, units: Value) -> Value {
    json!({"idempotency_key":id,"timestamp":"2026-03-01T00:00:00Z","event_name":"calls",
        "external_customer_id":"sample","properties":{"units":units,"token":"secret-fixture"}})
}

fn current(t: &Twin, path: &str) -> Value {
    let reply = t.get(path);
    assert_eq!(reply.status, 200, "{path} {}", reply.body);
    reply.body
}

#[test]
fn configured_sum_correction_scheduled_change_and_boundary() {
    let c = client("terms", json!({}));
    let t = &c.twin;
    let owner = customer(t);
    let item = post(t, "/items", json!({"name":"Calls"}));
    let metric = post(
        t,
        "/metrics",
        json!({"name":"Calls","item_id":item["id"],"status":"active","description":null,
        "sql":"SELECT SUM(units) FROM events WHERE event_name = 'calls'"}),
    );
    for name in ["Starter", "Pro"] {
        post(
            t,
            "/plans",
            json!({"name":name,"external_plan_id":name,"currency":"USD","prices":[{"price":{
            "name":"Calls","currency":"USD","cadence":"monthly","item_id":item["id"],"billable_metric_id":metric["id"],
            "model_type":"unit","unit_config":{"unit_amount":"1"}}}]}),
        );
    }
    let sub = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"sample","external_plan_id":"Starter"}),
    );
    let path = format!("/subscriptions/{}", sub["id"].as_str().unwrap());
    let usage = || current(t, &format!("{path}/usage"))["data"][0]["usage"][0].clone();
    let (mut ws, before) = connect(t);
    assert_eq!(usage()["quantity"], 0);
    assert!(
        before["entities"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["metric_id"] == metric["id"] && e["quantity"] == "0")
    );
    let payer = "/customers/external_customer_id/sample/credits";
    post(
        t,
        &format!("{payer}/ledger_entry"),
        json!({"entry_type":"increment","currency":"USD","amount":12}),
    );
    until(&mut ws, "credit.granted");
    let available = || current(t, &format!("{payer}/balance?currency=USD"))["balance"].to_string();
    let body = json!({"events":[upload("row",json!(7))]});
    let start = Instant::now();
    for headers in [
        &[("Idempotency-Key", "upload")][..],
        &[("Idempotency-Key", "upload")],
        &[],
    ] {
        call(t, "POST", "/ingest", body.clone(), headers, 200);
    }
    let mut updates = vec![];
    let mut draws = vec![];
    loop {
        let v = receive(&mut ws);
        if v["entity"]["metric_id"] == metric["id"] {
            eprintln!(
                "three uploads to observed configured meter {:?}",
                start.elapsed()
            );
            updates.push(v.clone());
        }
        if v["kind"] == "credit.consumed" {
            draws.push(v.clone());
        }
        if v["kind"] == "request.duplicate" {
            break;
        }
    }
    assert_eq!(updates.len(), 1);
    assert_eq!(draws.len(), 1);
    assert_eq!(draws[0]["correlation_id"], "row");
    assert_eq!(draws[0]["entity"]["balance"], available());
    assert_eq!(draws[0]["delta"], "-7");
    let posted = current(
        t,
        &format!("{payer}/ledger?currency=USD&entry_type=decrement"),
    );
    assert_eq!(
        draws[0]["entity"]["ledger_entry_id"],
        posted["data"][0]["id"]
    );
    assert_eq!(updates[0]["entity"]["subscription_id"], sub["id"]);
    assert_eq!(updates[0]["entity"]["customer_id"], owner["id"]);
    assert_eq!(
        updates[0]["entity"]["quantity"],
        usage()["quantity"].to_string()
    );
    assert_eq!(updates[0]["delta"], "7");
    let mut amended = upload("row", json!(3.125));
    amended.as_object_mut().unwrap().remove("idempotency_key");
    call(t, "PUT", "/events/row", amended, &[], 200);
    let mut corrected = false;
    let mut measured = false;
    while !corrected || !measured {
        let v = receive(&mut ws);
        if v["kind"] == "usage.corrected" {
            assert_eq!(v["entity"]["quantity"], "3.125");
            corrected = true;
        }
        if v["entity"]["metric_id"] == metric["id"] {
            assert_eq!(v["entity"]["quantity"], usage()["quantity"].to_string());
            assert_eq!(v["previous"]["quantity"], "7");
            assert_eq!(v["delta"], "-3.875");
            assert_eq!(v["correlation_id"], "row");
            measured = true;
        }
    }
    let returned = until(&mut ws, "credit.reversed");
    assert_eq!(returned["entity"]["balance"], available());
    assert_eq!(returned["correlation_id"], "row");
    let schedule = || {
        call(
            t,
            "POST",
            &format!("{path}/schedule_plan_change"),
            json!({"external_plan_id":"Pro","change_option":"end_of_subscription_term"}),
            &[],
            200,
        )
    };
    schedule();
    let pending = until(&mut ws, "subscription.scheduled");
    assert_eq!(pending["entity"]["plan_name"], "Starter");
    assert_eq!(pending["entity"]["proposed_plan_name"], "Pro");
    assert_eq!(pending["entity"]["effective_date"], "2026-04-01T00:00:00Z");
    call(
        t,
        "POST",
        &format!("{path}/unschedule_pending_plan_changes"),
        Value::Null,
        &[],
        200,
    );
    let canceled = until(&mut ws, "subscription.canceled");
    assert!(canceled["entity"]["proposed_plan_name"].is_null());
    schedule();
    until(&mut ws, "subscription.scheduled");
    c.ok(json!({"op":"advance","to":"2026-04-01T00:00:00Z"}));
    let mut applied = false;
    let mut rolled = false;
    while !applied || !rolled {
        let v = receive(&mut ws);
        if v["kind"] == "subscription.applied" {
            assert_eq!(v["entity"]["plan_name"], current(t, &path)["plan"]["name"]);
            assert_eq!(v["previous"]["plan_name"], "Starter");
            assert_eq!(v["entity"]["plan_name"], "Pro");
            applied = true;
        }
        if v["kind"] == "meter.rollover" {
            assert_eq!(v["previous"]["quantity"], "3.125");
            assert_eq!(v["entity"]["quantity"], usage()["quantity"].to_string());
            assert_eq!(v["entity"]["period_start"], usage()["timeframe_start"]);
            assert_eq!(v["entity"]["quantity"], "0");
            rolled = true;
        }
    }
}

#[test]
fn credits_rollback_and_payment_attempts_do_not_double_post() {
    let c = client(
        "settle",
        json!({"providers":{"payments":{"outcomes":{"pm1":["declined","processing"]}},
        "stripe":{"methods":{"legacy":{"cus":[{"external_payment_method_id":"pm1","payment_method_type":"card","default":true}]}}}}}),
    );
    let t = &c.twin;
    let owner = customer(t);
    let customer_path = format!("/customers/{}", owner["id"].as_str().unwrap());
    call(
        t,
        "PUT",
        &customer_path,
        json!({"payment_provider":"stripe_charge","payment_provider_id":"cus"}),
        &[],
        200,
    );
    call(
        t,
        "POST",
        &format!("{customer_path}/sync_payment_methods_from_gateway"),
        Value::Null,
        &[],
        204,
    );
    let ledger = format!("{customer_path}/credits/ledger_entry");
    let balance = || current(t, &format!("{customer_path}/credits/balance"))["balance"].to_string();
    let (mut ws, _) = connect(t);
    let grant = post(t, &ledger, json!({"entry_type":"increment","amount":12.5}));
    let entry = until(&mut ws, "credit.granted");
    assert_eq!(entry["entity"]["ledger_entry_id"], grant["id"]);
    assert_eq!(entry["entity"]["balance"], balance());
    let spend = json!({"entry_type":"decrement","amount":5.25});
    call(
        t,
        "POST",
        &ledger,
        spend.clone(),
        &[("Dry-Run", "true")],
        201,
    );
    until(&mut ws, "request.dry_run");
    call(
        t,
        "POST",
        &ledger,
        json!({"entry_type":"amendment","amount":9,"block_id":grant["credit_block"]["id"]}),
        &[],
        400,
    );
    assert_eq!(receive(&mut ws)["kind"], "request.rejected");
    assert_eq!(balance(), "12.5");
    let once = &[("Idempotency-Key", "secret-fixture")];
    let debit = call(t, "POST", &ledger, spend.clone(), once, 201);
    let entry = until(&mut ws, "credit.consumed");
    assert_eq!(entry["delta"], "-5.25");
    assert_eq!(entry["entity"]["balance"], balance());
    assert_eq!(entry["entity"]["ledger_entry_id"], debit["id"]);
    call(t, "POST", &ledger, spend, once, 201);
    assert_eq!(receive(&mut ws)["kind"], "request.replayed");
    let rows = current(
        t,
        &format!("{customer_path}/credits/ledger?entry_type=decrement"),
    );
    assert_eq!(rows["data"], json!([debit]));
    post(
        t,
        &ledger,
        json!({"entry_type":"amendment","amount":1,"block_id":grant["credit_block"]["id"]}),
    );
    let reversal = until(&mut ws, "credit.reversed");
    assert_eq!(reversal["entity"]["balance"], balance());
    assert_eq!(reversal["delta"], "1");
    let item = post(t, "/items", json!({"name":"Synthetic"}));
    let issue = || {
        post(
            t,
            "/invoices",
            json!({"external_customer_id":"sample","currency":"USD",
        "invoice_date":"2026-03-01","will_auto_issue":true,"net_terms":0,"auto_collection":false,
        "line_items":[{"item_id":item["id"],"name":"Service","start_date":"2026-03-01","end_date":"2026-04-01",
            "quantity":1,"model_type":"unit","unit_config":{"unit_amount":"10"}}]}),
        )
    };
    let invoice = issue();
    let path = format!("/invoices/{}", invoice["id"].as_str().unwrap());
    let issued = until(&mut ws, "invoice.issued");
    assert_eq!(
        issued["entity"]["amount_due"],
        current(t, &path)["amount_due"]
    );
    let pay = |headers: &[(&str, &str)]| {
        call(t, "POST", &format!("{path}/pay"), Value::Null, headers, 200)
    };
    let prior = pay(&[("Idempotency-Key", "payment")]);
    let decline = until(&mut ws, "payment.declined");
    assert_eq!(decline["entity"]["id"], prior["payment_attempts"][0]["id"]);
    assert_eq!(decline["entity"]["amount"], "10.00");
    assert_eq!(current(t, &path)["status"], "issued");
    pay(&[("Idempotency-Key", "payment")]);
    assert_eq!(receive(&mut ws)["kind"], "request.replayed");
    let pending = pay(&[]);
    let attempt = until(&mut ws, "payment.pending");
    assert_eq!(
        attempt["entity"]["id"],
        pending["payment_attempts"][0]["id"]
    );
    let action = json!({"op":"payment","action":{"kind":"settlement","success":true,
        "transaction":pending["payment_attempts"][0]["payment_provider_id"],"received":"2026-03-01T00:00:00Z"}});
    assert_eq!(c.ok(action.clone())["applied"], true);
    let paid = until(&mut ws, "invoice.paid");
    assert_eq!(
        paid["entity"]["amount_due"],
        current(t, &path)["amount_due"]
    );
    let success = until(&mut ws, "payment.succeeded");
    assert_eq!(success["entity"]["id"], attempt["entity"]["id"]);
    assert_eq!(success["previous"]["status"], "pending");
    assert_eq!(c.ok(action)["applied"], false);
    assert_eq!(
        current(t, &path)["payment_attempts"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    let second = issue();
    assert_eq!(receive(&mut ws)["kind"], "request.accepted");
    let voided = call(
        t,
        "POST",
        &format!("/invoices/{}/void", second["id"].as_str().unwrap()),
        Value::Null,
        &[],
        200,
    );
    assert_eq!(until(&mut ws, "invoice.void")["entity"]["id"], voided["id"]);
}

fn raw(addr: &str, method: &str, path: &str, body: &str) -> String {
    let mut s = tcp(addr);
    write!(s,"{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).unwrap();
    let mut reply = String::new();
    s.read_to_string(&mut reply).unwrap();
    reply
}
#[test]
fn normal_startup_serves_only_monitor_assets() {
    let w = common::Workspace::clean();
    let dir = w.0.path().join("monitor");
    std::fs::create_dir(&dir).unwrap();
    std::fs::write(dir.join("index.html"), "<title>Monitor</title>").unwrap();
    std::os::unix::fs::symlink("../fixtures/bootstrap.json", dir.join("leak.json")).unwrap();
    let mut command = w.command(&[]);
    let t = Twin::launch(w, &mut command, Some(common::DEFAULT));
    let redirect = raw(address(&t), "GET", "/monitor", "");
    assert!(redirect.starts_with("HTTP/1.1 308"));
    assert!(redirect.to_lowercase().contains("location: /monitor/\r\n"));
    for (path, mime, body) in [
        (
            "/monitor/",
            "text/html",
            include_str!("../src/runtime/live/monitor/index.html"),
        ),
        (
            "/monitor/stream.js",
            "text/javascript",
            include_str!("../src/runtime/live/monitor/stream.js"),
        ),
        (
            "/monitor/monitor.css",
            "text/css",
            include_str!("../src/runtime/live/monitor/monitor.css"),
        ),
        (
            "/monitor/usage.json",
            "application/json",
            include_str!("vcr/usage.json"),
        ),
    ] {
        let response = raw(address(&t), "GET", path, "");
        assert!(response.starts_with("HTTP/1.1 200"));
        assert!(
            response
                .to_lowercase()
                .contains(&format!("content-type: {mime}"))
        );
        assert!(response.ends_with(body));
    }
    for path in [
        "/monitor/leak.json",
        "/monitor//monitor/index.html",
        "/monitor/../fixtures/bootstrap.json",
        "/monitor/%2e%2e/fixtures/bootstrap.json",
    ] {
        assert!(raw(address(&t), "GET", path, "").starts_with("HTTP/1.1 404"));
    }
    assert_eq!(connect(&t).1["scope"]["run"], "default");
    assert_eq!(t.get("/monitor/live").status, 404);
}

#[test]
fn file_intake_rollback_duplicate_and_high_precision() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("monitor.db");
    let c = Client::launch(
        Some(&db),
        json!({"run":"file","account":"synthetic","mode":"test"}),
    );
    let ready=c.ok(json!({"op":"initialize","revision":"synthetic-1","settings":{"providers":{"s3":{
        "bucket":"source-bucket","dead_letter_bucket":"fail-bucket","region":"eu-west-1",
        "queue_arn":"arn:aws:sqs:eu-west-1:000000000000:orb-events",
        "source_access":["s3:ListBucket","s3:GetObject","s3:GetObjectAcl"],
        "dead_letter_access":["s3:ListBucket","s3:GetObject","s3:GetObjectAcl","s3:PutObject","s3:PutObjectAcl"]
    }}}}));
    let (addr, token) = ready["s3"]["endpoint"]
        .as_str()
        .unwrap()
        .strip_prefix("http://")
        .unwrap()
        .split_once('/')
        .unwrap();
    let quantity = "9007199254740991.1234567890123456789";
    let row = upload("file-row", serde_json::from_str(quantity).unwrap());
    let put = |body: &str| {
        assert!(
            raw(
                addr,
                "PUT",
                &format!("/{token}/source-bucket/secret-fixture.jsonl"),
                body
            )
            .starts_with("HTTP/1.1 200")
        )
    };
    let (mut ws, before) = connect(&c.twin);
    put(&row.to_string());
    let conn = rusqlite::Connection::open(&db).unwrap();
    // Fail the real SQLite write after the scheduler accepted the object.
    conn.execute_batch("CREATE TRIGGER monitor_failure BEFORE UPDATE ON twin_v1 BEGIN SELECT RAISE(ABORT,'rollback'); END;").unwrap();
    let drain = json!({"op":"drain","limit":100});
    assert!(c.call(drain.clone()).get("error").is_some());
    conn.execute_batch("DROP TRIGGER monitor_failure").unwrap();
    let (_, after) = connect(&c.twin);
    assert_eq!(cursor(&after), cursor(&before));
    assert_eq!(after["entities"], before["entities"]);
    c.ok(drain.clone());
    let accepted = receive(&mut ws);
    assert_eq!(accepted["kind"], "request.accepted");
    assert_eq!(accepted["entity"]["source"], "file");
    let meter = until(&mut ws, "meter.updated");
    assert_eq!(meter["entity"]["quantity"], quantity);
    put(&row.to_string());
    c.ok(drain.clone());
    let repeated = until(&mut ws, "request.duplicate");
    assert_eq!(repeated["entity"]["source"], "file");
    put("bad json");
    c.ok(drain);
    assert_eq!(receive(&mut ws)["kind"], "request.rejected");
    let read = call(
        &c.twin,
        "POST",
        "/events/search",
        json!({"event_ids":["file-row"],
        "timeframe_start":"2026-03-01T00:00:00Z","timeframe_end":"2026-03-01T00:00:01Z"}),
        &[],
        200,
    );
    assert_eq!(read["data"].as_array().unwrap().len(), 1);
    assert_eq!(read["data"][0]["properties"]["units"].to_string(), quantity);
    let readback = receive(&mut ws);
    assert_eq!(readback["entity"]["matches"], 1);
    assert_eq!(readback["entity"]["quantity"], quantity);
}

#[test]
fn monitor_readbacks_distinguish_empty_missing_and_multiple_ids() {
    let t = Twin::start();
    let (mut socket, _) = connect(&t);
    let mut row = upload("request-1", json!("7"));
    row["properties"]["private_note"] = json!("secret-fixture");
    call(&t, "POST", "/ingest", json!({"events":[row]}), &[], 200);
    let request = receive(&mut socket);
    assert_eq!(request["entity"]["id"], "request-1");
    assert_eq!(request["correlation_id"], "request-1");
    assert_eq!(request["correlation_type"], "event_id");
    until(&mut socket, "usage.accepted");
    let mut search = |ids: Value, end: &str| {
        let body =
            json!({"event_ids":ids, "timeframe_start":"2026-02-28T23:59:00Z", "timeframe_end":end});
        let response = call(&t, "POST", "/events/search", body, &[], 200);
        let frame = receive(&mut socket);
        assert_eq!(frame["kind"], "request.accepted");
        assert!(frame["entity"].get("properties").is_none());
        assert!(frame["entity"].get("quantity").is_none());
        (response, frame)
    };
    let (empty, read) = search(json!(["request-1"]), "2026-03-01T00:00:00Z");
    assert_eq!(empty["data"], json!([]));
    assert_eq!(read["entity"]["matches"], 0);
    let (one, read) = search(json!(["request-1"]), "2026-03-01T00:00:01Z");
    assert_eq!(one["data"][0]["properties"]["units"], "7");
    assert_eq!(read["entity"]["matches"], 1);
    let (_, multi) = search(json!(["request-1", "other"]), "2026-03-01T00:00:01Z");
    assert!(multi["entity"].get("matches").is_none());
    assert_eq!(multi["correlation_type"], "request_id");
}

#[test]
fn stalled_consumer_expired_cursor_and_catch_up_without_a_gap() {
    let t = Twin::start();
    let (mut stalled, first) = connect(&t);
    // Deliberately do not read this peer while the writer fills retention.
    let rows: Vec<_> = (0..300)
        .map(|i| {
            let mut row = upload(&format!("row-{i}"), json!(1));
            row["event_name"] = json!("x".repeat(7300));
            row
        })
        .collect();
    let started = Instant::now();
    call(&t, "POST", "/ingest", json!({"events":rows}), &[], 200);
    let elapsed = started.elapsed();
    assert_eq!(t.get("/ping").status, 200);
    eprintln!("300-row HTTP write with unread client {elapsed:?}");
    let gap = receive(&mut stalled);
    assert_eq!(gap["type"], "resnapshot_required");
    assert_eq!(gap["reason"], "expired");
    assert_eq!(receive(&mut resume(&t, &first))["reason"], "expired");
    let (_, snapshot) = connect(&t);
    assert!(snapshot["activity"].as_array().unwrap().len() <= 256);
    let meter = |v: &Value| {
        v["entities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|e| e["type"] == "meter")
            .unwrap()["quantity"]
            .clone()
    };
    assert_eq!(meter(&snapshot), "300");
    // A racing snapshot can include the upload or precede it. In either
    // case exactly one application must yield the same final quantity.
    std::thread::scope(|scope| {
        let write = scope.spawn(|| {
            call(
                &t,
                "POST",
                "/ingest",
                json!({"events":[upload("final",json!(1))]}),
                &[],
                200,
            )
        });
        let (mut other, cut) = connect(&t);
        write.join().unwrap();
        if meter(&cut) == "300" {
            let frame = until(&mut other, "meter.updated");
            assert!(frame["sequence"].as_u64().unwrap() > cut["sequence"].as_u64().unwrap());
            assert_eq!(frame["entity"]["quantity"], "301");
        } else {
            assert_eq!(meter(&cut), "301");
        }
    });
    let head = connect(&t).1;
    let mut resumed = resume(&t, &snapshot);
    let mut sequence = snapshot["sequence"].as_u64().unwrap();
    while sequence < head["sequence"].as_u64().unwrap() {
        sequence += 1;
        assert_eq!(receive(&mut resumed)["sequence"], sequence);
    }
    let marker = receive(&mut resumed);
    assert_eq!(marker["type"], "resumed");
    assert_eq!(cursor(&marker), cursor(&head));
}

#[test]
fn one_clock_advance_retains_intermediate_retry_before_settlement() {
    let c = client(
        "scheduled",
        json!({"providers":{"payments":{"outcomes":{"pm1":["declined","declined","succeeded"]}},
        "stripe":{"methods":{"legacy":{"cus":[{"external_payment_method_id":"pm1","payment_method_type":"card","default":true}]}}}}}),
    );
    let t = &c.twin;
    let owner = customer(t);
    let path = format!("/customers/{}", owner["id"].as_str().unwrap());
    call(
        t,
        "PUT",
        &path,
        json!({"payment_provider":"stripe_charge","payment_provider_id":"cus"}),
        &[],
        200,
    );
    call(
        t,
        "POST",
        &format!("{path}/sync_payment_methods_from_gateway"),
        Value::Null,
        &[],
        204,
    );
    let item = post(t, "/items", json!({"name":"Synthetic"}));
    let (mut ws, _) = connect(t);
    let invoice = post(
        t,
        "/invoices",
        json!({"external_customer_id":"sample","currency":"USD",
        "invoice_date":"2026-03-01","will_auto_issue":true,"net_terms":0,"auto_collection":true,
        "line_items":[{"item_id":item["id"],"name":"Service","start_date":"2026-03-01","end_date":"2026-04-01",
            "quantity":1,"model_type":"unit","unit_config":{"unit_amount":"10"}}]}),
    );
    let first = until(&mut ws, "payment.declined");
    assert_eq!(first["time"], "2026-03-01T00:00:00Z");
    c.ok(json!({"op":"advance","to":"2026-03-11T00:00:00Z"}));
    let retry = until(&mut ws, "payment.declined");
    assert_eq!(retry["time"], "2026-03-02T00:00:00Z");
    assert_ne!(retry["entity"]["id"], first["entity"]["id"]);
    assert!(retry["causation_id"].as_str().unwrap().starts_with("job_"));
    let paid = until(&mut ws, "payment.succeeded");
    assert_eq!(paid["time"], "2026-03-05T00:00:00Z");
    let doc = current(t, &format!("/invoices/{}", invoice["id"].as_str().unwrap()));
    assert_eq!(doc["status"], "paid");
    assert_eq!(doc["payment_attempts"].as_array().unwrap().len(), 3);
    assert_eq!(doc["payment_attempts"][0]["id"], paid["entity"]["id"]);
    assert_eq!(doc["payment_attempts"][1]["id"], retry["entity"]["id"]);
    assert_eq!(
        until(&mut ws, "clock.advanced")["time"],
        "2026-03-11T00:00:00Z"
    );
}

#[test]
fn slow_reader_cannot_hold_up_a_second_socket_or_billing_writes() {
    let t = Twin::start();
    let (_unread, _) = connect(&t);
    let (mut fast, cut) = connect(&t);
    let rows: Vec<_> = (0..500)
        .map(|i| upload(&format!("batch-{i}"), json!(1)))
        .collect();
    call(&t, "POST", "/ingest", json!({"events":rows}), &[], 200);
    let mut sequence = cut["sequence"].as_u64().unwrap();
    for _ in 0..502 {
        sequence += 1;
        let v = receive(&mut fast);
        assert_eq!(v["type"], "event");
        assert_eq!(v["sequence"], sequence);
    }
    let started = Instant::now();
    // Several MiB of traffic exceed ordinary loopback socket buffers. Each
    // individual commit fits the ring so a healthy reader loses no events.
    for batch in 0..5 {
        let rows: Vec<_> = (0..100)
            .map(|i| {
                let mut row = upload(&format!("row-{batch}-{i}"), json!(1));
                row["event_name"] = json!("x".repeat(8192));
                row
            })
            .collect();
        call(&t, "POST", "/ingest", json!({"events":rows}), &[], 200);
        let mut meters = 0;
        for _ in 0..102 {
            let frame = receive(&mut fast);
            sequence += 1;
            assert_eq!(frame["sequence"], sequence);
            if frame["kind"] == "meter.updated" {
                assert_eq!(
                    frame["entity"]["quantity"],
                    (500 + (batch + 1) * 100).to_string()
                );
                meters += 1;
            }
        }
        assert_eq!(meters, 1);
    }
    assert_eq!(t.get("/ping").status, 200);
    eprintln!(
        "500 rows, one unread and one continuously drained socket {:?}",
        started.elapsed()
    );
}

#[path = "webhooks/receiver.rs"]
mod receiver;
#[path = "live_billing/work.rs"]
mod work;
