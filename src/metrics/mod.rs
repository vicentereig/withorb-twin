//! Billable metric definitions live in the same scoped transaction as prices.
//! The private provider can seed complete definitions (including parameters)
//! without extending the closed public create schema.
mod parser;
pub mod query;
mod usage;
pub(crate) use usage::{current_meters, metric_quantity};

/// Materialize the same cumulative quantities as the default usage query.
/// A custom period or grouping still reads the published report membership.
pub(crate) fn quantities(state: &State, providers: &BTreeMap<String, Value>) -> Result<Value> {
    let reports = crate::events::effective(state)?;
    let mut ids = state
        .resources
        .keys()
        .filter_map(|k| k.strip_prefix(crate::subscriptions::PREFIX))
        .collect::<BTreeSet<_>>();
    if let Some(timelines) = providers
        .get("metrics")
        .and_then(|m| m["timelines"].as_object())
    {
        ids.extend(timelines.keys().map(String::as_str));
    }
    let mut quantities = BTreeMap::new();
    for id in ids {
        for row in current_meters(state, providers, id, &reports)? {
            quantities.insert(
                row["id"].as_str().unwrap().to_owned(),
                row["quantity"].clone(),
            );
        }
    }
    Ok(json!(quantities))
}

use crate::{
    http::{Input, Reply, Routes, json, problem, validation},
    runtime::{Instant, State},
    webhooks,
};
use anyhow::Result;
use hyper::Method;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const PREFIX: &str = "metric.";

pub fn register(routes: &mut Routes) -> Result<()> {
    for method in [Method::GET, Method::POST] {
        routes.add(method, "/metrics", handle)?;
    }
    for method in [Method::GET, Method::PUT] {
        routes.add(method, "/metrics/{metric_id}", handle)?;
    }
    for op in ["archive", "unarchive", "publish"] {
        routes.add(
            Method::POST,
            &format!("/metrics/{{metric_id}}/{op}"),
            handle,
        )?;
    }
    routes.add(
        Method::GET,
        "/subscriptions/{subscription_id}/usage",
        usage::handle,
    )
}

pub fn lookup<'a>(input: &'a Input, state: &'a State, id: &str) -> Option<&'a Value> {
    definition(state, input.providers, id)
}

pub(crate) fn definition<'a>(
    state: &'a State,
    providers: &'a BTreeMap<String, Value>,
    id: &str,
) -> Option<&'a Value> {
    state
        .resources
        .get(&format!("{PREFIX}{id}"))
        .or_else(|| providers.get("metrics")?["definitions"].get(id))
}

fn item<'a>(state: &'a State, id: &str) -> Option<&'a Value> {
    state.resources.get("catalog")?["items"].get(id)
}

fn wire(state: &State, stored: &Value) -> Value {
    let mut row = stored.clone();
    row.as_object_mut().unwrap().remove("created_at");
    if let Some(i) = row["item"]["id"].as_str().and_then(|id| item(state, id)) {
        row["item"] = i.clone();
    }
    row
}

fn list(input: &Input, state: &State) -> Result<Reply> {
    let mut bounds = vec![];
    for op in ["gte", "gt", "lte", "lt"] {
        let field = format!("created_at[{op}]");
        if let Some(value) = input.param(&field) {
            let Ok(t) = value.parse::<Instant>() else {
                return Ok(validation(&field));
            };
            bounds.push((op, t));
        }
    }
    let mut ids: BTreeSet<_> = state
        .resources
        .keys()
        .filter_map(|k| k.strip_prefix(PREFIX))
        .collect();
    if let Some(seed) = input
        .providers
        .get("metrics")
        .and_then(|v| v["definitions"].as_object())
    {
        ids.extend(seed.keys().map(String::as_str));
    }
    let mut rows = vec![];
    for id in ids {
        let row = lookup(input, state, id).unwrap();
        let at: Instant = serde_json::from_value(row["created_at"].clone())?;
        if input.param("status").is_none_or(|s| row["status"] == s)
            && bounds.iter().all(|(op, t)| match *op {
                "gte" => at >= *t,
                "gt" => at > *t,
                "lt" => at < *t,
                _ => at <= *t,
            })
        {
            rows.push(row.clone());
        }
    }
    let mut reply = input.page(rows)?;
    if let Some(data) = reply.body.get_mut("data").and_then(Value::as_array_mut) {
        for row in data {
            *row = wire(state, row);
        }
    }
    Ok(reply)
}

fn linked(input: &Input, state: &State, id: &str) -> bool {
    let prices = state
        .resources
        .get("catalog")
        .and_then(|c| c["prices"].as_object());
    prices.is_some_and(|p| p.values().any(|v| v["row"]["billable_metric"]["id"] == id))
        || input.providers.get("metrics").is_some_and(|p| {
            p["timelines"]
                .as_object()
                .into_iter()
                .flat_map(|m| m.values())
                .flat_map(|s| s["prices"].as_array().into_iter().flatten())
                .any(|p| p["billable_metric_id"] == id)
        })
}

fn handle(input: &Input, state: &mut State) -> Result<Reply> {
    if input.operation == "list-metrics" {
        return list(input, state);
    }
    let body = input.body.as_ref().unwrap_or(&Value::Null);
    let create = input.operation == "create-metric";
    let mut row = if create {
        json!({"id":state.allocate("metric")?,"created_at":state.now(),"metadata":{},
           "status":body["status"].as_str().unwrap_or("active"),"parameter_definitions":null})
    } else {
        let Some(row) = lookup(input, state, &input.params["metric_id"]) else {
            return Ok(problem(404, "resource-not-found", "Metric not found"));
        };
        row.clone()
    };
    let id = row["id"].as_str().unwrap().to_owned();
    let before = wire(state, &row);
    match input.operation {
        "fetch-metric" => return Ok(json(200, before)),
        "publish-metric" if row["status"] == "draft" => row["status"] = json!("active"),
        "archive-metric" if row["status"] == "active" => row["status"] = json!("archived"),
        "unarchive-metric" if row["status"] == "archived" => row["status"] = json!("active"),
        "create-metric" | "update-metric" => {
            if let Some(name) = body.get("name") {
                if name.as_str().is_none_or(|s| s.trim().is_empty()) {
                    return Ok(validation("name"));
                }
                row["name"] = name.clone();
            }
            if let Some(desc) = body.get("description") {
                row["description"] = desc.clone();
            }
            if let Some(key) = body.get("item_id") {
                let Some(i) = key
                    .as_str()
                    .and_then(|id| item(state, id))
                    .filter(|i| i["archived_at"].is_null())
                else {
                    return Ok(validation("item_id"));
                };
                row["item"] = i.clone();
            }
            if let Some(sql) = body.get("sql") {
                if !create && (row["status"] != "draft" || linked(input, state, &id)) {
                    return Ok(validation("sql"));
                }
                row["sql"] = sql.clone();
            }
            if let Some(metadata) = body.get("metadata") {
                if let Some(m) = metadata.as_object() {
                    for (k, v) in m {
                        if v.is_null() {
                            row["metadata"].as_object_mut().unwrap().remove(k);
                        } else {
                            row["metadata"][k] = v.clone();
                        }
                    }
                } else {
                    row["metadata"] = json!({});
                }
            }
        }
        _ => {
            return Ok(problem(
                400,
                "constraint-violation",
                "Invalid metric status transition",
            ));
        }
    }
    if query::Query::parse(
        row["sql"].as_str().unwrap_or(""),
        &row["parameter_definitions"],
        &Value::Null,
    )
    .is_err()
    {
        return Ok(validation("sql"));
    }
    let after = wire(state, &row);
    if input.operation == "update-metric" && before != after {
        let mut previous = json!({});
        for k in ["name", "description", "metadata", "sql"] {
            if before[k] != after[k] {
                previous[k] = before[k].clone();
            }
        }
        if before["item"]["id"] != after["item"]["id"] {
            previous["item_id"] = before["item"]["id"].clone();
        }
        webhooks::publish(
            state,
            &id,
            "billable_metric.edited",
            json!({"billable_metric":after,"properties":{"previous_attributes":previous}}),
        )?;
    }
    state.resources.insert(format!("{PREFIX}{id}"), row);
    Ok(json(if create { 201 } else { 200 }, after))
}
