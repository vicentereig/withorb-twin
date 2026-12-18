use super::*;
use orb_twin::{events, runtime::State};

pub(super) fn snapshot(db: &Path) -> State {
    let sql = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap();
    let bytes: Vec<u8> = sql
        .query_row("SELECT state FROM twin_v1 WHERE label=''", [], |r| r.get(0))
        .unwrap();
    serde_json::from_slice(&bytes).unwrap()
}

// Count every failure object in the live snapshot, then read the actual
// contents through the fixture endpoint. Keep version IDs to detect rewrites.
pub(super) fn letters(s: &Store, db: &Path) -> Vec<(String, Value)> {
    let state = serde_json::to_value(snapshot(db)).unwrap();
    state["storage"]["current"]
        .as_object()
        .unwrap()
        .iter()
        .filter(|(path, _)| path.starts_with("fail-bucket/"))
        .map(|(path, version)| {
            let bytes = s.send("GET", &format!("/{path}"), "", "", 200);
            (
                version.as_str().unwrap().to_string(),
                serde_json::from_str(&bytes).unwrap(),
            )
        })
        .collect()
}

pub(super) fn effective(db: &Path) -> Vec<Value> {
    events::effective(&snapshot(db))
        .unwrap()
        .into_iter()
        .cloned()
        .collect()
}

pub(super) fn arrange(s: &Store, operation: &str, outcomes: Value) {
    s.c.ok(json!({"op":"arrange","operation":operation,"outcomes":outcomes}));
}

pub(super) fn advance(s: &Store, to: &str) -> Value {
    s.c.ok(json!({"op":"advance","to":to}))
}

fn message_id(message: &Value) -> &str {
    message["MessageId"].as_str().unwrap()
}

fn invisible(s: &Store) -> Value {
    s.sqs("GetQueueAttributes", json!({}))["Attributes"]["ApproximateNumberOfMessagesNotVisible"]
        .clone()
}

#[test]
fn malformed_mixed_and_valid_files_produce_two_stable_letters_and_two_reports() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("files.db");
    let s = Store::open(Some(&db), fixture(), false);
    s.put("bad.jsonl", &format!("{}\n{{", row("partial")));
    let mut invalid = row("rejected");
    invalid["billable_calls"] = json!({"private":"never-reflect-this"});
    s.put(
        "dir/mixed%20%2B.jsonl",
        &format!("{invalid}\n{}", row("sibling")),
    );
    s.put("after.jsonl", &row("after").to_string());
    let messages = s.peek();
    assert_eq!(messages.len(), 3);
    s.c.ok(json!({"op":"checkpoint","label":"queued"}));
    let check = || {
        s.drain(3);
        assert!(s.peek().is_empty());
        assert_eq!(invisible(&s), "0");
        assert_eq!(s.volume(), 2);
        let hits = s.search(json!(["partial", "rejected", "sibling", "after"]));
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0]["id"], "sibling");
        assert_eq!(hits[1]["id"], "after");
        let records = letters(&s, &db);
        assert_eq!(records.len(), 2);
        for (index, key, reason, row) in [
            (0, "bad.jsonl", "parse", Value::Null),
            (1, "dir/mixed +.jsonl", "validation", json!(1)),
        ] {
            let id = message_id(&messages[index]);
            let expected = json!({"bucket":"source-bucket","message_id":id,"key":key,"offset":0,"row":row,"reason":reason});
            assert!(records.iter().any(|(_, v)| v == &expected), "{records:?}");
            s.send("GET", &format!("/source-bucket/{id}.json"), "", "", 404);
        }
        assert!(!s.c.inspect().to_string().contains("never-reflect-this"));
        (records, hits, effective(&db))
    };
    let first = check();
    assert_eq!(first.2.len(), 2);
    s.c.ok(json!({"op":"restore","label":"queued"}));
    assert!(letters(&s, &db).is_empty());
    assert_eq!(check(), first);
    assert_eq!(s.post("/ingest", http("rejected")).status, 200);
    assert_eq!(s.volume(), 3);
}

#[test]
fn conversion_mapping_schema_and_conflicting_keys_are_isolated_by_record() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("rows.db");
    let s = Store::open(Some(&db), fixture(), false);
    s.put(
        "mixed.csv",
        &format!(
            "id,action,external_customer_id,timestamp,billable_calls,enabled,label\r\n\
        first,call,late,{AT},13,true,\"line\nbreak\"\r\n\
        wrong,call,late,{AT},x,true,text\r\n\
        short,call\r\n\
        flag,call,late,{AT},13,1,text\r\n\
        last,call,late,{AT},9,false,003\r\n"
        ),
    );
    let mut conflict = row("same");
    conflict["billable_calls"] = json!(17);
    let mut collision = row("collision");
    collision["properties"]["billable_calls"] = json!(1);
    let mut schema = row("schema");
    schema["action"] = json!("");
    let rows = [
        row("same"),
        collision,
        json!(null),
        schema,
        row("good"),
        conflict,
        row("good"),
        json!({}),
    ];
    s.put(
        "mixed.jsonl",
        &rows
            .iter()
            .map(Value::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
    );
    let messages = s.peek();
    s.drain(2);
    assert_eq!(s.volume(), 3);
    let accepted = effective(&db);
    assert_eq!(accepted.len(), 3);
    assert_eq!(accepted[0]["properties"]["label"], "line\nbreak");
    assert_eq!(accepted[1]["idempotency_key"], "last");
    assert_eq!(accepted[1]["properties"]["enabled"], false);
    assert_eq!(accepted[2]["idempotency_key"], "good");
    let records = letters(&s, &db);
    assert_eq!(records.len(), 9);
    for (index, n, reason) in [
        (0, 2, "conversion"),
        (0, 3, "columns"),
        (0, 4, "conversion"),
        (1, 1, "validation"),
        (1, 2, "mapping"),
        (1, 3, "mapping"),
        (1, 4, "validation"),
        (1, 6, "validation"),
        (1, 8, "validation"),
    ] {
        let id = message_id(&messages[index]);
        let key = ["mixed.csv", "mixed.jsonl"][index];
        let suffix = if n == 1 {
            String::new()
        } else {
            format!(".{}", n - 1)
        };
        let path = format!("/fail-bucket/{id}{suffix}.json");
        let letter: Value = serde_json::from_str(&s.send("GET", &path, "", "", 200)).unwrap();
        assert_eq!(
            letter,
            json!({"bucket":"source-bucket","key":key,"message_id":id,
                "row":n,"offset":n-1,"reason":reason})
        );
    }
    s.counts(0, 0);
    assert!(s.search(json!(["same", "wrong", "collision"])).is_empty());
    assert_eq!(s.post("/ingest", http("same")).status, 200);
    assert_eq!(s.post("/ingest", http("same")).status, 200);
    assert_eq!(s.search(json!(["same"])).len(), 1);
    assert_eq!(s.volume(), 4);
}

#[test]
fn lost_ack_redelivers_the_committed_notification_across_restart_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("lost.db");
    let start = || Store::open(Some(&db), fixture(), false);
    let s = start();
    arrange(&s, "s3_ack", json!(["timeout"]));
    s.put("retry.jsonl", &row("one").to_string());
    let first = s.peek();
    let id = message_id(&first[0]);
    s.drain(1);
    assert!(s.peek().is_empty());
    assert_eq!(invisible(&s), "1");
    assert_eq!(s.volume(), 1);
    let committed = effective(&db);
    assert_eq!(committed.len(), 1);
    assert_eq!(committed[0]["properties"]["billable_calls"], 13);
    let revision = events::version(&snapshot(&db));
    s.send("DELETE", "/source-bucket/retry.jsonl", "", "", 204);
    drop(s);
    let s = start();
    let pending = advance(&s, "2026-03-01T00:00:04.999999999Z");
    assert_eq!(pending["count"], 0);
    assert_eq!(pending["next_due"], "2026-03-01T00:00:05Z");
    assert_eq!(advance(&s, "2026-03-01T00:00:05Z")["count"], 1);
    let trace = s.c.ok(json!({"op":"inspect","query":{"correlation":id}}));
    let jobs = trace["executed"].as_array().unwrap();
    assert_eq!(jobs.len(), 2);
    assert_eq!(jobs[1]["parent"], jobs[0]["id"]);
    assert_eq!(jobs[1]["kind"], "s3");
    assert_eq!(jobs[1]["correlation"], id);
    assert!(s.peek().is_empty());
    assert_eq!(invisible(&s), "0");
    assert_eq!(s.volume(), 1);
    assert_eq!(effective(&db), committed);
    // A fresh object gets a different notification and the same event key.
    let mut duplicate = row("one");
    duplicate["billable_calls"] = json!(99);
    s.put("copy.jsonl", &duplicate.to_string());
    assert_ne!(message_id(&s.peek()[0]), id);
    s.drain(1);
    assert_eq!(s.volume(), 1);
    assert_eq!(s.search(json!(["one"])).len(), 1);
    assert_eq!(effective(&db), committed);
    assert_eq!(events::version(&snapshot(&db)), revision);
    assert!(letters(&s, &db).is_empty());
}

#[test]
fn transient_errors_retry_the_original_version_without_blocking_other_files() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("retry.db");
    let s = Store::open(Some(&db), fixture(), false);
    arrange(&s, "s3_read", json!(["timeout", "success", "rejection"]));
    s.put("same.jsonl", &row("early").to_string());
    s.put("same.jsonl", &row("later").to_string());
    let messages = s.peek();
    s.drain(2);
    assert_eq!(invisible(&s), "1");
    assert_eq!(s.volume(), 1);
    assert_eq!(effective(&db)[0]["idempotency_key"], "later");
    s.send(
        "POST",
        "/",
        "DeleteMessage",
        &json!({
            "QueueUrl":s.queue,"ReceiptHandle":messages[0]["ReceiptHandle"]
        })
        .to_string(),
        400,
    );
    s.c.ok(json!({"op":"checkpoint","label":"waiting"}));
    let end = "2026-03-01T00:00:10Z";
    let jump = advance(&s, end);
    assert_eq!(jump["count"], 2);
    let trace = s.c.inspect();
    let projected = effective(&db);
    assert_eq!(projected.len(), 2);
    assert_eq!(projected[1]["idempotency_key"], "early");
    s.c.ok(json!({"op":"restore","label":"waiting"}));
    assert_eq!(advance(&s, "2026-03-01T00:00:05Z")["next_due"], end);
    assert_eq!(s.volume(), 1);
    assert_eq!(advance(&s, end)["count"], 1);
    assert_eq!(s.c.inspect(), trace);
    assert_eq!(effective(&db), projected);
    assert_eq!(invisible(&s), "0");
    assert!(s.peek().is_empty());
    assert!(letters(&s, &db).is_empty());
}

#[test]
fn quota_resume_and_lost_ack_preserve_row_offsets_and_failure_objects() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("quota.db");
    let start = || Store::open(Some(&db), fixture(), true);
    let s = start();
    arrange(&s, "s3_ack", json!(["timeout", "rejection"]));
    let mut invalid = row("wrong");
    invalid["action"] = json!("");
    let mut edge = row("edge");
    edge["timestamp"] = json!("2026-02-28T12:01:00Z");
    s.put(
        "quota.jsonl",
        &format!("{invalid}\n{}\n{edge}\nnull", batch(99)),
    );
    s.drain(1);
    assert_eq!(s.volume(), 99);
    assert_eq!(s.post("/ingest", http("blocked")).status, 429);
    assert_eq!(letters(&s, &db).len(), 1);
    assert_eq!(advance(&s, "2026-03-01T00:01:00Z")["count"], 1);
    let committed = letters(&s, &db);
    assert_eq!(committed.len(), 2);
    assert!(committed.iter().any(|(_, v)| v["row"] == 102));
    assert_eq!(effective(&db).len(), 100);
    assert_eq!(s.search(json!(["edge"]))[0]["id"], "edge");
    assert_eq!(invisible(&s), "1");
    drop(s);
    let s = start();
    s.counts(0, 1);
    assert_eq!(letters(&s, &db), committed);
    assert_eq!(advance(&s, "2026-03-01T00:01:10Z")["count"], 2);
    assert_eq!(letters(&s, &db), committed);
    assert_eq!(invisible(&s), "0");
    assert_eq!(effective(&db).len(), 100);
    // Two newly attempted records leave exactly 98 trial slots.
    let events = (0..98)
        .map(|i| http(&format!("extra{i}"))["events"][0].clone())
        .collect::<Vec<_>>();
    assert_eq!(s.post("/ingest", json!({"events":events})).status, 200);
    assert_eq!(s.post("/ingest", http("blocked")).status, 429);
}

#[test]
fn checkpoint_http_jsonl_csv_match_search_and_effective_reports_after_grace() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("parity.db");
    let s = Store::open(Some(&db), fixture(), false);
    // A reflected filter makes effective reads observably different from search.
    let backfill = s.post(
        "/events/backfills",
        json!({
            "timeframe_start":AT,"timeframe_end":"2026-03-01T00:00:00Z",
            "deprecation_filter":"enabled = false"
        }),
    );
    assert_eq!(backfill.status, 200, "{backfill:?}");
    let path = format!(
        "/events/backfills/{}",
        backfill.body["id"].as_str().unwrap()
    );
    let closed = s.c.twin.call(
        &format!("{path}/close"),
        Options {
            method: "POST",
            ..Default::default()
        },
    );
    assert_eq!(closed.status, 200, "{closed:?}");
    s.drain(1);
    assert_eq!(s.c.twin.get(&path).body["status"], "reflected");
    s.c.ok(json!({"op":"checkpoint","label":"base"}));
    let mut reports = Vec::new();
    let mut lines = Vec::new();
    let mut csv =
        String::from("id,action,external_customer_id,timestamp,billable_calls,enabled,region\r\n");
    for (id, calls, enabled) in [
        ("primary", 13, true),
        ("archive", 22, false),
        ("other", 7, true),
        ("primary", 13, true),
    ] {
        reports.push(json!({"idempotency_key":id,"event_name":"call","external_customer_id":"late",
            "timestamp":AT,"properties":{"region":"west","billable_calls":calls,"enabled":enabled}}));
        let mut line = row(id);
        line["billable_calls"] = json!(calls);
        line["enabled"] = json!(enabled);
        lines.push(line.to_string());
        csv.push_str(&format!("{id},call,late,{AT},{calls},{enabled},west\r\n"));
    }
    let run = |file: Option<(&str, &str)>| {
        s.c.ok(json!({"op":"restore","label":"base"}));
        assert_eq!(s.volume(), 0);
        assert!(effective(&db).is_empty());
        if let Some((name, body)) = file {
            arrange(&s, "s3_ack", json!(["timeout"]));
            s.put(name, body);
            s.drain(1);
            assert_eq!(invisible(&s), "1");
        } else {
            for _ in 0..2 {
                let r = s.post("/ingest", json!({"events":reports}));
                assert_eq!(r.status, 200, "{r:?}");
                assert_eq!(r.body, json!({"validation_failed":[]}));
            }
        }
        advance(&s, "2026-03-01T12:00:01Z");
        assert_eq!(s.volume(), 3);
        assert_eq!(invisible(&s), "0");
        assert!(s.peek().is_empty());
        assert!(letters(&s, &db).is_empty());
        let search = s.search(json!(["primary", "archive", "other"]));
        assert_eq!(search.len(), 3);
        assert_eq!(search[1]["deprecated"], true);
        let projected = effective(&db);
        assert_eq!(projected, [reports[0].clone(), reports[2].clone()]);
        (search, projected)
    };
    let expected = run(None);
    assert_eq!(run(Some(("deep/file.jsonl", &lines.join("\n")))), expected);
    assert_eq!(run(Some(("another/file.csv", &csv))), expected);
}

#[test]
fn broken_csv_framing_is_one_file_failure_before_any_rows_commit() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("framing.db");
    let s = Store::open(Some(&db), fixture(), false);
    let prefix = format!(
        "id,action,external_customer_id,timestamp,label\r\nfirst,call,late,{AT},ok\r\nsecond,call,late,{AT},"
    );
    for (i, suffix) in ["\"unclosed", "bare\"quote", "\"extra\"text"]
        .iter()
        .enumerate()
    {
        s.put(&format!("bad{i}.csv"), &format!("{prefix}{suffix}"));
    }
    // The following good file reuses both keys. Inspect the failed files
    // first so deduplication cannot hide an early commit of the first row.
    s.drain(3);
    s.counts(0, 0);
    assert_eq!(s.volume(), 0);
    assert!(s.search(json!(["first", "second"])).is_empty());
    let records = letters(&s, &db);
    assert_eq!(records.len(), 3);
    assert!(
        records
            .iter()
            .all(|(_, v)| v["row"].is_null() && v["reason"] == "parse")
    );
    s.put(
        "ok.csv",
        &format!("{prefix}\"comma, \"\"quoted\"\"\nline\""),
    );
    s.drain(1);
    assert_eq!(letters(&s, &db), records);
    assert_eq!(s.volume(), 2);
    assert_eq!(
        effective(&db)[1]["properties"]["label"],
        "comma, \"quoted\"\nline"
    );
}

// STORAGE-05. A timed-out read must leave all 100 slots available to HTTP.
// Its retry gets no slots until the next UTC minute, despite a 5s read delay.
#[test]
fn read_timeout_preserves_the_full_http_window() {
    let s = Store::open(None, fixture(), true);
    arrange(&s, "s3_read", json!(["timeout"]));
    s.put("usage.jsonl", &row("delayed").to_string());
    s.drain(1);
    s.counts(0, 1);
    assert_eq!(s.volume(), 0);
    let events = (0..100)
        .map(|i| http(&format!("api{i}"))["events"][0].clone())
        .collect::<Vec<_>>();
    let accepted = s.post("/ingest", json!({"events":events}));
    assert_eq!(accepted.status, 200);
    assert_eq!(accepted.body, json!({"validation_failed":[]}));
    assert_eq!(s.volume(), 100);
    let blocked = s.post("/ingest", http("blocked"));
    assert_eq!(blocked.status, 429);
    assert_eq!(
        blocked.body,
        json!({"status":429,
        "type":"https://docs.withorb.com/reference/error-responses#429-too-many-requests",
        "title":"Rate limit exceeded","detail":"Rate limit exceeded"})
    );
    let ids = json!(["blocked", "delayed"]);
    assert!(s.search(ids.clone()).is_empty());
    let retry = advance(&s, "2026-03-01T00:00:05Z");
    assert_eq!(retry["count"], 1);
    assert_eq!(retry["next_due"], "2026-03-01T00:01:00Z");
    s.counts(0, 1);
    advance(&s, "2026-03-01T00:00:59.999999999Z");
    assert!(s.search(ids.clone()).is_empty());
    assert_eq!(s.volume(), 100);
    assert_eq!(advance(&s, "2026-03-01T00:01:00Z")["count"], 1);
    s.counts(0, 0);
    let hits = s.search(ids);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["id"], "delayed");
    assert_eq!(s.volume(), 101);
}

// Reject the actual commit that would persist both a report and a failure.
// The original notification and quota must survive together for the next drain.
#[test]
fn aborted_delivery_rolls_back_reports_letters_quota_and_ack() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("abort.db");
    let s = Store::open(Some(&db), fixture(), true);
    s.put("mixed.jsonl", &format!("null\n{}", batch(99)));
    let messages = s.peek();
    let id = message_id(&messages[0]);
    let sql = rusqlite::Connection::open(&db).unwrap();
    sql.execute_batch(
        "CREATE TRIGGER reject_delivery BEFORE UPDATE OF state ON twin_v1
        WHEN instr(CAST(new.state AS TEXT), 'fail-bucket/') > 0
        BEGIN SELECT RAISE(ABORT, 'fixture'); END;",
    )
    .unwrap();
    let result = s.c.call(json!({"op":"drain","limit":100}));
    sql.execute_batch("DROP TRIGGER reject_delivery").unwrap();
    assert_eq!(result, json!({"error":"control_rejected"}));
    s.counts(1, 0);
    assert_eq!(message_id(&s.peek()[0]), id);
    assert_eq!(s.volume(), 0);
    assert!(letters(&s, &db).is_empty());
    s.drain(1);
    s.counts(0, 0);
    assert_eq!(s.volume(), 99);
    let records = letters(&s, &db);
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].1["message_id"], id);
    assert_eq!(records[0].1["row"], 1);
    assert_eq!(s.post("/ingest", http("blocked")).status, 429);
    assert!(s.search(json!(["blocked"])).is_empty());
}
