//! Immutable usage reports in the runtime's run/account/mode SQLite snapshot.
//! Event keys outlive HTTP replay records. Keep the submitted body intact so
//! later alias assignment, corrections and rating never rewrite history.
mod backfills;
mod corrections;
mod filter;
mod projection;

pub(crate) use backfills::transition;
pub use projection::{effective, version};
pub(crate) use projection::{for_stage, has_reports, history, meter, pending_invoice};

use crate::{
    customers,
    http::{Input, Reply, Routes, json, problem, validation},
    runtime::{Cause, Instant, JobKind, StageInput, State},
};
use anyhow::{Context, Result};
use chrono::{DateTime, Datelike, TimeDelta};
use hyper::Method;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const MAX_BATCH: usize = 500;
const ORIGINAL: &str = "events.original.";
const SEQUENCE: &str = "events.sequence";

pub fn register(routes: &mut Routes) -> Result<()> {
    routes.add(Method::POST, "/ingest", ingest)?;
    routes.add(Method::POST, "/events/search", search)?;
    routes.add(Method::GET, "/events/volume", volume)?;
    routes.add(Method::PUT, "/events/{event_id}", corrections::correct)?;
    routes.add(
        Method::PUT,
        "/events/{event_id}/deprecate",
        corrections::correct,
    )?;
    backfills::register(routes)
}

type Failures<'a> = BTreeMap<&'a str, BTreeSet<&'static str>>;

fn invalid(failures: Failures) -> Reply {
    let mut reply = validation("events");
    reply.body["validation_failed"] = Value::Array(
        failures
            .into_iter()
            .map(|(key, errors)| json!({"idempotency_key":key,"validation_errors":errors}))
            .collect(),
    );
    reply
}

// The shared request validator runs before the handler. Keep identifiable
// failures in its response without reflecting customer or property values.
pub(crate) fn schema_errors(body: &Value, paths: impl Iterator<Item = String>) -> Option<Reply> {
    let mut failures = Failures::new();
    let mut rejected = false;
    for path in paths {
        rejected = true;
        if let Some(index) = path
            .strip_prefix("/ingest-body/events/")
            .and_then(|p| p.split('/').next()?.parse::<usize>().ok())
            && let Some(key) = body["events"][index]["idempotency_key"].as_str()
        {
            failures
                .entry(key)
                .or_default()
                .insert("Invalid event shape");
        }
    }
    rejected.then(|| invalid(failures))
}

// Compare decimal magnitudes without converting to f64. The first integer
// below i64::MIN rounds to the same float as the valid endpoint.
pub(crate) fn scalar(value: &Value) -> bool {
    let Value::Number(number) = value else {
        return value.is_boolean() || value.is_string();
    };
    if number.is_i64() {
        return true;
    }
    let raw = number.as_str();
    let limit = if raw.starts_with('-') {
        "9223372036854775808"
    } else {
        "9223372036854775807"
    };
    let unsigned = raw.trim_start_matches('-');
    let (mantissa, exponent) = unsigned.split_once(['e', 'E']).unwrap_or((unsigned, "0"));
    let digits = mantissa.replace('.', "");
    let significant = digits.trim_start_matches('0');
    if significant.is_empty() {
        return true;
    }
    let Ok(exponent) = exponent.parse::<i64>() else {
        return exponent.starts_with('-');
    };
    let fraction = mantissa.split_once('.').map_or(0, |(_, f)| f.len());
    let places = exponent.saturating_add(significant.len() as i64 - fraction as i64);
    match places.cmp(&(limit.len() as i64)) {
        std::cmp::Ordering::Less => true,
        std::cmp::Ordering::Greater => false,
        std::cmp::Ordering::Equal => significant.trim_end_matches('0') <= limit,
    }
}

pub(crate) fn occurrence(row: &Value) -> Option<Instant> {
    let text = row["timestamp"].as_str()?;
    if !text.ends_with('Z') && !text.ends_with("+00:00") {
        return None;
    }
    instant(text)
}

pub(crate) fn instant(text: &str) -> Option<Instant> {
    // Chrono truncates sub-nanosecond digits. Never silently move a report
    // or a search boundary onto the other side of a cutoff.
    if let Some((_, tail)) = text.split_once('.')
        && tail
            .bytes()
            .take_while(u8::is_ascii_digit)
            .skip(9)
            .any(|b| b != b'0')
    {
        return None;
    }
    let time = DateTime::parse_from_rfc3339(text).ok()?;
    (time.timestamp_subsec_nanos() < 1_000_000_000).then(|| time.to_utc())
}

/// Resolve against current active identities, including customers created
/// after arrival. Callers must still apply subscription and price eligibility.
pub fn customer(state: &State, row: &Value) -> Option<Value> {
    customers::resolve(
        state,
        row["customer_id"].as_str(),
        row["external_customer_id"].as_str(),
    )
}

fn constraint(detail: &str) -> Reply {
    problem(400, "constraint-violation", detail)
}

fn grace(input: &Input) -> TimeDelta {
    TimeDelta::seconds(
        input
            .grace_seconds
            .get("reports")
            .copied()
            .unwrap_or(43200)
            .into(),
    )
}

fn ingest(input: &Input, state: &mut State) -> Result<Reply> {
    let events = input.body.as_ref().unwrap()["events"].as_array().unwrap();
    let target = if let Some(id) = input.param("backfill_id") {
        let Some(record) = backfills::get(state, id) else {
            return Ok(backfills::missing());
        };
        if !backfills::open(record, state.now()) {
            return Ok(constraint("Backfill is closed"));
        }
        Some(record["doc"].clone())
    } else {
        None
    };
    let source = target.as_ref().map_or(Source::Http, Source::Backfill);
    batch(state, events, grace(input), source)
}

/// Accept a schema-checked HTTP batch inside the caller's transaction. The transport
/// applies the batch cap and charges attempted rows before deduplication.
pub fn accept(state: &mut State, events: &[Value], grace_seconds: u32) -> Result<Reply> {
    batch(
        state,
        events,
        TimeDelta::seconds(grace_seconds.into()),
        Source::Http,
    )
}

pub(crate) enum Source<'a> {
    Http,
    S3(&'a str),
    Backfill(&'a Value),
}

pub(crate) fn sequence(state: &State) -> u64 {
    state
        .resources
        .get(SEQUENCE)
        .and_then(Value::as_u64)
        .unwrap_or_default()
}

pub(crate) fn batch(
    state: &mut State,
    events: &[Value],
    grace: TimeDelta,
    source: Source<'_>,
) -> Result<Reply> {
    let (target, cause) = match source {
        Source::Backfill(doc) => (Some(doc), Cause::Http),
        Source::Http => (None, Cause::Http),
        Source::S3(_) => (None, Cause::S3),
    };
    let backfill = target.map(|doc| doc["id"].as_str().unwrap());
    let now = state.now();
    let mut failures = Failures::new();
    let mut seen = BTreeMap::new();
    let mut pending = Vec::new();
    for row in events {
        let key = row["idempotency_key"]
            .as_str()
            .context("Missing event key")?;
        if let Some(previous) = seen.insert(key, row) {
            if previous != row {
                failures
                    .entry(key)
                    .or_default()
                    .insert("Conflicting event bodies");
            }
            continue;
        }
        let mut errors = BTreeSet::new();
        match (
            row["customer_id"].as_str(),
            row["external_customer_id"].as_str(),
        ) {
            (Some(_), None) if customer(state, row).is_some() => (),
            (None, Some(alias)) if !alias.is_empty() => (),
            _ => {
                errors.insert("Expected one active customer ID or external ID");
            }
        }
        if !row["properties"]
            .as_object()
            .is_some_and(|p| p.values().all(scalar))
        {
            errors.insert("Invalid properties");
        }
        if !occurrence(row).is_some_and(|at| {
            if let Some(doc) = target {
                backfills::contains(doc, state, row, at)
            } else {
                (-TimeDelta::minutes(5)..=grace).contains(&(now - at))
            }
        }) {
            errors.insert("Invalid or out-of-window UTC timestamp");
        }
        let slot = if let Some(id) = backfill {
            format!("events.staged.{id}.{key}")
        } else {
            format!("{ORIGINAL}{key}")
        };
        if state
            .resources
            .get(&slot)
            .is_some_and(|report| corrections::deprecated(state, report))
        {
            errors.insert("Event ID has been deprecated");
        }
        if !errors.is_empty() {
            failures.insert(key, errors);
        }
        if !state.resources.contains_key(&slot) {
            pending.push((slot, row));
        }
    }
    if events.is_empty() || !failures.is_empty() {
        return Ok(invalid(failures));
    }
    let mut sequence = sequence(state);
    let added = pending.len();
    // Reserve capacity after validating the whole batch. A duplicate needs
    // no new work, even while the metering queue is saturated.
    let queued = added > 0 && backfill.is_none() && state.is_queued();
    if queued && !state.can_meter(added) {
        return Ok(problem(429, "too-many-requests", "Metering queue full"));
    }
    let revision = sequence
        .checked_add(added as u64)
        .context("Event sequence exhausted")?;
    state.observe_acceptance(cause, added, events.len() - added, backfill);
    if backfill.is_none()
        && (state.webhooks.selected("ingestion.unmatched_customer_ids")
            || state.webhooks.selected("event.unmatched_event"))
    {
        crate::alerts::producers::unmatched(state, &pending)?;
    }
    for (slot, row) in pending {
        sequence += 1;
        let mut report = json!({"body":row,"received_at":now,"sequence":sequence});
        if let Some(id) = backfill {
            report["backfill_id"] = json!(id);
        } else if queued {
            report["input_revision"] = json!(revision);
        }
        state.resources.insert(slot, report);
    }
    state.resources.insert(SEQUENCE.into(), json!(sequence));
    if let Some(id) = backfill {
        backfills::count(state, id, added);
    } else if queued {
        let correlation = match source {
            Source::S3(version) => version.to_owned(),
            _ => state.allocate("usage")?,
        };
        state.schedule_with_input(
            now,
            0,
            &correlation,
            None,
            JobKind::Metering { rows: added },
            StageInput {
                cause,
                input_revision: revision,
            },
        )?;
    } else if added > 0 {
        projection::invalidate(state)?;
    }
    Ok(json(200, json!({"validation_failed":[]})))
}

/// Original reports with their receipt time and insertion sequence.
pub fn originals(state: &State) -> impl Iterator<Item = &Value> {
    state
        .resources
        .iter()
        .filter(|(k, _)| k.starts_with(ORIGINAL))
        .map(|(_, v)| v)
}

pub(crate) fn bounds(
    start: Option<&str>,
    end: Option<&str>,
    now: Instant,
) -> Option<(Instant, Instant)> {
    let start = match start {
        Some(text) => instant(text)?,
        None => now.checked_sub_signed(TimeDelta::weeks(1))?,
    };
    let end = match end {
        Some(text) => instant(text)?,
        None => now,
    };
    (start <= end).then_some((start, end))
}

fn search(input: &Input, state: &mut State) -> Result<Reply> {
    let body = input.body.as_ref().unwrap();
    let Some((start, end)) = bounds(
        body["timeframe_start"].as_str(),
        body["timeframe_end"].as_str(),
        state.now(),
    ) else {
        return Ok(validation("timeframe"));
    };
    let mut data = Vec::new();
    let mut by_id = BTreeMap::<_, Vec<_>>::new();
    for event in projection::history(state)? {
        let row = &event.report["body"];
        if !event.amended && (start..end).contains(&event.at) {
            by_id
                .entry(row["idempotency_key"].as_str().unwrap())
                .or_default()
                .push(event);
        }
    }
    for id in body["event_ids"].as_array().unwrap() {
        for event in by_id.remove(id.as_str().unwrap()).unwrap_or_default() {
            let row = &event.report["body"];
            data.push(json!({
                "id":id, "customer_id":row["customer_id"], "external_customer_id":row["external_customer_id"],
                "timestamp":row["timestamp"], "properties":row["properties"],
                "event_name":row["event_name"], "deprecated":event.ignored
            }));
        }
    }
    Ok(json(200, json!({"data":data})))
}

fn volume(input: &Input, state: &mut State) -> Result<Reply> {
    let Some((start, end)) = bounds(
        input.param("timeframe_start"),
        input.param("timeframe_end"),
        state.now(),
    ) else {
        return Ok(validation("timeframe"));
    };
    let (limit, after) = match input.page_window() {
        Ok(window) => window,
        Err(reply) => return Ok(reply),
    };
    // Seek by hour. A wide range with no events costs at most one page of
    // empty buckets. An aligned exclusive end never adds another hour.
    let first = start.timestamp().div_euclid(3600);
    let mut stop = end.timestamp().div_euclid(3600);
    if end.timestamp().rem_euclid(3600) != 0 || end.timestamp_subsec_nanos() > 0 {
        stop += 1;
    }
    if start == end {
        stop = first;
    }
    // Both endpoints of every bucket must fit the four-digit RFC 3339
    // year, even when an offset or rounding crosses a year before paging.
    if first < stop
        && [first, stop].into_iter().any(|hour| {
            !Instant::from_timestamp_secs(hour * 3600)
                .is_some_and(|at| (0..=9999).contains(&at.year()))
        })
    {
        return Ok(validation("timeframe"));
    }
    if let Some((at, _)) = after {
        stop = stop.min(at.timestamp().div_euclid(3600));
    }
    let bottom = first.max(stop - limit as i64);
    let mut counts = BTreeMap::<i64, u64>::new();
    for report in projection::published(state) {
        let time = occurrence(&report["body"]).context("Invalid stored event time")?;
        let hour = time.timestamp().div_euclid(3600);
        if (bottom..stop).contains(&hour) {
            *counts.entry(hour).or_default() += 1;
        }
    }
    let mut data = Vec::new();
    let mut next = None;
    for hour in (bottom..stop).rev() {
        let at = Instant::from_timestamp_secs(hour * 3600).context("Invalid volume hour")?;
        let until = at + TimeDelta::hours(1);
        data.push(json!({"timeframe_start":at,"timeframe_end":until,
            "count":counts.get(&hour).copied().unwrap_or(0)}));
        if hour == bottom && bottom > first {
            next = Some(input.token(&(at, String::new()))?);
        }
    }
    Ok(json(
        200,
        json!({"data":data,"pagination_metadata":{"has_more":next.is_some(),"next_cursor":next}}),
    ))
}
