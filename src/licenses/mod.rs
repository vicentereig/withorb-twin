//! Account license types and dated occupants. The subscription's effective
//! fixed fee is the only source of capacity. Reads never advance a schedule.
mod seats;
mod usage;
use crate::{
    http::{self, Input, Reply, Routes, problem, validation},
    runtime::{Instant, State},
    subscriptions::{self, Calendar, Interval, Subscription},
};
use anyhow::{Context, Result, ensure};
use hyper::Method;
pub(crate) use seats::validate_terms;
use seats::{Seat, occupants};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
pub use usage::{Charge, project, settle};
pub(crate) use usage::{for_ledger, period, through};

pub fn register(routes: &mut Routes) -> Result<()> {
    for base in ["/license_types", "/licenses"] {
        routes.add(Method::GET, base, handle)?;
        routes.add(Method::POST, base, handle)?;
    }
    for path in [
        "/license_types/{license_type_id}",
        "/licenses/{license_id}",
        "/licenses/external_license_id/{external_license_id}",
        "/licenses/usage",
        "/licenses/{license_id}/usage",
        "/licenses/external_licenses/{external_license_id}/usage",
    ] {
        routes.add(Method::GET, path, handle)?;
    }
    routes.add(Method::POST, "/licenses/{license_id}/deactivate", handle)?;
    routes.add(Method::POST, "/licenses/bulk", handle)
}

const TYPES: &str = "licenses.types";
const SEATS: &str = "licenses.subscription.";

fn missing() -> Reply {
    problem(404, "resource-not-found", "License resource not found")
}

fn types<'a>(input: &'a Input, state: &'a State) -> impl Iterator<Item = Value> + 'a {
    let seeds = input
        .providers
        .get("catalog")
        .and_then(|p| p["licenses"].as_object());
    seeds
        .into_iter()
        .flatten()
        .filter_map(|(id, v)| {
            let name = v["name"].as_str()?.trim();
            let key = v["grouping_key"].as_str()?;
            (!name.is_empty() && !key.trim().is_empty())
                .then(|| json!({"id":id,"name":name,"grouping_key":key}))
        })
        .chain(
            state
                .resources
                .get(TYPES)
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .cloned(),
        )
}

pub fn lookup(input: &Input, state: &State, id: &str) -> Option<Value> {
    types(input, state).find(|v| v["id"] == id)
}

// The pinned type list is oldest first, including ties on a frozen clock.
// Reuse the scope/filter-bound cursor with the actual ordering key.
fn ordered(
    input: &Input,
    rows: impl IntoIterator<Item = ((Instant, String), Value)>,
) -> Result<Reply> {
    let (limit, after) = match input.page_window() {
        Ok(w) => w,
        Err(e) => return Ok(e),
    };
    let mut page: Vec<_> = rows
        .into_iter()
        .filter(|(k, _)| after.as_ref().is_none_or(|a| k > a))
        .take(limit + 1)
        .collect();
    let more = page.len() > limit;
    page.truncate(limit);
    let next = if more {
        Some(input.token(&page[limit - 1].0)?)
    } else {
        None
    };
    let data: Vec<_> = page.into_iter().map(|(_, v)| v).collect();
    Ok(http::json(
        200,
        json!({"data":data,"pagination_metadata":{"has_more":more,"next_cursor":next}}),
    ))
}

fn handle(input: &Input, state: &mut State) -> Result<Reply> {
    let body = input.body.as_ref().unwrap_or(&Value::Null);
    match input.operation {
        "list-license-types" => {
            return ordered(
                input,
                types(input, state)
                    .enumerate()
                    .map(|(i, row)| ((Instant::UNIX_EPOCH, format!("{i:020}")), row)),
            );
        }
        "fetch-license-type" => {
            return Ok(lookup(input, state, &input.params["license_type_id"])
                .map_or_else(missing, |v| http::json(200, v)));
        }
        "create-license-type" => {
            for field in ["name", "grouping_key"] {
                if body[field].as_str().is_none_or(|s| s.trim().is_empty()) {
                    return Ok(validation(field));
                }
            }
            if types(input, state).any(|t| t["grouping_key"] == body["grouping_key"]) {
                return Ok(validation("grouping_key"));
            }
            let mut row = body.clone();
            row["id"] = json!(state.allocate("lt")?);
            state
                .resources
                .entry(TYPES.into())
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .context("types")?
                .push(row.clone());
            return Ok(http::json(201, row));
        }
        _ => {}
    }
    let id = input.params.get("license_id");
    let sub_id = if let Some(id) = id {
        state.resources.iter().find_map(|(k, rows)| {
            let sub = k.strip_prefix(SEATS)?;
            rows.as_array()?
                .iter()
                .any(|r| r["id"] == *id)
                .then_some(sub)
        })
    } else if input.method == Method::POST {
        body["subscription_id"].as_str()
    } else {
        input.param("subscription_id")
    };
    let Some(sub_id) = sub_id else {
        return Ok(missing());
    };
    let Some(sub) = subscriptions::load(state, sub_id)? else {
        return Ok(missing());
    };
    let mut rows = occupants(state, &sub)?;
    let now = state.now();
    if input.method == Method::POST {
        if subscriptions::pending_id(state, &sub.id).is_some() {
            return Ok(validation("pending_subscription_change"));
        }
        let reply = seats::change(input, state, &sub, &mut rows, body)?;
        if reply.status < 300 {
            state
                .resources
                .insert(format!("{SEATS}{}", sub.id), json!(rows));
        }
        return Ok(reply);
    }
    // Clip only the read model so unscheduling a cancellation restores service.
    for r in &mut rows {
        r.end = r.effective_end(&sub);
    }
    if input.operation == "list-licenses" {
        let mut page = input.page(
            rows.iter()
                .filter(|r| {
                    input.param("license_type_id").is_none_or(|v| v == r.kind)
                        && input
                            .param("external_license_id")
                            .is_none_or(|v| v == r.external)
                        && input.param("status").is_none_or(|v| v == r.status(now))
                })
                .map(|r| {
                    let mut v = r.wire(now);
                    v["created_at"] = json!(r.created);
                    v
                }),
        )?;
        for row in page.body["data"].as_array_mut().into_iter().flatten() {
            row.as_object_mut().unwrap().remove("created_at");
        }
        return Ok(page);
    }
    let selected = if let Some(id) = id {
        rows.iter().find(|r| r.id == *id)
    } else if let Some(external) = input.params.get("external_license_id") {
        rows.iter().find(|r| {
            r.external == *external
                && Some(r.kind.as_str()) == input.param("license_type_id")
                && r.contains(now)
        })
    } else {
        None
    };
    if input.operation != "get-license-usage-by-type" && selected.is_none() {
        return Ok(missing());
    }
    if input.operation.starts_with("fetch-") {
        return Ok(http::json(200, selected.unwrap().wire(now)));
    }
    let kind = selected
        .map(|r| r.kind.as_str())
        .or_else(|| input.param("license_type_id"))
        .context("type")?;
    if lookup(input, state, kind).is_none() {
        return Ok(missing());
    }
    Ok(usage::read(input, state, &sub, &rows, kind, selected)
        .unwrap_or_else(|_| validation("license usage")))
}
