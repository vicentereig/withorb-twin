use super::{Input, Reply, problem};
use crate::{
    fixture::sha256,
    runtime::{Instant, Outcome, Runtime, State},
};
use anyhow::Result;
use chrono::TimeDelta;
use hyper::Method;
use serde::{Deserialize, Serialize};
use serde_json::json;

pub(super) fn allowed(runtime: &Runtime, hash: &str, template: &str, method: &Method) -> bool {
    let mut parts = template.trim_start_matches('/').split('/');
    let resource = match parts.next().unwrap() {
        "account" => parts.next().unwrap(),
        "ingest" => "events",
        "credit_blocks" => "customers",
        "invoice_line_items" => "invoices",
        "subscription_changes" => "subscriptions",
        other => other,
    };
    let write = method != Method::GET
        && !matches!(
            template,
            "/events/search"
                | "/prices/evaluate_preview_events"
                | "/prices/evaluate"
                | "/prices/{price_id}/evaluate"
                | crate::costs::GROUPED
        );
    runtime.permitted(hash, resource, write)
}

pub(super) fn revoked(state: &State, hash: &str) -> bool {
    state
        .resources
        .contains_key(&format!("http.revoked.{hash}"))
}

// Scripted failures and quota usage are transport state. Consume them
// independently of domain rollback and the replay result.
pub(super) fn admit(runtime: &Runtime, input: &Input, hash: &str) -> Result<Option<Reply>> {
    // A batch above the hard cap is never admitted, even in a full window.
    if input.operation == "ingest"
        && input
            .body
            .as_ref()
            .and_then(|b| b["events"].as_array())
            .is_some_and(|rows| rows.len() > crate::events::MAX_BATCH)
    {
        return Ok(Some(problem(413, "request-too-large", "Too many events")));
    }
    let throttle = runtime.flags().get("throttle") == Some(&true);
    if !throttle && !runtime.read(|s| Ok(!s.http_outcomes.is_empty()))? {
        return Ok(None);
    }
    runtime.transaction_if(|s| {
        if revoked(s, hash) {
            return Ok((Some(super::unauthorized()), false));
        }
        let denied = match s.http_outcomes.pop_front() {
            Some(Outcome::Timeout) => {
                return Ok((
                    Some(problem(408, "request-timeout", "Request timed out")),
                    true,
                ));
            }
            Some(Outcome::Rejection) => true,
            _ => throttle && throttled(s, input),
        };
        Ok((
            denied.then(|| problem(429, "too-many-requests", "Rate limit exceeded")),
            true,
        ))
    })
}

// Local fixed UTC windows. Each specialized bucket is independent. Count
// attempted calls, including retries, outside rollback-only domain transactions.
fn throttled(s: &mut State, input: &Input) -> bool {
    let (bucket, limits) = match input.operation {
        "fetch-subscription-usage"
        | "fetch-subscription-costs"
        | "fetch-customer-costs"
        | "fetch-customer-costs-external-id"
        | "preview-grouped-costs"
        | "evaluate-price" => ("analytics", [10, 5, 1]),
        "fetch-customer-credits" | "fetch-customer-credits-external-id" => ("ledger", [10, 5, 1]),
        "ingest" => {
            let rows = input
                .body
                .as_ref()
                .and_then(|b| b["events"].as_array())
                .map_or(0, Vec::len);
            return charge_events(s, input.fixture, input.flags, rows, false) != rows;
        }
        "search-events" | "evaluate-preview-events" => ("read", [100, 50, 10]),
        _ if input.method == Method::GET => ("read", [100, 50, 10]),
        _ => ("write", [50, 5, 1]),
    };
    let limit = if input.flags.get("trial") == Some(&true) {
        limits[2]
    } else if input.fixture["mode"] == "live" {
        limits[0]
    } else {
        limits[1]
    };
    charge(s, bucket, 1, limit, 1, false) == 0
}

// Files can resume at the next UTC boundary. HTTP batches are indivisible.
pub(crate) fn charge_file(s: &mut State, runtime: &Runtime, rows: usize) -> usize {
    if runtime.flags().get("throttle") == Some(&true) {
        charge_events(s, runtime.fixture(), runtime.flags(), rows, true)
    } else {
        rows
    }
}

fn charge_events(
    s: &mut State,
    fixture: &crate::fixture::Fixture,
    flags: &std::collections::BTreeMap<String, bool>,
    rows: usize,
    partial: bool,
) -> usize {
    let limit = if flags.get("trial") == Some(&true) {
        100
    } else if fixture["mode"] == "live" {
        200_000
    } else {
        2_000
    };
    charge(s, "ingest", 60, limit, rows, partial)
}

fn charge(s: &mut State, bucket: &str, span: i64, limit: u64, cost: usize, partial: bool) -> usize {
    let start = s.now().timestamp().div_euclid(span);
    let entry = s
        .resources
        .entry(format!("http.quota.{bucket}"))
        .or_default();
    let prior = if entry["window"] == start {
        entry["count"].as_u64().unwrap_or_default()
    } else {
        0
    };
    let admitted = cost.min(limit.saturating_sub(prior) as usize);
    if admitted != cost && !partial {
        return 0;
    }
    *entry = json!({"window":start,"count":prior + admitted as u64});
    admitted
}

pub(super) fn fingerprint(input: &Input) -> Result<String> {
    let mut headers = Vec::new();
    for name in input.headers.keys() {
        let n = name.as_str();
        if n.starts_with("orb-")
            || matches!(
                n,
                "include-changed-resources" | "create-pending-subscription-change" | "dry-run"
            )
        {
            for value in input.headers.get_all(name) {
                headers.push((n, value.as_bytes()));
            }
        }
    }
    headers.sort();
    // serde_json maps use sorted keys. Keep array order, explicit nulls, and
    // distinguish an absent body from a literal JSON null.
    Ok(sha256(&serde_json::to_vec(&(
        input.method.as_str(),
        input.path,
        input.sorted_pairs(),
        headers,
        input.body.is_some(),
        &input.body,
    ))?))
}

#[derive(Deserialize, Serialize)]
struct Record {
    completed: Instant,
    digest: String,
    reply: Reply,
}

pub(super) fn replay(state: &State, key: &str, digest: &str) -> Result<Option<Reply>> {
    let Some(value) = state.replay.get(key) else {
        return Ok(None);
    };
    let record: Record = serde_json::from_value(value.clone())?;
    if state.now() - record.completed >= TimeDelta::hours(48) {
        return Ok(None);
    }
    if digest != record.digest {
        return Ok(Some(conflict()));
    }
    Ok(Some(record.reply.header("idempotent-replayed", "true")))
}

pub(super) fn remember(state: &mut State, key: &str, digest: String, reply: &Reply) -> Result<()> {
    let now = state.now();
    state.replay.retain(|k, v| {
        !k.starts_with("http.")
            || serde_json::from_value::<Instant>(v["completed"].clone())
                .is_ok_and(|at| now - at < TimeDelta::hours(48))
    });
    let record = Record {
        completed: now,
        digest,
        reply: reply.clone(),
    };
    state
        .replay
        .insert(key.to_owned(), serde_json::to_value(record)?);
    Ok(())
}

pub(super) fn conflict() -> Reply {
    problem(409, "resource-conflict", "Request key already in use")
}
