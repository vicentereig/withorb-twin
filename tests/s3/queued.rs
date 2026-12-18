//! Exercise public HTTP, loopback object/queue requests and the same durable scope.
use super::{
    delivery::{advance, arrange, effective, letters, snapshot},
    *,
};
use orb_twin::events;

const START: &str = "2026-03-01T00:00:00Z";
const PAYER: &str = "/customers/external_customer_id/late/credits";

fn start(db: &Path, trial: bool) -> Store {
    let mut command = init(fixture(), trial);
    command["settings"]["execution"] = json!({"mode":"queued","paused":["metering"]});
    Store::configured(Client::launch(Some(db), scope()), command)
}

fn resume(s: &Store) {
    s.c.ok(json!({"op":"resume","stage":"metering"}));
}

fn drain(s: &Store) {
    s.c.ok(json!({"op":"drain","limit":200}));
}

fn pending(s: &Store) -> Vec<Value> {
    s.c.inspect()["pending"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|j| j["stage"] == "metering")
        .cloned()
        .collect()
}

fn keyed(s: &Store, body: Value) -> Reply {
    s.c.twin.call(
        "/ingest",
        Options {
            method: "POST",
            headers: &[("Idempotency-Key", "private-request-key")],
            body: Some(body),
            ..Default::default()
        },
    )
}

fn subscription(s: &Store) -> String {
    let create = |path: &str, body| {
        let reply = s.post(path, body);
        assert_eq!(reply.status, 201, "{path} {reply:?}");
        reply.body
    };
    create(
        "/customers",
        json!({"name":"Calls","external_customer_id":"late","email":"a@example.invalid"}),
    );
    create(
        &format!("{PAYER}/ledger_entry"),
        json!({"entry_type":"increment","currency":"credits","amount":100}),
    );
    let item = create("/items", json!({"name":"Calls"}));
    let metric = create(
        "/metrics",
        json!({"name":"Calls","item_id":item["id"],"status":"active","description":null,
        "sql":"SELECT SUM(billable_calls) FROM events WHERE event_name = 'call'"}),
    );
    let plan = create(
        "/plans",
        json!({"name":"Metered","currency":"USD","prices":[{"price":{
        "name":"Calls","currency":"credits","cadence":"monthly","item_id":item["id"],"billable_metric_id":metric["id"],
        "model_type":"unit","unit_config":{"unit_amount":"2"},"conversion_rate":0.25}}]}),
    );
    let sub = create(
        "/subscriptions",
        json!({"external_customer_id":"late","plan_id":plan["id"],"auto_issuance":true}),
    );
    format!("/subscriptions/{}/usage", sub["id"].as_str().unwrap())
}

#[test]
fn http_jsonl_and_csv_each_win_once_and_bill_once_after_metering() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("billing.sqlite");
    let s = start(&db, false);
    let usage = subscription(&s);
    advance(&s, "2026-03-01T00:00:01Z");
    s.c.ok(json!({"op":"checkpoint","label":"base"}));
    let balance = format!("{PAYER}/balance?currency=credits");
    let debits = format!("{PAYER}/ledger?currency=credits&entry_type=decrement");
    let row = json!({"idempotency_key":"private-event-key","timestamp":START,"external_customer_id":"late",
        "event_name":"call","properties":{"billable_calls":60}});
    let body = json!({"events":[row,row]});
    let csv = format!(
        "id,action,external_customer_id,timestamp,billable_calls\r\nprivate-event-key,call,late,{START},60\r\n"
    );
    for first in ["http", "jsonl", "csv"] {
        s.c.ok(json!({"op":"restore","label":"base"}));
        let upload = |via| {
            match via {
                "http" => {
                    let reply = keyed(&s, body.clone());
                    assert_eq!(reply.status, 200, "{reply:?}");
                    assert_eq!(reply.body, json!({"validation_failed":[]}));
                    assert_eq!(
                        keyed(&s, body.clone()).headers["idempotent-replayed"],
                        "true"
                    );
                }
                "jsonl" => s.put("calls.jsonl", &row.to_string()),
                "csv" => s.put("calls.csv", &csv),
                _ => unreachable!(),
            }
            drain(&s);
        };
        upload(first);
        let jobs = pending(&s);
        assert_eq!(jobs.len(), 1);
        let job = &jobs[0];
        assert_eq!(job["input_revision"], 1);
        assert_eq!(job["cause"], if first == "http" { "http" } else { "s3" });
        if first == "http" {
            assert!(job["parent"].is_null());
        } else {
            assert!(
                s.c.inspect()["executed"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .any(|j| j["stage"] == "s3"
                        && j["id"] == job["parent"]
                        && j["correlation"] == job["correlation"])
            );
        }
        let trace = s.c.inspect().to_string();
        assert!(!trace.contains("private-event-key") && !trace.contains("private-request-key"));
        for other in ["http", "jsonl", "csv"] {
            if other != first {
                upload(other);
            }
        }
        // A fresh request repeating the row with a new quantity cannot
        // change its body or enqueue a second debit.
        let mut changed = row.clone();
        changed["properties"]["billable_calls"] = json!(999);
        assert_eq!(s.post("/ingest", json!({"events":[changed]})).status, 200);
        let hits = s.search(json!(["private-event-key"]));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["properties"]["billable_calls"], 60);
        assert_eq!(s.post("/items", json!({"name":"Unrelated"})).status, 201);
        advance(&s, "2026-03-01T01:00:00Z");
        assert_eq!(pending(&s), jobs);
        assert_eq!(events::version(&snapshot(&db)), 0);
        assert!(effective(&db).is_empty());
        assert_eq!(
            s.c.twin.get(&usage).body["data"][0]["usage"][0]["quantity"],
            0
        );
        assert_eq!(s.c.twin.get(&balance).body["balance"], 100);
        assert_eq!(s.c.twin.get(&debits).body["data"], json!([]));
        resume(&s);
        assert_eq!(s.c.ok(json!({"op":"step"}))["count"], 1);
        let metered = snapshot(&db);
        assert_eq!(
            metered.resources["billing.meters"]
                .as_object()
                .unwrap()
                .values()
                .next()
                .unwrap(),
            "60"
        );
        assert!(!metered.resources.contains_key("billing.rated.1"));
        assert_eq!(effective(&db), std::slice::from_ref(&row));
        assert_eq!(
            s.c.twin.get(&usage).body["data"][0]["usage"][0]["quantity"],
            60
        );
        assert_eq!(s.c.twin.get(&balance).body["balance"], 100);
        assert_eq!(s.c.ok(json!({"op":"step"}))["count"], 1);
        let rated = snapshot(&db);
        let sid = usage.split('/').nth(2).unwrap();
        let charge = &rated.resources["billing.rated.1"][sid]["charges"][0];
        assert_eq!(charge["quantity"], "60");
        assert_eq!(charge["gross"], "120");
        assert_eq!(s.c.twin.get(&balance).body["balance"], 100);
        drain(&s);
        let trace = s.c.inspect();
        for stage in ["rating", "ledger", "invoice", "alert"] {
            let children: Vec<_> = trace["executed"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|j| j["stage"] == stage && j["usage_revision"] == 1)
                .collect();
            assert_eq!(children.len(), 1);
            assert_eq!(children[0]["correlation"], job["correlation"]);
            assert_eq!(children[0]["cause"], job["cause"]);
            assert_eq!(children[0]["input_revision"], job["input_revision"]);
        }
        assert_eq!(s.c.twin.get(&balance).body["balance"], 0);
        advance(&s, "2026-04-01T12:00:01Z");
        let ledger = s.c.twin.get(&debits).body;
        assert_eq!(ledger["data"].as_array().unwrap().len(), 1, "{ledger}");
        assert_eq!(ledger["data"][0]["amount"], 100);
        let invoices = s.c.twin.get("/invoices").body;
        assert_eq!(invoices["data"].as_array().unwrap().len(), 1);
        let invoice = &invoices["data"][0];
        assert_eq!(invoice["status"], "issued");
        assert_eq!(invoice["line_items"][0]["credits_applied"], "100.00");
        assert_eq!(invoice["amount_due"], "5.00");
        assert_eq!(s.c.inspect()["queue"]["exhausted"], json!([]));
    }
}

// Wait for Hyper to start reading, then interrupt the body or abandon the
// connection at the first response byte. No timing sleeps or service hooks.
fn interrupt(base: &str, path: &str, body: &str, complete: bool) {
    use std::{
        io::{Read, Write},
        net::{Shutdown, TcpStream},
    };
    let (host, prefix) = base
        .strip_prefix("http://127.0.0.1:")
        .unwrap()
        .split_once('/')
        .unwrap();
    let mut socket =
        TcpStream::connect((Ipv4Addr::LOCALHOST, host.parse::<u16>().unwrap())).unwrap();
    socket
        .set_read_timeout(Some(Duration::from_secs(3)))
        .unwrap();
    let method = if prefix == "v1" { "POST" } else { "PUT" };
    let len = body.len() + usize::from(!complete);
    write!(socket,"{method} /{prefix}{path} HTTP/1.1\r\nHost: 127.0.0.1:{host}\r\nAuthorization: Bearer {}\r\nIdempotency-Key: private-request-key\r\nContent-Type: application/json\r\nContent-Length: {len}\r\nExpect: 100-continue\r\nConnection: close\r\n\r\n", common::KEY).unwrap();
    let expected = b"HTTP/1.1 100 Continue\r\n\r\n";
    let mut header = vec![0; expected.len()];
    socket.read_exact(&mut header).unwrap();
    assert_eq!(header, expected);
    socket.write_all(body.as_bytes()).unwrap();
    if complete {
        let mut byte = [0; 1];
        socket.read_exact(&mut byte).unwrap();
        assert_eq!(&byte, b"H");
    } else {
        socket.shutdown(Shutdown::Write).unwrap();
        let mut bytes = vec![];
        socket.read_to_end(&mut bytes).unwrap();
        assert!(!bytes.starts_with(b"HTTP/1.1 2"));
    }
}

#[test]
fn incomplete_bodies_invalid_batches_and_aborted_commits_leave_the_key_reusable() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lost.sqlite");
    let s = start(&db, false);
    let base = s.c.twin.startup["baseUrl"].as_str().unwrap();
    let mut body = http("one");
    body["events"]
        .as_array_mut()
        .unwrap()
        .push(http("two")["events"][0].clone());
    interrupt(base, "/ingest", &body.to_string(), false);
    interrupt(&s.endpoint, "/source-bucket/upload.jsonl", &batch(1), false);
    s.send("GET", "/source-bucket/upload.jsonl", "", "", 404);
    s.counts(0, 0);
    for (field, invalid) in [
        ("event_name", json!("")),
        ("timestamp", json!("2025-03-01T00:00:00Z")),
        ("idempotency_key", json!("one")),
    ] {
        let mut bad = body.clone();
        bad["events"][1][field] = invalid;
        bad["events"][1]["properties"]["billable_calls"] = json!(2);
        let reply = keyed(&s, bad);
        assert_eq!(reply.status, 400, "{reply:?}");
        assert!(
            !reply.body["validation_failed"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch(
        "CREATE TRIGGER reject_accept BEFORE UPDATE OF state ON twin_v1
        WHEN instr(CAST(new.state AS TEXT), 'events.original.one') > 0
        BEGIN SELECT RAISE(ABORT, 'fixture'); END;",
    )
    .unwrap();
    assert_eq!(keyed(&s, body.clone()).status, 500);
    sql.execute_batch("DROP TRIGGER reject_accept").unwrap();
    assert_eq!(s.volume(), 0);
    assert_eq!(s.c.inspect()["replay_count"], 0);
    assert_eq!(s.c.inspect()["queue"]["events"], json!([]));
    interrupt(base, "/ingest", &body.to_string(), true);
    drop(s);
    let s = start(&db, false);
    let replay = keyed(&s, body.clone());
    assert_eq!(replay.status, 200);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(keyed(&s, http("different")).status, 409);
    assert_eq!(s.volume(), 2);
    assert_eq!(s.search(json!(["one", "two"])).len(), 2);
    assert_eq!(pending(&s).len(), 1);
    assert_eq!(pending(&s)[0]["input_revision"], 2);
    assert!(effective(&db).is_empty());
    resume(&s);
    drain(&s);
    assert_eq!(effective(&db), *body["events"].as_array().unwrap());
}

#[test]
fn a_retry_or_exhausted_batch_cannot_leak_through_a_later_revision() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("revision.sqlite");
    let s = start(&db, false);
    s.c.ok(json!({"op":"arrange","operation":"stage","stage":"metering","outcomes":["timeout","success","rejection","timeout"]}));
    for id in ["first", "second"] {
        assert_eq!(s.post("/ingest", http(id)).status, 200);
    }
    let first = pending(&s)[0].clone();
    resume(&s);
    drain(&s);
    assert_eq!(pending(&s)[0]["id"], first["id"]);
    assert_eq!(pending(&s)[0]["attempt"], 2);
    assert_eq!(events::version(&snapshot(&db)), 1);
    assert_eq!(effective(&db), [http("second")["events"][0].clone()]);
    s.c.ok(json!({"op":"checkpoint","label":"retry"}));
    let finish = || {
        advance(&s, "2026-03-01T00:00:03Z");
        let trace = s.c.inspect();
        assert_eq!(trace["queue"]["exhausted"][0]["id"], first["id"]);
        assert_eq!(s.search(json!(["first", "second"])).len(), 2);
        assert_eq!(s.post("/ingest", http("first")).status, 200);
        assert_eq!(s.post("/ingest", http("third")).status, 200);
        drain(&s);
        assert_eq!(
            effective(&db),
            [
                http("second")["events"][0].clone(),
                http("third")["events"][0].clone()
            ]
        );
        s.c.inspect()
    };
    let first_run = finish();
    s.c.ok(json!({"op":"restore","label":"retry"}));
    assert_eq!(finish(), first_run);
}

#[test]
fn quota_cursor_and_metering_commit_together_even_with_overwrite_and_lost_ack() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("cursor.sqlite");
    let s = start(&db, true);
    arrange(&s, "s3_ack", json!(["timeout"]));
    let mut invalid = row("bad");
    invalid["action"] = json!("");
    s.put(
        "usage.jsonl",
        &format!("null\n{}\n{invalid}\n{}", batch(99), row("last")),
    );
    let original = s.peek()[0]["MessageId"].clone();
    let before = s.c.inspect();
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch(
        "CREATE TRIGGER reject_cursor BEFORE UPDATE OF state ON twin_v1
        WHEN instr(CAST(new.state AS TEXT), 'events.original.f0') > 0
        BEGIN SELECT RAISE(ABORT, 'fixture'); END;",
    )
    .unwrap();
    assert_eq!(s.c.call(json!({"op":"step"}))["error"], "control_rejected");
    sql.execute_batch("DROP TRIGGER reject_cursor").unwrap();
    assert_eq!(s.c.inspect(), before);
    assert_eq!(s.volume(), 0);
    assert!(letters(&s, &db).is_empty());
    s.drain(1);
    assert_eq!(s.volume(), 99);
    assert_eq!(s.post("/ingest", http("blocked")).status, 429);
    assert_eq!(pending(&s)[0]["correlation"], original);
    let initial = letters(&s, &db);
    assert_eq!(initial.len(), 1);
    s.put("usage.jsonl", &row("replacement").to_string());
    drain(&s);
    s.counts(0, 2);
    drop(s);
    let s = start(&db, true);
    advance(&s, "2026-03-01T00:01:00Z");
    s.counts(0, 1);
    assert_eq!(s.volume(), 101);
    let letters_after = letters(&s, &db);
    assert_eq!(letters_after.len(), 2);
    assert!(letters_after.contains(&initial[0]));
    assert!(
        letters_after
            .iter()
            .any(|(_, v)| v["message_id"] == original && v["row"] == 101)
    );
    assert_eq!(pending(&s).len(), 3);
    assert!(effective(&db).is_empty());
    drop(s);
    let s = start(&db, true);
    advance(&s, "2026-03-01T00:01:05Z");
    s.counts(0, 0);
    assert_eq!(letters(&s, &db), letters_after);
    assert_eq!(pending(&s).len(), 3);
    assert_eq!(
        s.search(json!([
            "f0",
            "f98",
            "bad",
            "last",
            "replacement",
            "blocked"
        ]))
        .len(),
        4
    );
    resume(&s);
    drain(&s);
    let rows = effective(&db);
    assert_eq!(rows.len(), 101);
    for (i, r) in rows[..99].iter().enumerate() {
        assert_eq!(r["idempotency_key"], format!("f{i}"));
    }
    assert_eq!(rows[99]["idempotency_key"], "last");
    assert_eq!(rows[100]["idempotency_key"], "replacement");
}

#[test]
fn overload_rejects_only_new_usage_and_suspends_file_without_spinning() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("pressure.sqlite");
    let s = start(&db, false);
    for start in [0, 500, 1000] {
        let rows: Vec<_> = (start..start + 500)
            .map(|i| http(&format!("a{i}"))["events"][0].clone())
            .collect();
        assert_eq!(s.post("/ingest", json!({"events":rows})).status, 200);
    }
    s.put("more.jsonl", &batch(501));
    s.drain(1);
    assert_eq!(s.volume(), 2000);
    assert_eq!(pending(&s).len(), 4);
    assert_eq!(s.post("/ingest", http("a0")).status, 200);
    let over = keyed(&s, http("new"));
    assert_eq!(over.status, 429, "{over:?}");
    assert_eq!(over.body["title"], "Metering queue full");
    assert_eq!(s.c.inspect()["replay_count"], 0);
    assert!(s.search(json!(["new", "f500"])).is_empty());
    s.drain(0);
    drop(s);
    let s = start(&db, false);
    s.drain(0);
    resume(&s);
    drain(&s);
    s.counts(0, 0);
    assert_eq!(effective(&db).len(), 2001);
    let retry = keyed(&s, http("new"));
    assert_eq!(retry.status, 200);
    assert!(!retry.headers.contains_key("idempotent-replayed"));
    drain(&s);
    assert_eq!(s.search(json!(["new", "f500"])).len(), 2);
    assert_eq!(effective(&db).len(), 2002);
}

#[test]
fn saturated_object_queue_refuses_replacement_before_put_success() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("objects.sqlite");
    let s = start(&db, false);
    let path = "/source-bucket/repeated.jsonl";
    let old = row("first").to_string();
    let new = row("second").to_string();
    for _ in 0..64 {
        s.put("repeated.jsonl", &old);
    }
    s.send("PUT", path, "", &new, 503);
    assert_eq!(s.send("GET", path, "", "", 200), old);
    s.counts(64, 0);
    assert_eq!(s.c.ok(json!({"op":"step"}))["count"], 1);
    s.put("repeated.jsonl", &new);
    assert_eq!(s.send("GET", path, "", "", 200), new);
    s.counts(64, 0);
    resume(&s);
    drain(&s);
    s.counts(0, 0);
    assert_eq!(effective(&db).len(), 2);
}

#[test]
fn backfill_is_invisible_until_reflection_and_does_not_publish_a_waiting_batch() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("layers.sqlite");
    let s = start(&db, false);
    assert_eq!(s.post("/ingest", http("waiting")).status, 200);
    let bf = s.post(
        "/events/backfills",
        json!({
            "timeframe_start":"2026-02-27T00:00:00Z","timeframe_end":"2026-02-28T00:00:00Z"
        }),
    );
    assert_eq!(bf.status, 200, "{bf:?}");
    let id = bf.body["id"].as_str().unwrap();
    let mut staged = http("historical");
    staged["events"][0]["timestamp"] = json!("2026-02-27T01:00:00Z");
    assert_eq!(
        s.post(&format!("/ingest?backfill_id={id}"), staged.clone())
            .status,
        200
    );
    assert_eq!(pending(&s).len(), 1);
    assert!(s.search(json!(["historical"])).is_empty());
    assert!(effective(&db).is_empty());
    let close = s.c.twin.call(
        &format!("/events/backfills/{id}/close"),
        Options {
            method: "POST",
            ..Default::default()
        },
    );
    assert_eq!(close.status, 200, "{close:?}");
    assert!(s.search(json!(["historical"])).is_empty());
    drain(&s);
    assert_eq!(s.search(json!(["waiting", "historical"])).len(), 2);
    assert_eq!(effective(&db), [staged["events"][0].clone()]);
    resume(&s);
    drain(&s);
    assert_eq!(
        effective(&db),
        [
            http("waiting")["events"][0].clone(),
            staged["events"][0].clone()
        ]
    );
}

#[test]
fn delayed_batch_publishes_only_the_corrected_usage_at_its_deadline() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("corrections.sqlite");
    let s = start(&db, false);
    let usage = subscription(&s);
    advance(&s, "2026-03-01T00:00:01Z");
    s.c.ok(json!({"op":"delay","stage":"metering","seconds":10}));
    resume(&s);
    let row = |id| {
        json!({"idempotency_key":id,"timestamp":START,"external_customer_id":"late",
        "event_name":"call","properties":{"billable_calls":30}})
    };
    let accepted = s.post("/ingest", json!({"events":[row("edited"),row("removed")]}));
    assert_eq!(accepted.status, 200, "{accepted:?}");
    let amend = json!({"timestamp":START,"external_customer_id":"late",
        "event_name":"call","properties":{"billable_calls":7}});
    for (path, body) in [
        ("/events/edited", Some(amend)),
        ("/events/removed/deprecate", None),
    ] {
        let reply = s.c.twin.call(
            path,
            Options {
                method: "PUT",
                body,
                ..Default::default()
            },
        );
        assert_eq!(reply.status, 200, "{reply:?}");
    }
    drop(s);
    let s = start(&db, false);
    let balance = format!("{PAYER}/balance?currency=credits");
    let quantity = || s.c.twin.get(&usage).body["data"][0]["usage"][0]["quantity"].clone();
    assert_eq!(pending(&s).len(), 1);
    let before = advance(&s, "2026-03-01T00:00:10.999999999Z");
    assert_eq!(before["next_due"], "2026-03-01T00:00:11Z");
    assert_eq!(events::version(&snapshot(&db)), 0);
    assert_eq!(quantity(), 0);
    assert_eq!(s.c.twin.get(&balance).body["balance"], 100);
    advance(&s, "2026-03-01T00:00:11Z");
    assert_eq!(events::version(&snapshot(&db)), 1);
    assert_eq!(quantity(), 7);
    assert_eq!(s.c.twin.get(&balance).body["balance"], 86);
}

#[test]
fn workers_parse_immutable_versions_in_parallel_and_publish_in_put_order() {
    let dir = tempfile::tempdir().unwrap();
    let mut expected = None;
    for n in [1, 4] {
        let db = dir.path().join(format!("files-{n}.db"));
        let mut command = init(fixture(), false);
        command["settings"]["execution"] =
            json!({"mode":"queued","workers":n,"paused":["metering"]});
        let s = Store::configured(Client::launch(Some(&db), scope()), command);
        // Keep four independent versions of one object, then a different
        // encoding and duplicate. Parsed results must match their exact PUT.
        for i in 0..4 {
            let input = (0..60)
                .map(|k| row(&format!("v{i}-{k}")).to_string())
                .collect::<Vec<_>>()
                .join("\n");
            s.put("calls.jsonl", &input);
        }
        s.put("calls.csv",&format!("id,action,external_customer_id,timestamp,billable_calls\r\nlast,call,late,{AT},3\r\n"));
        s.put("duplicate.jsonl", &row("v0-0").to_string());
        s.drain(6);
        let workers = s.c.ok(json!({"op":"workers"}));
        eprintln!("workers={n} after file admission {workers}");
        assert!(workers["saturated"].as_u64().unwrap() >= 1);
        assert!(workers["peak_computing"]["s3"].as_u64().unwrap() >= if n == 1 { 1 } else { 2 });
        assert_eq!(pending(&s).len(), 5);
        assert!(effective(&db).is_empty());
        resume(&s);
        drain(&s);
        let rows = effective(&db);
        assert_eq!(rows.len(), 241);
        for i in 0..4 {
            assert_eq!(rows[60 * i]["idempotency_key"], format!("v{i}-0"));
        }
        assert_eq!(rows[240]["idempotency_key"], "last");
        let done = s.c.inspect();
        assert_eq!(done["queue"]["exhausted"], json!([]));
        assert_eq!(done, *expected.get_or_insert_with(|| done.clone()));
    }
}
