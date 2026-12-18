//! Exercise the private fixture endpoint and the public API on the same
//! compiled process. No AWS credentials, resolver, external SDK or wall clock.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "webhooks/receiver.rs"]
mod receiver;
#[path = "vcr/strict.rs"]
mod strict;

use common::{Options, Reply};
use control::Client;
use http_body_util::{BodyExt, Full};
use hyper::{Request, body::Bytes, client::conn::http1};
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use std::{net::Ipv4Addr, path::Path, time::Duration};

const AT: &str = "2026-02-28T23:59:00Z";
const VOLUME: &str =
    "/events/volume?timeframe_start=2026-02-28T23:00:00Z&timeframe_end=2026-03-01T00:00:00Z";
const ARN: &str = "arn:aws:sqs:eu-west-1:000000000000:orb-events";

fn fixture() -> Value {
    json!({
        "bucket":"source-bucket","dead_letter_bucket":"fail-bucket","region":"eu-west-1",
        "queue_arn":ARN,
        "source_access":["s3:ListBucket","s3:GetObject","s3:GetObjectAcl"],
        "dead_letter_access":["s3:ListBucket","s3:GetObject","s3:GetObjectAcl","s3:PutObject","s3:PutObjectAcl"],
        "mapping":{"id":"idempotency_key","action":"event_name"},
        "csv_types":{"billable_calls":"number","enabled":"boolean"}
    })
}

fn init(provider: Value, trial: bool) -> Value {
    json!({"op":"initialize","revision":"synthetic-1",
        "settings":{"providers":{"s3":provider},"flags":{"throttle":trial,"trial":trial}}})
}

fn scope() -> Value {
    json!({"run":"storage","account":"synthetic","mode":"test"})
}

struct Store {
    c: Client,
    endpoint: String,
    queue: String,
}

impl Store {
    fn open(db: Option<&Path>, provider: Value, trial: bool) -> Self {
        Self::initialize(Client::launch(db, scope()), provider, trial)
    }

    fn initialize(c: Client, provider: Value, trial: bool) -> Self {
        Self::configured(c, init(provider, trial))
    }

    fn configured(c: Client, command: Value) -> Self {
        let ready = c.ok(command);
        let endpoint = ready["s3"]["endpoint"].as_str().unwrap().to_string();
        let queue = ready["s3"]["queueUrl"].as_str().unwrap().to_string();
        assert!(queue == format!("{endpoint}/000000000000/orb-events"));
        Self { c, endpoint, queue }
    }

    fn send(&self, method: &str, path: &str, target: &str, body: &str, status: u16) -> String {
        let (port, token) = self
            .endpoint
            .strip_prefix("http://127.0.0.1:")
            .unwrap()
            .split_once('/')
            .unwrap();
        let mut builder = Request::builder()
            .method(method)
            .uri(format!("/{token}{path}"))
            .header("Host", format!("127.0.0.1:{port}"));
        if !target.is_empty() {
            builder = builder
                .header("Content-Type", "application/x-amz-json-1.0")
                .header("X-Amz-Target", format!("AmazonSQS.{target}"));
        }
        let request = builder
            .body(Full::new(Bytes::copy_from_slice(body.as_bytes())))
            .unwrap();
        let send = async {
            let stream =
                tokio::net::TcpStream::connect((Ipv4Addr::LOCALHOST, port.parse::<u16>().unwrap()))
                    .await
                    .unwrap();
            let (mut client, connection) = http1::handshake(TokioIo::new(stream)).await.unwrap();
            tokio::spawn(connection);
            let result = client.send_request(request).await.unwrap();
            assert_eq!(result.status(), status, "{method} {path}");
            if method == "PUT" && status == 200 {
                assert!(!result.headers()["x-amz-version-id"].is_empty());
            }
            String::from_utf8(
                result
                    .into_body()
                    .collect()
                    .await
                    .unwrap()
                    .to_bytes()
                    .to_vec(),
            )
            .unwrap()
        };
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(async {
                tokio::time::timeout(Duration::from_secs(5), send)
                    .await
                    .unwrap()
            })
    }

    fn put(&self, key: &str, body: &str) {
        self.send("PUT", &format!("/source-bucket/{key}"), "", body, 200);
    }

    fn sqs(&self, target: &str, mut command: Value) -> Value {
        command["QueueUrl"] = json!(self.queue);
        serde_json::from_str(&self.send("POST", "/", target, &command.to_string(), 200)).unwrap()
    }

    fn peek(&self) -> Vec<Value> {
        self.sqs(
            "ReceiveMessage",
            json!({"MaxNumberOfMessages":10,"VisibilityTimeout":0}),
        )["Messages"]
            .as_array()
            .unwrap()
            .clone()
    }

    fn counts(&self, visible: usize, hidden: usize) {
        let reply = self.sqs("GetQueueAttributes", json!({}));
        let attrs = &reply["Attributes"];
        assert_eq!(attrs["ApproximateNumberOfMessages"], visible.to_string());
        assert_eq!(
            attrs["ApproximateNumberOfMessagesNotVisible"],
            hidden.to_string()
        );
    }

    fn post(&self, path: &str, body: Value) -> Reply {
        self.c.twin.call(
            path,
            Options {
                method: "POST",
                body: Some(body),
                ..Default::default()
            },
        )
    }

    fn search(&self, ids: Value) -> Vec<Value> {
        let result = self.post("/events/search", json!({"event_ids":ids}));
        assert_eq!(result.status, 200, "{result:?}");
        result.body["data"].as_array().unwrap().clone()
    }

    fn volume(&self) -> u64 {
        let r = self.c.twin.get(VOLUME);
        assert_eq!(r.status, 200, "{r:?}");
        r.body["data"][0]["count"].as_u64().unwrap()
    }

    fn drain(&self, count: u64) {
        assert_eq!(self.c.ok(json!({"op":"drain","limit":100}))["count"], count);
    }
}

fn row(id: &str) -> Value {
    json!({"id":id,"timestamp":AT,"action":"call","external_customer_id":"late",
        "properties":{"region":"west"},"billable_calls":13,"enabled":true})
}

fn batch(count: usize) -> String {
    (0..count)
        .map(|i| row(&format!("f{i}")).to_string())
        .collect::<Vec<_>>()
        .join("\n")
}

fn http(id: &str) -> Value {
    json!({"events":[{"idempotency_key":id,"timestamp":AT,"event_name":"call",
        "external_customer_id":"late","properties":{"billable_calls":33}}]})
}

#[test]
fn actual_uploads_notify_then_share_typed_ingestion_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("store.db");
    let start = || Store::open(Some(&db), fixture(), false);
    let s = start();
    let csv = format!(
        "id,action,external_customer_id,timestamp,billable_calls,enabled,label,code\r\nfrom-csv,call,late,{AT},13,true,\"a,\"\"b\"\"\nline\",003\r\n"
    );
    s.put("nested/one%20%2B%25.jsonl", &row("from-json").to_string());
    s.put("totally/different/records.csv", &csv);
    assert_eq!(
        s.send(
            "GET",
            "/source-bucket/totally/different/records.csv",
            "",
            "",
            200
        ),
        csv
    );
    let attr = s.sqs("GetQueueAttributes", json!({"AttributeNames":["All"]}));
    assert_eq!(attr["Attributes"]["QueueArn"], ARN);
    assert_eq!(attr["Attributes"]["ApproximateNumberOfMessages"], "2");
    let messages = s.peek();
    assert_eq!(messages.len(), 2);
    let body: Value = serde_json::from_str(messages[0]["Body"].as_str().unwrap()).unwrap();
    let record = &body["Records"][0];
    assert_eq!(record["eventSource"], "aws:s3");
    assert_eq!(record["eventName"], "ObjectCreated:Put");
    assert_eq!(record["awsRegion"], "eu-west-1");
    assert_eq!(record["s3"]["bucket"]["name"], "source-bucket");
    assert_eq!(record["s3"]["object"]["key"], "nested%2Fone+%2B%25%2Ejsonl");
    let keys = json!(["from-json", "from-csv"]);
    assert!(s.search(keys.clone()).is_empty());
    drop(s);
    let s = start();
    s.drain(2);
    assert!(s.peek().is_empty());
    let events = s.search(keys.clone());
    assert_eq!(events.len(), 2);
    for (i, event) in events.iter().enumerate() {
        assert_eq!(event["id"], keys[i]);
        assert_eq!(event["event_name"], "call");
        assert_eq!(event["properties"]["billable_calls"], 13);
        assert_eq!(event["properties"]["enabled"], true);
        assert!(event["properties"].get("id").is_none());
        assert!(event["properties"].get("action").is_none());
    }
    assert_eq!(events[0]["properties"]["region"], "west");
    assert_eq!(events[1]["properties"]["label"], "a,\"b\"\nline");
    assert_eq!(events[1]["properties"]["code"], "003");
    assert_eq!(s.post("/ingest", http("from-json")).status, 200);
    assert_eq!(s.search(keys), events);
    assert_eq!(s.volume(), 2);
}

#[test]
fn prefix_only_creates_matching_work_and_delete_keeps_the_projection() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("scope.db");
    let mut f = fixture();
    f["prefix"] = json!("events/");
    let s = Store::open(Some(&db), f, false);
    for name in ["/source-bucket", "/fail-bucket"] {
        s.send("HEAD", name, "", "", 200);
    }
    s.send("HEAD", "/unknown", "", "", 404);
    let xml = s.send("GET", "/source-bucket?notification", "", "", 200);
    assert!(
        xml.contains(ARN)
            && xml.contains("s3:ObjectCreated:*")
            && xml.contains("<Value>events/</Value>")
    );
    assert!(
        !s.send("GET", "/fail-bucket?notification", "", "", 200)
            .contains(ARN)
    );
    s.send(
        "PUT",
        "/fail-bucket/events/a.jsonl",
        "",
        &row("dlq").to_string(),
        200,
    );
    s.put("events-other/a.jsonl", &row("extra").to_string());
    s.put("Events/a.jsonl", &row("case").to_string());
    assert!(s.peek().is_empty());
    s.put("events%2Fa.jsonl", &row("yes").to_string());
    assert_eq!(s.peek().len(), 1);
    let pending = s.c.inspect()["pending"].clone();
    assert_eq!(pending.as_array().unwrap().len(), 1);
    assert_eq!(pending[0]["kind"], "s3");
    assert!(!pending.to_string().contains("events/"));
    s.drain(1);
    s.send("DELETE", "/source-bucket/events/a.jsonl", "", "", 204);
    s.send("GET", "/source-bucket/events/a.jsonl", "", "", 404);
    s.drain(0);
    assert!(s.peek().is_empty());
    let hits = s.search(json!(["dlq", "extra", "case", "yes"]));
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0]["id"], "yes");
    assert_eq!(s.volume(), 1);
    let sql = rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
        .unwrap();
    let bytes: Vec<u8> = sql
        .query_row("SELECT state FROM twin_v1 WHERE label=''", [], |r| r.get(0))
        .unwrap();
    let state: orb_twin::runtime::State = serde_json::from_slice(&bytes).unwrap();
    let effective = orb_twin::events::effective(&state).unwrap();
    assert_eq!(effective.len(), 1);
    assert_eq!(effective[0]["idempotency_key"], "yes");
    assert_eq!(effective[0]["properties"]["billable_calls"], 13);
}

#[test]
fn trial_charges_99_file_rows_and_one_http_row_then_resumes_on_utc_minutes() {
    let s = Store::open(None, fixture(), true);
    s.put("first.jsonl", &batch(99));
    s.drain(1);
    assert_eq!(s.volume(), 99);
    assert_eq!(s.post("/ingest", http("hundred")).status, 200);
    assert_eq!(s.post("/ingest", http("denied")).status, 429);
    assert_eq!(s.volume(), 100);
    s.put("next.jsonl", &batch(101));
    s.drain(1);
    assert!(s.search(json!(["denied", "f99", "f100"])).is_empty());
    let a = s.c.ok(json!({"op":"advance","to":"2026-03-01T00:01:00Z"}));
    assert_eq!(a["next_due"], "2026-03-01T00:02:00Z");
    assert_eq!(s.volume(), 101); // 99 attempted duplicate keys and one new report
    assert_eq!(s.post("/ingest", http("denied")).status, 429);
    s.c.ok(json!({"op":"advance","to":"2026-03-01T00:02:00Z"}));
    assert_eq!(s.volume(), 102);
    assert_eq!(s.post("/ingest", http("denied")).status, 200);
    assert_eq!(s.volume(), 103);
    assert!(s.peek().is_empty());
}

#[test]
fn setup_checks_region_permissions_distinct_buckets_filters_and_mapping() {
    let c = Client::launch(None, scope());
    for field in ["source_access", "dead_letter_access"] {
        for i in 0..fixture()[field].as_array().unwrap().len() {
            let mut f = fixture();
            let missing = f[field].as_array_mut().unwrap().remove(i);
            assert_eq!(
                c.call(init(f, false)),
                json!({"error":"control_rejected"}),
                "{field} without {missing}"
            );
            assert_eq!(c.twin.get("/ping").status, 401);
        }
    }
    for (field, invalid) in [
        (
            "queue_arn",
            json!("arn:aws:sqs:us-west-1:000000000000:orb-events"),
        ),
        (
            "queue_arn",
            json!("arn:aws:sns:eu-west-1:000000000000:orb-events"),
        ),
        ("dead_letter_bucket", json!("source-bucket")),
        ("prefix", json!("events/*")),
        (
            "mapping",
            json!({"id":"idempotency_key","key":"idempotency_key"}),
        ),
        ("mapping", json!({"id":"not_an_ingest_field"})),
        ("csv_types", json!({"count":"guess"})),
    ] {
        let mut f = fixture();
        f[field] = invalid;
        assert_eq!(
            c.call(init(f, false))["error"],
            "control_rejected",
            "{field}"
        );
        assert_eq!(c.twin.get("/ping").status, 401);
    }
    let ready = c.ok(init(fixture(), false));
    assert_ne!(ready["fingerprint"], common::DEFAULT);
    assert_eq!(c.twin.get("/source-bucket").status, 404);
}

#[test]
fn queue_visibility_ack_and_snapshot_control_the_actual_ingestion_path() {
    let s = Store::open(None, fixture(), false);
    s.put("same.jsonl", &row("one").to_string());
    s.counts(1, 0);
    s.put("same.jsonl", &row("two").to_string());
    s.counts(2, 0);
    s.c.ok(json!({"op":"checkpoint","label":"queued"}));
    let first = s.sqs("ReceiveMessage", json!({"VisibilityTimeout":5}));
    s.counts(1, 1);
    let second = s.sqs("ReceiveMessage", json!({}));
    s.counts(0, 2);
    assert_ne!(
        first["Messages"][0]["MessageId"],
        second["Messages"][0]["MessageId"]
    );
    let handle = &second["Messages"][0]["ReceiptHandle"];
    assert_eq!(
        s.sqs("DeleteMessage", json!({"ReceiptHandle":handle})),
        json!({})
    );
    s.counts(0, 1);
    // A replayed receipt must not remove the other version.
    let replay = json!({"QueueUrl":s.queue,"ReceiptHandle":handle});
    assert!(
        s.send("POST", "/", "DeleteMessage", &replay.to_string(), 400)
            .is_empty()
    );
    s.counts(0, 1);
    assert!(s.peek().is_empty());
    assert_eq!(
        s.c.ok(json!({"op":"drain","limit":10}))["next_due"],
        "2026-03-01T00:00:05Z"
    );
    assert_eq!(s.volume(), 0);
    s.c.ok(json!({"op":"advance","to":"2026-03-01T00:00:05Z"}));
    s.counts(0, 0);
    assert_eq!(s.volume(), 1);
    assert_eq!(s.search(json!(["one", "two"]))[0]["id"], "one");
    s.c.ok(json!({"op":"restore","label":"queued"}));
    assert_eq!(s.volume(), 0);
    s.counts(2, 0);
    let restored = s.peek();
    assert_eq!(restored.len(), 2);
    assert_eq!(restored[0]["MessageId"], first["Messages"][0]["MessageId"]);
    assert_eq!(restored[1]["MessageId"], second["Messages"][0]["MessageId"]);
    s.drain(2);
    s.counts(0, 0);
    assert_eq!(s.volume(), 2);
    assert_eq!(s.search(json!(["one", "two"])).len(), 2);
    s.c.ok(json!({"op":"reset","revision":"synthetic-1"}));
    assert!(s.peek().is_empty());
    s.send("GET", "/source-bucket/same.jsonl", "", "", 404);
    assert_eq!(s.volume(), 0);
}

#[test]
fn invalid_properties_identity_grace_schema_mapping_and_csv_do_not_enter_usage() {
    let s = Store::open(None, fixture(), false);
    let mut invalid = row("bad");
    invalid["billable_calls"] = json!({"$serde_json::private::Number":"13"});
    s.put("nested.jsonl", &invalid.to_string());
    for (field, value) in [
        ("timestamp", json!("2026-02-28T11:59:59Z")),
        ("customer_id", json!("unknown")),
        ("action", json!("")),
        ("properties", json!({"billable_calls":14})),
        ("idempotency_key", json!("collision")),
    ] {
        let mut invalid = row("bad");
        invalid[field] = value;
        s.put(&format!("{field}.jsonl"), &invalid.to_string());
    }
    let header = "id,action,external_customer_id,timestamp,billable_calls";
    s.put("coerce.csv", &format!("{header}\nbad,call,late,{AT},oops"));
    s.put(
        "headers.csv",
        &format!("{header},id\nbad,call,late,{AT},13,bad"),
    );
    let messages = s.peek();
    assert_eq!(messages.len(), 8);
    s.drain(8);
    assert!(s.search(json!(["bad", "collision"])).is_empty());
    assert_eq!(s.volume(), 0);
    for m in messages {
        let key = m["MessageId"].as_str().unwrap();
        let marker = s.send("GET", &format!("/fail-bucket/{key}.json"), "", "", 200);
        assert_eq!(
            serde_json::from_str::<Value>(&marker).unwrap()["message_id"],
            key
        );
    }
    assert!(s.peek().is_empty());
    s.put("corrected.jsonl", &row("bad").to_string());
    s.drain(1);
    assert_eq!(s.volume(), 1);
}

#[test]
fn files_exceed_the_http_batch_cap_and_sizing_recommendations_are_optional() {
    let s = Store::open(None, fixture(), false);
    s.put("large.jsonl", &batch(501));
    s.drain(1);
    assert_eq!(s.volume(), 501);
    assert_eq!(s.search(json!(["f0", "f499", "f500"])).len(), 3);
    let mut standard = http("native")["events"][0].clone();
    standard["billable_calls"] = json!(13);
    standard["properties"] = json!({});
    s.put("native.jsonl", &standard.to_string());
    s.drain(1);
    assert_eq!(s.volume(), 502);
    assert_eq!(
        s.search(json!(["native"]))[0]["properties"],
        json!({"billable_calls":13})
    );
}

#[test]
fn same_database_isolates_buckets_messages_and_capabilities_across_scopes() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("shared.db");
    let a = Store::open(Some(&db), fixture(), false);
    let mut other = scope();
    other["account"] = json!("second");
    let mut b = Store::initialize(Client::launch(Some(&db), other), fixture(), false);
    a.put("shared.jsonl", &row("a").to_string());
    b.send("GET", "/source-bucket/shared.jsonl", "", "", 404);
    assert!(b.peek().is_empty());
    b.send(
        "POST",
        "/",
        "ReceiveMessage",
        &json!({"QueueUrl":a.queue}).to_string(),
        400,
    );
    let own = b.endpoint.clone();
    b.endpoint = format!(
        "{}/{}",
        own.rsplit_once('/').unwrap().0,
        a.endpoint.rsplit_once('/').unwrap().1
    );
    b.send(
        "PUT",
        "/source-bucket/shared.jsonl",
        "",
        &row("foreign").to_string(),
        403,
    );
    b.endpoint = own;
    b.put("shared.jsonl", &row("b").to_string());
    b.drain(1);
    assert_eq!(a.volume(), 0);
    a.drain(1);
    let keys = json!(["a", "b", "foreign"]);
    assert_eq!(a.search(keys.clone())[0]["id"], "a");
    assert_eq!(b.search(keys)[0]["id"], "b");
    assert_eq!(a.volume(), 1);
    assert_eq!(b.volume(), 1);
}

#[path = "s3/billing_matrix.rs"]
mod billing_matrix;
#[path = "s3/delivery.rs"]
mod delivery;
#[path = "s3/parity_40.rs"]
mod parity_40;
#[path = "s3/queued.rs"]
mod queued;
