//! Synthetic ORB-56 probes only. The client accepts literal loopback exclusively.
#[path = "capture_prep/effects/backfill.rs"]
mod backfill;
#[path = "capture_prep/effects/callback.rs"]
mod callback;
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "capture_prep/effects/provider.rs"]
mod provider;
#[allow(dead_code)]
#[path = "webhooks/receiver.rs"]
mod receiver;
#[path = "vcr/strict.rs"]
mod strict;

use common::{Options, Reply};
use control::Client;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn at(seconds: i64) -> String {
    let start = strict::ANCHOR
        .parse::<orb_twin::runtime::Instant>()
        .unwrap();
    (start + chrono::TimeDelta::seconds(seconds))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

#[derive(Default)]
struct Bindings(BTreeMap<&'static str, String>);

impl Bindings {
    fn reply(&self, expected: &Value, reply: &Reply) -> Value {
        let mut headers = json!({});
        for key in [
            "idempotency-key",
            "idempotent-replayed",
            "transient-error",
            "orb-dry-run",
            "orb-cache-updated-at",
            "orb-change",
            "retry-after",
        ] {
            let mut entries = reply.headers.get_all(key).iter();
            if let Some(value) = entries.next() {
                headers[key] = match expected["headers"][key].as_str() {
                    Some(v) if entries.next().is_none() && value == v => json!(v),
                    _ => json!("!withheld"),
                };
            }
        }
        json!({"status":reply.status,"headers":headers,"body":self.project(&expected["body"],&reply.body)})
    }

    fn bind(&mut self, alias: &'static str, id: &Value) {
        let s = id.as_str().expect("missing fixture identity");
        assert!(
            !s.is_empty()
                && s.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        );
        assert!(!self.0.values().any(|v| v == s));
        assert!(self.0.insert(alias, s.to_owned()).is_none());
    }

    // Only the reviewed projection's keys and literal values can leave this
    // function. Missing fields, unknown text and changed identities fail closed.
    fn project(&self, shape: &Value, actual: &Value) -> Value {
        match (shape, actual) {
            (Value::Object(fields), Value::Object(data)) => fields
                .iter()
                .map(|(key, value)| {
                    let field = data
                        .get(key)
                        .map(|a| self.project(value, a))
                        .unwrap_or(json!("!missing"));
                    (key.clone(), field)
                })
                .collect(),
            (Value::Array(fields), Value::Array(data)) if fields.len() == data.len() => fields
                .iter()
                .zip(data)
                .map(|(v, a)| self.project(v, a))
                .collect(),
            (Value::String(alias), _) if alias.starts_with('@') => {
                if actual.as_str() == Some(self.0[alias.as_str()].as_str()) {
                    shape.clone()
                } else {
                    json!("!reference")
                }
            }
            (Value::String(code), _) if code.starts_with('#') => {
                if actual == &format!("https://docs.withorb.com/reference/error-responses{code}") {
                    shape.clone()
                } else {
                    json!("!problem")
                }
            }
            _ if shape == actual => shape.clone(),
            _ => json!("!withheld"),
        }
    }
}

struct Probe {
    client: Client,
    area: &'static str,
    ids: Bindings,
    rows: Vec<Value>,
    steps: Vec<String>,
    index: usize,
}

impl Probe {
    // Rebuild every fixture and binding after restore. A second process
    // exercises the same namespace and keys concurrently with independent state.
    fn replay(area: &'static str, tape: &str, exercise: fn(&mut Self)) {
        std::thread::scope(|scope| {
            let isolated = scope.spawn(|| {
                let mut probe = Self::new(area, tape);
                exercise(&mut probe);
                probe.done();
            });
            let mut probe = Self::new(area, tape);
            probe.client.ok(json!({"op":"checkpoint","label":"clean"}));
            exercise(&mut probe);
            probe.done();
            probe.client.ok(json!({"op":"restore","label":"clean"}));
            probe.index = 0;
            probe.ids = Bindings::default();
            exercise(&mut probe);
            probe.done();
            isolated.join().unwrap();
        });
    }

    fn new(area: &'static str, tape: &str) -> Self {
        let manifest: Value =
            serde_json::from_str(include_str!("capture_prep/manifest.json")).unwrap();
        assert_eq!(manifest["source"], "synthetic");
        assert_eq!(manifest["hosted"], "blocked");
        assert_eq!(
            manifest["poll"],
            json!({"attempts":6,"interval_seconds":5,"deadline_seconds":30})
        );
        let case = manifest["cases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["area"] == area)
            .unwrap();
        let steps: Vec<String> = serde_json::from_value(case["steps"].clone()).unwrap();
        let mut offset = 0;
        let requests = steps
            .iter()
            .map(|name| {
                let mut raw = manifest["requests"][name].to_string();
                for id in [
                    "customer_id",
                    "invoice_id",
                    "payment_gateway_connection_id",
                    "provider_customer_id",
                    "subscription_id",
                    "backfill_id",
                    "webhook_endpoint_id",
                ] {
                    raw = raw.replace(&format!("{{{id}}}"), &format!("@{id}"));
                }
                let mut req: Value = serde_json::from_str(&raw).unwrap();
                req["account"] = manifest["account"].clone();
                if req.get("headers").is_none() {
                    req["headers"] = json!({});
                }
                if name == "register" {
                    req["body"]["url"] = json!("@receiver");
                }
                let start = offset;
                offset += match name.as_str() {
                    "backfill" => 25,
                    "invalid_edit" => 30,
                    "edit" => 5,
                    _ => 0,
                };
                (start, req)
            })
            .collect::<Vec<_>>();
        let tape: Value = serde_json::from_str(tape).unwrap();
        strict::playback(area, &tape, &requests).unwrap();
        let rows = tape["interactions"].as_array().unwrap().clone();
        let client = Client::start(
            None,
            json!({"run":area,"account":"synthetic","mode":"test"}),
        );
        Self {
            client,
            area,
            ids: Bindings::default(),
            rows,
            steps,
            index: 0,
        }
    }

    fn setup(&self, method: &str, path: &str, body: Value, status: u16) -> Value {
        let r = self.client.twin.call(
            path,
            Options {
                method,
                body: (!body.is_null()).then_some(body),
                ..Default::default()
            },
        );
        assert_eq!(r.status, status, "{} fixture {method}", self.area);
        r.body
    }

    fn customer(&mut self, mut extra: Value) {
        let mut body = json!({"name":"Synthetic","email":"synthetic@example.invalid","currency":"USD",
            "external_customer_id":self.area,"auto_issuance":false,"auto_collection":false,"email_delivery":false});
        body.as_object_mut()
            .unwrap()
            .append(extra.as_object_mut().unwrap());
        self.ids.bind("@namespace", &json!(self.area));
        let customer = self.setup("POST", "/customers", body, 201);
        self.ids.bind("@customer_id", &customer["id"]);
    }

    fn advance(&self, offset: i64) {
        self.client.ok(json!({"op":"advance","to":at(offset)}));
    }

    fn send(&self, req: &Value) -> Reply {
        let mut wire = req.to_string();
        for (alias, id) in &self.ids.0 {
            wire = wire.replace(alias, id);
        }
        let wire: Value = serde_json::from_str(&wire).unwrap();
        let target = wire["target"].as_str().unwrap();
        assert!(!wire.to_string().contains('@'), "unbound request alias");
        let headers = wire["headers"]
            .as_object()
            .unwrap()
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str().unwrap()))
            .collect::<Vec<_>>();
        self.client.twin.call(
            target,
            Options {
                method: wire["method"].as_str().unwrap(),
                headers: &headers,
                body: wire.get("body").cloned(),
                ..Default::default()
            },
        )
    }

    fn check(&self, index: usize, offset: i64, expected: &Value, reply: &Reply) {
        strict::compare(
            self.area,
            index + 1,
            &at(offset),
            expected,
            &self.ids.reply(expected, reply),
        )
        .unwrap();
    }

    fn step(&mut self, name: &str) -> Value {
        let i = self.index;
        assert_eq!(self.steps[i], name);
        let row = &self.rows[i];
        let offset = row["offset_seconds"].as_i64().unwrap();
        self.advance(offset);
        let reply = self.send(&row["request"]);
        match name {
            "register" if !self.ids.0.contains_key("@webhook_endpoint_id") => {
                self.ids.bind("@webhook_endpoint_id", &reply.body["id"])
            }
            "endpoint" => assert!(reply.body.get("secret").is_none()),
            "replace" => self.ids.bind("@backfill_id", &reply.body["id"]),
            "ledger" if !self.ids.0.contains_key("@debit") => {
                self.ids.bind("@debit", &reply.body["data"][0]["id"])
            }
            _ => {}
        }
        self.check(i, offset, &row["reply"], &reply);
        self.index += 1;
        reply.body
    }

    fn retry(&mut self, name: &str) -> Value {
        let row = &self.rows[self.index];
        let retry = &self.rows[self.index + 1];
        assert!(row["request"] == retry["request"]);
        let key = &row["request"]["headers"]["idempotency-key"];
        assert!(key.is_string());
        assert!(row["reply"]["headers"] == json!({"idempotency-key":key}));
        assert!(
            retry["reply"]["headers"]
                == json!({"idempotency-key":key,"idempotent-replayed":"true"})
        );
        let first = self.step(name);
        let replay = self.step(name);
        assert!(first == replay, "replay payload changed");
        first
    }

    fn done(&self) {
        assert_eq!(self.index, self.steps.len());
    }
}

#[test]
fn unexpected_or_ambiguous_headers_fail_without_disclosing_values() {
    let ids = Bindings::default();
    let expected = json!({"status":200,"headers":{"idempotency-key":"rows","idempotent-replayed":"true"},"body":{}});
    let mut reply = Reply {
        status: 200,
        headers: Default::default(),
        body: json!({}),
    };
    reply
        .headers
        .insert("idempotency-key", "rows".parse().unwrap());
    let reject = |r: &Reply| {
        let actual = ids.reply(&expected, r);
        assert!(!actual.to_string().contains("canary"));
        let diff =
            strict::compare("issued-backfill", 8, strict::ANCHOR, &expected, &actual).unwrap_err();
        assert!(diff.field.starts_with("state.headers."));
    };
    reject(&reply);
    reply
        .headers
        .insert("idempotent-replayed", "true".parse().unwrap());
    assert_eq!(ids.reply(&expected, &reply), expected);
    for key in [
        "idempotency-key",
        "idempotent-replayed",
        "transient-error",
        "orb-dry-run",
        "orb-cache-updated-at",
        "orb-change",
        "retry-after",
    ] {
        let original = reply.headers.clone();
        reply.headers.append(key, "canary".parse().unwrap());
        reject(&reply);
        reply.headers = original;
    }
}

#[test]
fn projected_evidence_withholds_unreviewed_values_and_rejects_changed_links() {
    let mut ids = Bindings::default();
    ids.bind("@customer_id", &json!("canary_id"));
    let shape = json!({"customer":{"id":"@customer_id"},"amount_due":"4.00","payment_attempts":[]});
    let mut raw = json!({"customer":{"id":"canary_id","email":"canary"},"secret":"canary","amount_due":"4.00","payment_attempts":[]});
    assert_eq!(ids.project(&shape, &raw), shape);
    for (field, change) in [
        ("/customer/id", json!("canary_other")),
        ("/amount_due", json!("canary")),
        ("/payment_attempts", json!([{"token":"canary"}])),
    ] {
        let before = raw.pointer_mut(field).unwrap().take();
        *raw.pointer_mut(field).unwrap() = change;
        let projected = ids.project(&shape, &raw);
        assert!(!projected.to_string().contains("canary"));
        let error =
            strict::compare("synthetic", 1, strict::ANCHOR, &shape, &projected).unwrap_err();
        assert!(!format!("{error:?}").contains("canary"));
        *raw.pointer_mut(field).unwrap() = before;
    }
}
