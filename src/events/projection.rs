//! Rebuild small fixture windows from immutable reports. A replacement masks
//! ordinary reports (including late arrivals) and earlier backfill layers.
//! Reverting drops exactly one layer, even when completed ranges overlap.
use super::{backfills, corrections, filter::Filter, occurrence, originals};
use crate::runtime::{Instant, Stage, State};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};

const VERSION: &str = "events.version";

/// Include this scope-local revision in dependent usage, cost and draft reads.
pub fn version(state: &State) -> u64 {
    state
        .resources
        .get(VERSION)
        .and_then(Value::as_u64)
        .unwrap_or_default()
}

pub(super) fn invalidate(state: &mut State) -> Result<u64> {
    let next = version(state)
        .checked_add(1)
        .context("Usage revision overflow")?;
    state.resources.insert(VERSION.into(), json!(next));
    Ok(next)
}

// A later batch can finish first after a delay change or a failed attempt.
// Publish only this batch. A high-water mark would also expose every gap.
fn publication(input_revision: u64) -> String {
    format!("events.metered.{input_revision}")
}

pub(crate) fn meter(state: &mut State, input_revision: u64) -> Result<()> {
    let key = publication(input_revision);
    ensure!(!state.resources.contains_key(&key), "Batch already metered");
    let version = invalidate(state)?;
    state.resources.insert(key, json!(version));
    Ok(())
}

pub(super) fn visible(state: &State, report: &Value) -> bool {
    // Inline originals and reflected backfills have no metering dependency.
    report["input_revision"]
        .as_u64()
        .is_none_or(|revision| state.resources.contains_key(&publication(revision)))
}

/// Effective ingestion-shaped bodies in arrival order. Customer, service
/// window and price attribution still belong to the caller.
pub fn effective(state: &State) -> Result<Vec<&Value>> {
    for_stage(state, Stage::Metering)
}

pub(crate) fn for_stage(state: &State, stage: Stage) -> Result<Vec<&Value>> {
    Ok(history_at(state, stage)?
        .into_iter()
        .filter(|e| !e.ignored && visible(state, e.report))
        .map(|e| e.body)
        .collect())
}

pub(crate) fn has_reports(state: &State) -> bool {
    published(state).next().is_some()
}

/// Accepted rows still in flight, plus differences between published usage
/// and the last invoice calculation (including removals and reversals).
pub(crate) fn pending_invoice(state: &State) -> Result<Vec<&Value>> {
    let mut pending = Vec::new();
    for (current, invoiced) in history(state)?
        .into_iter()
        .zip(history_at(state, Stage::Invoice)?)
    {
        if !visible(state, current.report)
            || current.ignored != invoiced.ignored
            || current.revision != invoiced.revision
        {
            pending.push(current.body);
        }
    }
    Ok(pending)
}

/// Volume measures accepted reports, even after archival or reversal. An
/// early cancellation has never been reflected and adds no volume.
pub(super) fn published(state: &State) -> impl Iterator<Item = &Value> {
    originals(state).chain(state.resources.iter().filter_map(|(k, r)| {
        if !k.starts_with("events.staged.") {
            return None;
        }
        let record = backfills::get(state, r["backfill_id"].as_str()?)?;
        record["version"].is_u64().then_some(r)
    }))
}

pub(crate) struct Event<'a> {
    pub report: &'a Value,
    pub at: Instant,
    pub amended: bool,
    pub revision: usize,
    pub ignored: bool,
    pub body: &'a Value,
    pub reverted: bool,
}

pub(crate) fn history(state: &State) -> Result<Vec<Event<'_>>> {
    history_at(state, Stage::Metering)
}

// If the original or a previous amendment is still waiting, do not post a
// known-stale debit (and possibly alert) while its replacement is in flight.
// Pin each consumer to its last committed correction index until it receives
// this amendment. The other rows in the original batch remain independent.
pub(super) fn before_correction(state: &State, report: &Value) -> Result<Value> {
    let mut before = json!({});
    for stage in [Stage::Rating, Stage::Ledger, Stage::Invoice, Stage::Alert] {
        let prior = history_at(state, stage)?
            .into_iter()
            .find(|e| e.report["sequence"] == report["sequence"])
            .context("previous report")?;
        if prior.ignored || prior.revision < corrections::revisions(state, report).len() {
            before[stage.name()] = json!((!prior.ignored).then_some(prior.revision));
        }
    }
    Ok(before)
}

fn history_at(state: &State, stage: Stage) -> Result<Vec<Event<'_>>> {
    let applied = |version: &Value| version.as_u64().is_none_or(|v| state.published(stage, v));
    let reverted = |record: &Value| {
        record["doc"]["status"] == "reverted" && applied(&record["reverted_version"])
    };
    let mut masks = Vec::new();
    for record in backfills::records(state) {
        let doc = &record["doc"];
        if doc["replace_existing_events"] == true
            && record["version"].is_u64()
            && applied(&record["version"])
            && !reverted(record)
        {
            let filter = doc["deprecation_filter"]
                .as_str()
                .map(|sql| Filter::parse(sql).context("Invalid stored filter"))
                .transpose()?;
            masks.push((record["version"].as_u64().unwrap(), doc, filter));
        }
    }
    let mut events = Vec::new();
    for report in published(state) {
        let source = report["backfill_id"]
            .as_str()
            .and_then(|id| backfills::get(state, id));
        let layer = source.map_or(0, |r| r["version"].as_u64().unwrap());
        let reverted = source.is_some_and(reverted);
        let batch = report["input_revision"]
            .as_u64()
            .and_then(|n| state.resources.get(&publication(n)));
        let revisions = corrections::revisions(state, report);
        let held = revisions
            .last()
            .filter(|r| !applied(&r["version"]))
            .and_then(|r| r["before"].get(stage.name()));
        let revisions = held
            .and_then(Value::as_u64)
            .map_or(revisions, |len| &revisions[..len as usize]);
        let latest = revisions
            .iter()
            .enumerate()
            .rev()
            .find(|(_, r)| applied(&r["version"]));
        let amendment = revisions
            .iter()
            .rev()
            .filter(|r| applied(&r["version"]))
            .find_map(|r| r.get("body"));
        let body = amendment.unwrap_or(&report["body"]);
        let at = occurrence(body).context("Invalid stored event time")?;
        let ignored = reverted
            || held.is_some_and(Value::is_null)
            || batch.is_some_and(|v| !applied(v))
            || source.is_some_and(|r| !applied(&r["version"]))
            || latest.is_some_and(|(_, r)| r["operation"] == "deprecate-event")
            || masks.iter().any(|(version, doc, filter)| {
                *version > layer
                    && backfills::contains(doc, state, body, at)
                    && filter.as_ref().is_none_or(|f| f.matches(state, body))
            });
        events.push(Event {
            report,
            at,
            amended: amendment.is_some(),
            revision: latest.map_or(0, |(i, _)| i + 1),
            ignored,
            body,
            reverted,
        });
    }
    events.sort_unstable_by_key(|e| e.report["sequence"].as_u64());
    Ok(events)
}
