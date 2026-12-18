//! Intake, overlap guards and durable state transitions. Only the terminal
//! transaction makes a staged set (or its reversal) visible to usage reads.
use super::{constraint, customer, filter::Filter, grace, instant, projection};
use crate::{
    http::{Input, Reply, Routes, json, problem, validation},
    runtime::{Instant, JobKind, State},
    webhooks,
};
use anyhow::Result;
use chrono::{Datelike, TimeDelta};
use hyper::Method;
use serde_json::{Value, json};

const PREFIX: &str = "events.backfill.";

pub(super) fn register(routes: &mut Routes) -> Result<()> {
    routes.add(Method::GET, "/events/backfills", list)?;
    routes.add(Method::POST, "/events/backfills", create)?;
    routes.add(Method::GET, "/events/backfills/{backfill_id}", fetch)?;
    routes.add(
        Method::POST,
        "/events/backfills/{backfill_id}/close",
        change,
    )?;
    routes.add(
        Method::POST,
        "/events/backfills/{backfill_id}/revert",
        change,
    )
}

pub(super) fn missing() -> Reply {
    problem(404, "resource-not-found", "Unknown backfill")
}

pub(super) fn get<'a>(state: &'a State, id: &str) -> Option<&'a Value> {
    state.resources.get(&format!("{PREFIX}{id}"))
}

pub(super) fn records(state: &State) -> impl Iterator<Item = &Value> {
    state
        .resources
        .iter()
        .filter(|(k, _)| k.starts_with(PREFIX))
        .map(|(_, v)| v)
}

fn list(input: &Input, state: &mut State) -> Result<Reply> {
    input.page(
        records(state)
            .map(|r| &r["doc"])
            .filter(|doc| {
                ["customer_id", "status"]
                    .iter()
                    .all(|field| input.param(field).is_none_or(|v| doc[*field] == v))
            })
            .cloned(),
    )
}

fn fetch(input: &Input, state: &mut State) -> Result<Reply> {
    Ok(get(state, &input.params["backfill_id"])
        .map_or_else(missing, |r| json(200, r["doc"].clone())))
}

fn time(doc: &Value, field: &str) -> Instant {
    instant(doc[field].as_str().unwrap()).unwrap()
}

pub(super) fn open(record: &Value, now: Instant) -> bool {
    let doc = &record["doc"];
    doc["status"] == "pending" && now < time(doc, "close_time")
}

pub(super) fn count(state: &mut State, id: &str, added: usize) {
    let count =
        &mut state.resources.get_mut(&format!("{PREFIX}{id}")).unwrap()["doc"]["events_ingested"];
    *count = json!(count.as_u64().unwrap() + added as u64);
}

pub(super) fn contains(doc: &Value, state: &State, row: &Value, at: Instant) -> bool {
    (time(doc, "timeframe_start")..time(doc, "timeframe_end")).contains(&at)
        && (doc["customer_id"].is_null()
            || customer(state, row).is_some_and(|c| c["id"] == doc["customer_id"]))
}

fn overlaps(state: &State, doc: &Value) -> bool {
    records(state).any(|record| {
        let other = &record["doc"];
        matches!(other["status"].as_str(), Some("pending" | "pending_revert"))
            && (doc["customer_id"].is_null()
                || other["customer_id"].is_null()
                || doc["customer_id"] == other["customer_id"])
            && time(doc, "timeframe_start") < time(other, "timeframe_end")
            && time(other, "timeframe_start") < time(doc, "timeframe_end")
    })
}

fn create(input: &Input, state: &mut State) -> Result<Reply> {
    let body = input.body.as_ref().unwrap();
    let now = state.now();
    let date =
        |key: &str| instant(body[key].as_str()?).filter(|at| (0..=9999).contains(&at.year()));
    let (Some(start), Some(end)) = (date("timeframe_start"), date("timeframe_end")) else {
        return Ok(validation("timeframe"));
    };
    let close = if body["close_time"].is_null() {
        now.checked_add_signed(TimeDelta::days(1))
            .filter(|at| at.year() <= 9999)
    } else {
        date("close_time")
    };
    let Some(close) = close.filter(|at| *at > now) else {
        return Ok(constraint("Close time must be in the future"));
    };
    let replace = body["replace_existing_events"].as_bool().unwrap_or(true);
    let filter = body["deprecation_filter"].as_str();
    if let Some(sql) = filter
        && (!replace || Filter::parse(sql).is_none())
    {
        return Ok(validation("deprecation_filter"));
    }
    let minimum_age = if filter.is_some() {
        TimeDelta::zero()
    } else {
        grace(input)
    };
    if end <= start || end - start > TimeDelta::days(31) || now - end < minimum_age {
        return Ok(constraint(
            "Invalid backfill duration or reporting boundary",
        ));
    }
    let scope = if body["customer_id"].is_null() && body["external_customer_id"].is_null() {
        Value::Null
    } else if let Some(c) = customer(state, body) {
        c["id"].clone()
    } else {
        return Ok(constraint(
            "Expected one known customer or account-wide scope",
        ));
    };
    let id = state.allocate("bf")?;
    let doc = json!({"id":id,"created_at":now,"timeframe_start":start,"timeframe_end":end,
        "customer_id":scope,"status":"pending","close_time":close,"events_ingested":0,
        "reverted_at":null,"replace_existing_events":replace,"deprecation_filter":filter});
    if overlaps(state, &doc) {
        return Ok(constraint("Overlapping pending backfill"));
    }
    state.schedule(close, 0, &id, None, JobKind::Backfill)?;
    state
        .resources
        .insert(format!("{PREFIX}{id}"), json!({"doc":doc}));
    Ok(json(200, doc))
}

fn change(input: &Input, state: &mut State) -> Result<Reply> {
    let id = &input.params["backfill_id"];
    let Some(mut record) = get(state, id).cloned() else {
        return Ok(missing());
    };
    let now = state.now();
    let reverting = input.operation == "revert-backfill";
    if open(&record, now) {
        state.cancel_backfill(id);
        if reverting {
            record["doc"]["close_time"] = Value::Null;
            return finish(state, id, record, true);
        }
        record["doc"]["close_time"] = json!(now);
    } else if reverting
        && record["doc"]["status"] == "reflected"
        && !overlaps(state, &record["doc"])
    {
        record["doc"]["status"] = json!("pending_revert");
    } else {
        return Ok(constraint("Invalid or conflicting backfill transition"));
    }
    state.schedule(now, 0, id, None, JobKind::Backfill)?;
    let doc = record["doc"].clone();
    state.resources.insert(format!("{PREFIX}{id}"), record);
    Ok(json(200, doc))
}

pub(crate) fn transition(state: &mut State, id: &str) -> Result<()> {
    let mut record = get(state, id).unwrap().clone();
    let reverting = record["doc"]["status"] == "pending_revert";
    let version = projection::invalidate(state)?;
    if !reverting {
        record["version"] = json!(version);
    } else if state.is_queued() {
        record["reverted_version"] = json!(version);
    }
    finish(state, id, record, reverting)?;
    Ok(())
}

fn finish(state: &mut State, id: &str, mut record: Value, reverting: bool) -> Result<Reply> {
    state.observe_reflection(id);
    let doc = &mut record["doc"];
    let wire = if reverting {
        doc["status"] = json!("reverted");
        doc["reverted_at"] = json!(state.now());
        "backfill.reverted"
    } else {
        doc["status"] = json!("reflected");
        "backfill.reflected"
    };
    webhooks::publish(state, id, wire, json!({"properties":{},"backfill":doc}))?;
    let reply = json(200, doc.clone());
    state.resources.insert(format!("{PREFIX}{id}"), record);
    Ok(reply)
}
