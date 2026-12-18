//! Rebuild small fixture windows from immutable reports. A replacement masks
//! ordinary reports (including late arrivals) and earlier backfill layers.
//! Reverting drops exactly one layer, even when completed ranges overlap.
use super::{backfills, corrections, filter::Filter, occurrence, originals};
use crate::runtime::{Instant, State};
use anyhow::{Context, Result};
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

/// Effective ingestion-shaped bodies in arrival order. Customer, service
/// window and price attribution still belong to the caller.
pub fn effective(state: &State) -> Result<Vec<&Value>> {
    Ok(history(state)?
        .into_iter()
        .filter(|e| !e.ignored)
        .map(|e| e.body)
        .collect())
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
    let mut masks = Vec::new();
    for record in backfills::records(state) {
        let doc = &record["doc"];
        if doc["replace_existing_events"] == true
            && matches!(doc["status"].as_str(), Some("reflected" | "pending_revert"))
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
        let reverted = source.is_some_and(|r| r["doc"]["status"] == "reverted");
        let revisions = corrections::revisions(state, report);
        let amendment = revisions.iter().rev().find_map(|r| r.get("body"));
        let body = amendment.unwrap_or(&report["body"]);
        let at = occurrence(body).context("Invalid stored event time")?;
        let ignored = reverted
            || corrections::deprecated(state, report)
            || masks.iter().any(|(version, doc, filter)| {
                *version > layer
                    && backfills::contains(doc, state, body, at)
                    && filter.as_ref().is_none_or(|f| f.matches(state, body))
            });
        events.push(Event {
            report,
            at,
            amended: amendment.is_some(),
            revision: revisions.len(),
            ignored,
            body,
            reverted,
        });
    }
    events.sort_unstable_by_key(|e| e.report["sequence"].as_u64());
    Ok(events)
}
