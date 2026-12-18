//! Persist a price evaluation, never a speculative ledger book. The posting
//! transaction re-resolves attribution, calendars and terms before reuse.
use crate::{
    events,
    fixture::sha256,
    licenses::{self, Charge},
    runtime::{Runtime, Stage, State},
    subscriptions::{self, Subscription},
};
use anyhow::{Context, Result};
use chrono::TimeDelta;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn key(revision: u64) -> String {
    format!("billing.rated.{revision}")
}

fn inputs(state: &State, sub: &Subscription, stage: Stage) -> Result<String> {
    let timeline = sub.usage(state.now())?;
    let mut matched = Vec::new();
    for report in events::for_stage(state, stage)? {
        let Some(customer) = events::customer(state, report) else {
            continue;
        };
        let owner = customer["id"].as_str().context("customer")?;
        let at = events::occurrence(report).context("event timestamp")?;
        if at <= state.now() && timeline.eligible(owner, at).next().is_some() {
            matched.push((owner.to_owned(), report));
        }
    }
    let definitions: BTreeMap<_, _> = timeline
        .prices
        .iter()
        .filter_map(|p| p.price["billable_metric"]["id"].as_str())
        .map(|id| (id, state.resources.get(&format!("metric.{id}"))))
        .collect();
    // Providers are immutable within the fixture fingerprint. A virtual time
    // change alone is harmless unless it admits a future report or seat.
    Ok(sha256(&serde_json::to_vec(&(
        sub,
        definitions,
        matched,
        state
            .resources
            .get(&format!("customer.row.{}", timeline.owner)),
        state
            .resources
            .get(&format!("licenses.subscription.{}", sub.id)),
        state.resources.get("catalog"),
    ))?))
}

pub(crate) fn calculate(state: &State, runtime: &Runtime) -> Result<Value> {
    let mut definitions = runtime
        .providers()
        .get("metrics")
        .map_or(Value::Null, |v| v["definitions"].clone());
    if definitions.get("metric_synthetic").is_none() {
        definitions["metric_synthetic"] =
            json!({"id":"metric_synthetic","sql":"SELECT COUNT(*) FROM events"});
    }
    let end = state
        .now()
        .checked_add_signed(TimeDelta::nanoseconds(1))
        .context("clock")?;
    let mut rated = json!({});
    for sid in state
        .resources
        .keys()
        .filter_map(|k| k.strip_prefix(subscriptions::PREFIX))
    {
        let Some(sub) = subscriptions::load(state, sid)? else {
            continue;
        };
        if sub.start() >= end
            || !sub
                .intervals
                .iter()
                .any(|p| p.price["price_type"] == "usage_price")
        {
            continue;
        }
        let charges = licenses::through(state, &sub, &definitions, end, Stage::Rating)?;
        rated[sid] = json!({"inputs": inputs(state, &sub, Stage::Rating)?, "charges":charges});
    }
    Ok(rated)
}

pub(crate) fn install(state: &mut State, revision: u64, rated: Value) {
    state.resources.insert(key(revision), rated);
}

pub(crate) fn prepared(state: &State, sub: &Subscription) -> Result<Option<Vec<Charge>>> {
    if state.is_queued()
        && let Some(data) = state
            .resources
            .get(&key(state.billing_revision(Stage::Ledger)))
        && let Some(rated) = data.get(&sub.id)
        && rated["inputs"] == inputs(state, sub, Stage::Ledger)?
    {
        return Ok(Some(serde_json::from_value(rated["charges"].clone())?));
    }
    Ok(None)
}

pub(crate) fn consumed(state: &mut State, revision: u64) {
    state.resources.remove(&key(revision));
}
