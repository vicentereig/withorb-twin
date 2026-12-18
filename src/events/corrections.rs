//! Append-only per-report audit trail. The sequence identifies a specific
//! report independently of repeated event keys across backfills.
use super::{constraint, customer, grace, instant, occurrence, projection, scalar};
use crate::{
    http::{Input, Reply, json, problem, validation},
    runtime::{Instant, State},
    subscriptions,
};
use anyhow::Result;
use chrono::TimeDelta;
use serde_json::{Value, json};
use std::collections::BTreeSet;

const PREFIX: &str = "events.corrections.";

fn slot(report: &Value) -> String {
    format!("{PREFIX}{}", report["sequence"])
}

pub(super) fn revisions<'a>(state: &'a State, report: &Value) -> &'a [Value] {
    state
        .resources
        .get(&slot(report))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

pub(super) fn deprecated(state: &State, report: &Value) -> bool {
    revisions(state, report)
        .last()
        .is_some_and(|r| r["operation"] == "deprecate-event")
}

fn available(state: &State, owner: &Value, operation: &str, id: &str) -> bool {
    let recent: BTreeSet<_> = state
        .resources
        .iter()
        .filter(|(k, _)| k.starts_with(PREFIX))
        .flat_map(|(_, v)| v.as_array().unwrap())
        .filter(|r| {
            r["customer_id"] == *owner
                && r["operation"] == operation
                && state.now() - instant(r["at"].as_str().unwrap()).unwrap() < TimeDelta::days(100)
        })
        .map(|r| r["event_id"].as_str().unwrap())
        .collect();
    recent.len() < 100 || recent.contains(id)
}

fn date(doc: &Value, key: &str) -> Option<Instant> {
    instant(doc[key].as_str()?)
}

// Ask the terms calendar for the period at occurrence and the current
// period. Adjacent boundaries survive short months and timezone changes.
// Linked document fixtures carry explicit bounds instead of assignments.
fn eligible(state: &State, owner: &Value, at: Instant, grace: TimeDelta) -> Result<bool> {
    let now = state.now();
    let mut found = false;
    for (key, sub) in &state.resources {
        let Some(id) = key.strip_prefix(subscriptions::PREFIX) else {
            continue;
        };
        if sub["customer"]["id"] != *owner {
            continue;
        }
        let matches = if let Some(terms) = subscriptions::load(state, id)? {
            let Some((start, end)) = terms.current_period(now)? else {
                continue;
            };
            (start..end).contains(&at)
                || (at < start
                    && now - start < grace
                    && terms
                        .current_period(at)?
                        .is_some_and(|(_, prior_end)| prior_end == start))
        } else {
            if sub["status"] != "active"
                || date(sub, "start_date").is_some_and(|start| at < start)
                || date(sub, "end_date").is_some_and(|end| now >= end || at >= end)
            {
                continue;
            }
            let (Some(start), Some(end)) = (
                date(sub, "current_billing_period_start_date"),
                date(sub, "current_billing_period_end_date"),
            ) else {
                continue;
            };
            (start..end).contains(&now)
                && ((start..end).contains(&at)
                    || (now - start < grace
                        && date(sub, "previous_billing_period_start_date")
                            .is_some_and(|prior| (prior..start).contains(&at))))
        };
        if matches && found {
            return Ok(false);
        }
        found |= matches;
    }
    Ok(found)
}

fn invoiced(state: &State, owner: &Value, at: Instant) -> bool {
    state.resources.iter().any(|(k, invoice)| {
        k.starts_with("customer.invoice.")
            && invoice["customer"]["id"] == *owner
            && (!invoice["issued_at"].is_null()
                || matches!(
                    invoice["status"].as_str(),
                    Some("issued" | "synced" | "paid")
                ))
            && date(invoice, "service_period_start")
                .zip(date(invoice, "service_period_end"))
                .is_some_and(|(start, end)| (start..end).contains(&at))
    })
}

pub(super) fn correct(input: &Input, state: &mut State) -> Result<Reply> {
    let id = &input.params["event_id"];
    let mut matches = projection::history(state)?
        .into_iter()
        .filter(|event| !event.reverted && event.report["body"]["idempotency_key"] == *id);
    let Some(event) = matches.next() else {
        return Ok(problem(404, "resource-not-found", "Unknown event"));
    };
    if matches.next().is_some() {
        return Ok(constraint("Ambiguous event ID"));
    }
    let Some(c) = customer(state, &event.report["body"]) else {
        return Ok(constraint("Event customer must exist"));
    };
    let owner = &c["id"];
    let deprecate = input.operation == "deprecate-event";
    let success = if deprecate {
        json(200, json!({"deprecated":id}))
    } else {
        json(200, json!({"amended":id}))
    };
    if deprecated(state, event.report) {
        return Ok(if deprecate {
            success
        } else {
            constraint("Event is deprecated")
        });
    }
    let mut change =
        json!({"operation":input.operation,"at":state.now(),"customer_id":owner,"event_id":id});
    let mut unchanged = false;
    if deprecate {
        if invoiced(state, owner, event.at) {
            return Ok(constraint("Already invoiced"));
        }
    } else {
        let body = input.body.as_ref().unwrap();
        if body["event_name"] == "" || !body["properties"].as_object().unwrap().values().all(scalar)
        {
            return Ok(validation("event"));
        }
        if occurrence(body) != Some(event.at)
            || !customer(state, body).is_some_and(|new| new["id"] == *owner)
        {
            return Ok(constraint("Event customer and timestamp cannot change"));
        }
        unchanged = body["event_name"] == event.body["event_name"]
            && body["properties"] == event.body["properties"];
        if event.amended && unchanged {
            return Ok(success);
        }
        change["body"] = body.clone();
        change["body"]["idempotency_key"] = json!(id);
    }
    if event.ignored {
        return Ok(constraint("Event is archived"));
    }
    if !eligible(state, owner, event.at, grace(input))? {
        return Ok(constraint("Expected one eligible subscription period"));
    }
    if unchanged {
        return Ok(success);
    }
    if !available(state, owner, input.operation, id) {
        return Ok(constraint("Customer correction quota exhausted"));
    }
    let key = slot(event.report);
    // A waiting report's first publication will include the correction.
    let visible = projection::visible(state, event.report);
    if visible {
        if state.is_queued() {
            change["before"] = projection::before_correction(state, event.report)?;
        }
        let revision = projection::invalidate(state)?;
        if state.is_queued() {
            change["version"] = json!(revision);
        }
    }
    state
        .resources
        .entry(key)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .unwrap()
        .push(change);
    Ok(success)
}
