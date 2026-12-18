//! Offline playback for integration tests. See tests/vcr/README.md.
#![allow(dead_code)] // Individual area suites can use just the comparator.
use crate::{common, control::Client};
use chrono::{SecondsFormat, TimeDelta};
use serde_json::{Value, json};
use std::collections::BTreeMap;

pub const ANCHOR: &str = "2026-03-01T00:00:00.000Z";
const REQUEST_HEADERS: &[&str] = &[
    "idempotency-key",
    "dry-run",
    "include-changed-resources",
    "create-pending-subscription-change",
    "orb-cache-max-age-seconds",
    "orb-cache-control",
];
const REPLY_HEADERS: &[&str] = &[
    "idempotency-key",
    "idempotent-replayed",
    "orb-dry-run",
    "transient-error",
    "orb-cache-updated-at",
    "orb-change",
    "retry-after",
];

#[derive(Debug, PartialEq, Eq, serde::Serialize)]
pub struct Difference {
    pub scenario: String,
    pub step: usize,
    pub field: String,
    pub at: String,
}

type Check<T> = Result<T, Difference>;

struct Step<'a> {
    scenario: &'a str,
    index: usize,
    at: String,
}

fn instant(offset: i64) -> Option<String> {
    let at = ANCHOR
        .parse::<orb_twin::runtime::Instant>()
        .unwrap()
        .checked_add_signed(TimeDelta::try_seconds(offset)?)?;
    Some(at.to_rfc3339_opts(SecondsFormat::Millis, true))
}

impl Step<'_> {
    fn fail(&self, field: &str) -> Difference {
        Difference {
            scenario: self.scenario.into(),
            step: self.index,
            field: field.into(),
            at: self.at.clone(),
        }
    }

    fn advance(&mut self, offset: i64) -> Check<()> {
        self.at = instant(offset).ok_or_else(|| self.fail("offset"))?;
        Ok(())
    }

    fn check(&self, field: &str, expected: &Value, actual: &Value) -> Check<()> {
        if let Some(path) = first(field, expected, actual) {
            return Err(self.fail(&path));
        }
        Ok(())
    }
}

/// Scenario and time are test-owned labels. Never include request/response
/// values, unexpected field names, or free-form metadata keys in a diagnostic.
pub fn compare(
    scenario: &str,
    step: usize,
    at: &str,
    expected: &Value,
    actual: &Value,
) -> Check<()> {
    Step {
        scenario,
        index: step,
        at: at.into(),
    }
    .check("state", expected, actual)
}

fn first(path: &str, expected: &Value, actual: &Value) -> Option<String> {
    match (expected, actual) {
        (Value::Object(a), Value::Object(b)) => {
            for (key, value) in a {
                let name = if path.ends_with(".metadata")
                    || key.is_empty()
                    || key.len() > 64
                    || !key
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
                {
                    "*"
                } else {
                    key
                };
                let child = format!("{path}.{name}");
                let Some(other) = b.get(key) else {
                    return Some(child);
                };
                if let Some(diff) = first(&child, value, other) {
                    return Some(diff);
                }
            }
            (a.len() != b.len()).then(|| format!("{path}.unexpected"))
        }
        (Value::Array(a), Value::Array(b)) => {
            for (i, (left, right)) in a.iter().zip(b).enumerate() {
                if let Some(diff) = first(&format!("{path}[{i}]"), left, right) {
                    return Some(diff);
                }
            }
            (a.len() != b.len()).then(|| format!("{path}.length"))
        }
        _ => (expected != actual).then(|| path.into()),
    }
}

fn headers(value: &Value, allowed: &[&str]) -> bool {
    value.as_object().is_some_and(|map| {
        map.iter().all(|(k, v)| {
            allowed.contains(&k.as_str())
                && v.as_str()
                    .is_some_and(|s| hyper::header::HeaderValue::from_str(s).is_ok())
        })
    })
}

fn request(s: &Step, req: &Value) -> Check<()> {
    let path = req["target"].as_str().unwrap_or_default();
    if !path.starts_with('/')
        || path.starts_with("//")
        || path.contains(['#', '\\'])
        || path
            .split('?')
            .next()
            .is_some_and(|p| p == "/v1" || p.starts_with("/v1/"))
        || path.parse::<hyper::http::uri::PathAndQuery>().is_err()
    {
        return Err(s.fail("request.target"));
    }
    if !matches!(
        req["method"].as_str(),
        Some("GET" | "POST" | "PUT" | "DELETE" | "PATCH")
    ) {
        return Err(s.fail("request.method"));
    }
    if req["account"] != "synthetic" {
        return Err(s.fail("request.account"));
    }
    if !headers(&req["headers"], REQUEST_HEADERS) {
        return Err(s.fail("request.headers"));
    }
    if req.as_object().unwrap().len() != 4 + usize::from(req.get("body").is_some()) {
        return Err(s.fail("request"));
    }
    Ok(())
}

fn reply(s: &Step, reply: &Value) -> Check<()> {
    if !headers(&reply["headers"], REPLY_HEADERS) {
        return Err(s.fail("reply.headers"));
    }
    if !matches!(reply["status"].as_u64(), Some(200..=599)) {
        return Err(s.fail("reply.status"));
    }
    if reply.get("body").is_none() || reply.as_object().unwrap().len() != 3 {
        return Err(s.fail("reply.body"));
    }
    Ok(())
}

// Bind an opaque ID exactly once, at an explicit JSON pointer in a reply.
// Never wildcard a monetary field or silently equate two different aliases.
#[derive(Default)]
struct Aliases(BTreeMap<String, String>);

impl Aliases {
    fn bind(
        &mut self,
        s: &Step,
        bindings: &Value,
        expected: &Value,
        observed: Option<&Value>,
    ) -> Check<()> {
        let error = || s.fail("bind");
        for (pointer, token) in bindings.as_object().ok_or_else(error)? {
            let alias = token.as_str().ok_or_else(error)?;
            // During symbolic playback each token represents itself. Substitute
            // a distinct URL-safe stand-in only while checking references.
            let stand_in = format!("offline_{}", alias.trim_matches(['{', '}']));
            let id = match observed {
                None => stand_in.as_str(),
                Some(reply) => reply
                    .pointer(pointer)
                    .and_then(Value::as_str)
                    .ok_or_else(error)?,
            };
            if !pointer.starts_with("/body/")
                || !pointer.ends_with("/id")
                || !alias.starts_with("{{")
                || !alias.ends_with("}}")
                || alias.len() <= 4
                || !alias[2..alias.len() - 2]
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                || expected.pointer(pointer) != Some(token)
                || matches!(id, "" | "." | "..")
                || !id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b))
                || self.0.values().any(|v| v == id)
                || self.0.insert(alias.into(), id.into()).is_some()
            {
                return Err(error());
            }
        }
        Ok(())
    }

    fn expand(&self, s: &Step, value: &mut Value) -> Check<()> {
        match value {
            Value::String(v) if v.contains("{{") => {
                for (alias, id) in &self.0 {
                    *v = v.replace(alias, id);
                }
                if v.contains("{{") {
                    return Err(s.fail("unbound alias"));
                }
            }
            Value::Array(a) => {
                for v in a {
                    self.expand(s, v)?;
                }
            }
            Value::Object(o) => {
                for v in o.values_mut() {
                    self.expand(s, v)?;
                }
            }
            _ => {}
        }
        Ok(())
    }
}

fn send(c: &Client, s: &Step, req: &Value) -> Check<Value> {
    if c.call(json!({"op":"advance","to":s.at}))
        .get("error")
        .is_some()
    {
        return Err(s.fail("advance"));
    }
    let headers = req["headers"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str().unwrap()))
        .collect::<Vec<_>>();
    let r = common::request(
        c.twin.startup["baseUrl"].as_str().unwrap(),
        req["target"].as_str().unwrap(),
        common::Options {
            method: req["method"].as_str().unwrap(),
            headers: &headers,
            body: req.get("body").cloned(),
            ..Default::default()
        },
    )
    .map_err(|_| s.fail("transport"))?;
    let mut result = json!({"status":r.status,"headers":{},"body":r.body});
    for &name in REPLY_HEADERS {
        if let Some(v) = r.headers.get(name) {
            if r.headers.get_all(name).iter().count() != 1 {
                return Err(s.fail("reply.headers"));
            }
            result["headers"][name] = json!(v.to_str().map_err(|_| s.fail("reply.headers"))?);
        }
    }
    Ok(result)
}

/// A GET can skip or repeat intermediate full replies in order. Never accept
/// an intermediate as terminal. Both the attempt count and virtual deadline
/// are fixed by the list of absolute offsets.
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Poll {
    retry_offsets: Vec<i64>,
    intermediate: Vec<Value>,
}

impl Poll {
    fn parse(
        s: &Step,
        row: &Value,
        aliases: &Aliases,
        terminal: &Value,
        last: &mut i64,
    ) -> Check<Self> {
        let mut poll: Self =
            serde_json::from_value(row["poll"].clone()).map_err(|_| s.fail("poll"))?;
        if row["request"]["method"] != "GET"
            || row.get("bind").is_some()
            || poll.intermediate.is_empty()
            || !(1..=100).contains(&poll.retry_offsets.len())
        {
            return Err(s.fail("poll"));
        }
        for via in &mut poll.intermediate {
            reply(s, via)?;
            aliases.expand(s, via)?;
            if via == terminal {
                return Err(s.fail("poll"));
            }
        }
        for &retry in &poll.retry_offsets {
            if retry <= *last || instant(retry).is_none() {
                return Err(s.fail("poll.offset"));
            }
            *last = retry;
        }
        Ok(poll)
    }

    fn finish(
        &self,
        s: &mut Step,
        c: &Client,
        req: &Value,
        terminal: &Value,
        mut observed: Value,
    ) -> Check<Value> {
        let mut position = 0;
        for &retry in &self.retry_offsets {
            if observed == *terminal {
                break;
            }
            let Some(next) = self.intermediate[position..]
                .iter()
                .position(|v| *v == observed)
            else {
                // Unexpected transition. Stop immediately and compare this
                // observation to the required terminal read at the current time.
                break;
            };
            position += next;
            s.advance(retry)?;
            observed = send(c, s, req)?;
        }
        Ok(observed)
    }
}

fn run(
    scenario: &str,
    tape: &Value,
    requests: &[(i64, Value)],
    twin: Option<&Client>,
) -> Check<Vec<Value>> {
    let mut s = Step {
        scenario,
        index: 0,
        at: ANCHOR.into(),
    };
    let rows = tape["interactions"]
        .as_array()
        .ok_or_else(|| s.fail("interactions"))?;
    let metadata = json!({"source":"synthetic","client":"rust-loopback","retries":0,"fixture":common::DEFAULT,"anchor":ANCHOR,"initial":"empty"});
    if tape.as_object().unwrap().len() != 7
        || metadata
            .as_object()
            .unwrap()
            .iter()
            .any(|(k, v)| tape.get(k) != Some(v))
    {
        return Err(s.fail("metadata"));
    }
    let mut aliases = Aliases::default();
    let mut replies = Vec::new();
    let mut last = 0;
    for (offset, original) in requests {
        s.index += 1;
        s.advance(*offset)?;
        let row = rows.get(s.index - 1).ok_or_else(|| s.fail("missing"))?;
        if row.as_object().is_none_or(|o| {
            o.keys().any(|k| {
                !matches!(
                    k.as_str(),
                    "offset_seconds" | "request" | "reply" | "bind" | "poll"
                )
            })
        }) {
            return Err(s.fail("interaction"));
        }
        if *offset < last || row["offset_seconds"] != *offset {
            return Err(s.fail("offset"));
        }
        last = *offset;
        request(&s, &row["request"])?;
        request(&s, original)?;
        s.check("request", &row["request"], original)?;
        let mut req = original.clone();
        aliases.expand(&s, &mut req)?;
        let mut expected = row["reply"].clone();
        reply(&s, &expected)?;
        let observed = twin.map(|c| send(c, &s, &req)).transpose()?;
        if let Some(bindings) = row.get("bind") {
            if let Some(r) = &observed {
                s.check("reply.status", &expected["status"], &r["status"])?;
                s.check("reply.headers", &expected["headers"], &r["headers"])?;
            }
            aliases.bind(&s, bindings, &expected, observed.as_ref())?;
        }
        aliases.expand(&s, &mut expected)?;
        let poll = row
            .get("poll")
            .map(|_| Poll::parse(&s, row, &aliases, &expected, &mut last))
            .transpose()?;
        if let (Some(c), Some(mut observed)) = (twin, observed) {
            if let Some(poll) = poll {
                observed = poll.finish(&mut s, c, &req, &expected, observed)?;
            }
            for field in ["status", "headers", "body"] {
                s.check(
                    &format!("reply.{field}"),
                    &expected[field],
                    &observed[field],
                )?;
            }
            replies.push(observed);
        } else {
            replies.push(row["reply"].clone());
        }
    }
    s.index += 1;
    if let Some(unused) = rows.get(requests.len()) {
        if let Some(at) = unused["offset_seconds"].as_i64().and_then(instant) {
            s.at = at;
        }
        return Err(s.fail("unused"));
    }
    if requests.is_empty() {
        return Err(s.fail("empty"));
    }
    Ok(replies)
}

pub fn playback(scenario: &str, tape: &Value, requests: &[(i64, Value)]) -> Check<Vec<Value>> {
    run(scenario, tape, requests, None)
}

pub fn replay(scenario: &str, tape: &Value, requests: &[(i64, Value)]) -> Check<Vec<Value>> {
    playback(scenario, tape, requests)?;
    let c = Client::start(
        None,
        json!({"run":"vcr","account":"synthetic","mode":"test"}),
    );
    c.ok(json!({"op":"checkpoint","label":"clean"}));
    let first = run(scenario, tape, requests, Some(&c))?;
    c.ok(json!({"op":"restore","label":"clean"}));
    let second = run(scenario, tape, requests, Some(&c))?;
    for (i, (a, b)) in first.iter().zip(&second).enumerate() {
        let mut s = Step {
            scenario,
            index: i + 1,
            at: ANCHOR.into(),
        };
        s.advance(requests[i].0)?;
        s.check("restored", a, b)?;
    }
    Ok(second)
}
