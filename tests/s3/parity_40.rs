//! Only the public HTTP reference is on tape. Upload, drain,
//! restore and deletion stay in the local driver, including all capabilities.
use super::*;

// STORAGE-03/04/05. A correction at the same path can arrive while the
// original notification is still waiting for its acknowledgment.
#[test]
fn correction_during_ack_loss_keeps_the_letter_on_the_failed_version() {
    let mut f = fixture();
    f["dead_letter_bucket"] = json!("failure-bucket");
    let s = Store::open(None, f, false);
    s.c.ok(json!({"op":"arrange","operation":"s3_ack","outcomes":["timeout"]}));
    let key = "events/day%20%2B.jsonl";
    let mut invalid = row("corrected");
    invalid["action"] = json!("");
    s.put(key, &format!("{}\n{invalid}", row("accepted")));
    let original = s.peek()[0]["MessageId"].as_str().unwrap().to_owned();
    let path = format!("/failure-bucket/{original}.1.json");
    s.send("GET", &path, "", "", 404);
    s.drain(1);
    s.counts(0, 1);
    assert_eq!(s.volume(), 1);
    assert!(s.search(json!(["corrected"])).is_empty());
    let check_letter = || {
        let body = s.send("GET", &path, "", "", 200);
        assert_eq!(
            serde_json::from_str::<Value>(&body).unwrap(),
            json!({"message_id":original,"bucket":"source-bucket","key":"events/day +.jsonl",
                "offset":1,"row":2,"reason":"validation"})
        );
    };
    check_letter();
    s.put(key, &format!("{}\n{}", row("accepted"), row("corrected")));
    s.counts(1, 1);
    let replacement = s.peek()[0]["MessageId"].as_str().unwrap().to_owned();
    assert_ne!(replacement, original);
    s.drain(1);
    s.counts(0, 1);
    let check_correction = || {
        assert_eq!(s.volume(), 2);
        let hits = s.search(json!(["corrected"]));
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0]["id"], "corrected");
        assert_eq!(hits[0]["event_name"], "call");
        check_letter();
        s.send(
            "GET",
            &format!("/failure-bucket/{replacement}.1.json"),
            "",
            "",
            404,
        );
    };
    check_correction();
    assert_eq!(
        s.c.ok(json!({"op":"advance","to":"2026-03-01T00:00:05Z"}))["count"],
        1
    );
    s.counts(0, 0);
    check_correction();
}

// STORAGE-02.
#[test]
fn mapped_files_match_http_before_delivery_after_drain_and_after_deletion() {
    const START: &str = "2026-03-01T00:00:00Z";
    let filter = json!({"event_ids":["E1"],"timeframe_start":START,
        "timeframe_end":"2026-04-01T00:00:00Z"});
    let search = json!({"account":"synthetic","method":"POST","target":"/events/search",
        "headers":{},"body":filter});
    let ingest = json!({"account":"synthetic","method":"POST","target":"/ingest","headers":{},
        "body":{"events":[{"idempotency_key":"E1","event_name":"calls","external_customer_id":"a",
            "timestamp":START,"properties":{"units":13,"label":"003"}}]}});
    let tape = serde_json::from_str(include_str!("../parity/40/day.json")).unwrap();
    let reference = strict::replay(
        "STORAGE-02-http",
        &tape,
        &[(0, search.clone()), (0, ingest), (0, search)],
    )
    .unwrap();

    let mut f = fixture();
    f["csv_types"] = json!({"units":"number"});
    f["prefix"] = json!("events/");
    let s = Store::open(None, f, false);
    s.c.ok(json!({"op":"checkpoint","label":"empty"}));
    let line = json!({"id":"E1","action":"calls","external_customer_id":"a",
        "timestamp":START,"units":13,"label":"003"});
    let csv = format!(
        "id,action,external_customer_id,timestamp,units,label\r\nE1,calls,a,{START},13,003\r\n"
    );
    for (ext, file) in [("jsonl", line.to_string()), ("csv", csv)] {
        let scenario = format!("STORAGE-02-{ext}");
        let check = |step, expected: &Value| {
            let r = s.post("/events/search", filter.clone());
            assert_eq!(r.status, 200);
            strict::compare(&scenario, step, START, &expected["body"], &r.body).unwrap();
        };
        s.c.ok(json!({"op":"restore","label":"empty"}));
        let key = format!("events/day.{ext}");
        s.put(&key, &file);
        s.counts(1, 0);
        check(1, &reference[0]);
        s.drain(1);
        s.counts(0, 0);
        check(2, &reference[2]);
        s.send("DELETE", &format!("/source-bucket/{key}"), "", "", 204);
        s.send("GET", &format!("/source-bucket/{key}"), "", "", 404);
        s.counts(0, 0);
        check(3, &reference[2]);
        // A new notification with the old event key cannot bill a second row.
        s.put(&key, &file);
        s.drain(1);
        s.counts(0, 0);
        check(4, &reference[2]);
    }
}
