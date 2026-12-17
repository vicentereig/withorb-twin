//! Catalog records participate in the dispatcher's scoped SQLite transaction.
//! Terms hold price IDs, so archival never removes a published reference.
use crate::{
    http::{self, Input, Reply, Routes},
    runtime::{Instant, State},
};
use hyper::Method;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[path = "catalog/adjustments.rs"]
mod adjustments;
#[path = "catalog/plans.rs"]
mod plans;
#[path = "catalog/prices.rs"]
mod prices;
#[path = "subscriptions/mod.rs"]
mod subscriptions;

pub fn register(routes: &mut Routes) -> anyhow::Result<()> {
    subscriptions::register(routes)?;
    for base in ["/items", "/prices", "/dimensional_price_groups", "/plans"] {
        routes.add(Method::GET, base, handle)?;
        routes.add(Method::POST, base, handle)?;
    }
    for path in [
        "/items/{item_id}",
        "/prices/{price_id}",
        "/prices/external_price_id/{external_price_id}",
        "/dimensional_price_groups/{dimensional_price_group_id}",
        "/dimensional_price_groups/external_dimensional_price_group_id/{external_dimensional_price_group_id}",
    ] {
        routes.add(Method::GET, path, handle)?;
        routes.add(Method::PUT, path, handle)?;
    }
    routes.add(Method::POST, "/items/{item_id}/archive", handle)?;
    for method in [Method::GET, Method::POST] {
        routes.add(
            method,
            "/dimensional_price_groups/{dimensional_price_group_id}/prices",
            handle,
        )?;
    }
    for base in [
        "/plans/{plan_id}",
        "/plans/external_plan_id/{external_plan_id}",
    ] {
        for (method, tail) in [
            (Method::GET, ""),
            (Method::PUT, ""),
            (Method::POST, "/versions"),
            (Method::GET, "/versions/{version}"),
            (Method::GET, "/draft"),
            (Method::PUT, "/draft"),
            (Method::DELETE, "/draft"),
            (Method::POST, "/draft/publish"),
            (Method::POST, "/set_default_version"),
        ] {
            routes.add(method, &format!("{base}{tail}"), handle)?;
        }
    }
    Ok(())
}

#[derive(Default, Deserialize, Serialize)]
struct Catalog {
    items: BTreeMap<String, Value>,
    #[serde(default)]
    allocation_items: BTreeMap<String, String>,
    metric_items: BTreeMap<String, String>,
    groups: BTreeMap<String, Value>,
    prices: BTreeMap<String, prices::Price>,
    adjustments: BTreeMap<String, Value>,
    plans: Vec<plans::Plan>,
}

enum Error {
    Invalid(&'static str),
    Missing,
    Internal(anyhow::Error),
}
use Error::{Invalid, Missing};
type Result<T> = std::result::Result<T, Error>;

impl From<anyhow::Error> for Error {
    fn from(err: anyhow::Error) -> Self {
        Self::Internal(err)
    }
}

fn handle(input: &Input, state: &mut State) -> anyhow::Result<Reply> {
    let mut catalog: Catalog = state
        .resources
        .remove("catalog")
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default();
    let body = input.body.as_ref().unwrap_or(&Value::Null);
    let response = match input.path.split('/').nth(1) {
        Some("items") => catalog.item(input, state, body),
        Some("prices") => catalog.price(input, state, body),
        Some("dimensional_price_groups") => catalog.group(input, state, body),
        Some("plans") => catalog.plan(input, state, body),
        _ => unreachable!(),
    };
    match response {
        Ok(reply) => {
            if input.method != Method::GET && reply.status < 300 {
                state
                    .resources
                    .insert("catalog".into(), serde_json::to_value(catalog)?);
            }
            Ok(reply)
        }
        Err(Invalid(field)) => Ok(http::validation(field)),
        Err(Missing) => Ok(http::problem(
            404,
            "resource-not-found",
            "Catalog resource not found",
        )),
        Err(Error::Internal(err)) => Err(err),
    }
}

fn array(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn required<'a>(value: &'a Value, field: &'static str) -> Result<&'a str> {
    value[field]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .ok_or(Invalid(field))
}

fn metadata(row: &mut Value, body: &Value) {
    if row["metadata"].is_null() || body.get("metadata") == Some(&Value::Null) {
        row["metadata"] = json!({});
    }
    if let Some(changes) = body["metadata"].as_object() {
        let map = row["metadata"].as_object_mut().unwrap();
        for (key, value) in changes {
            if value.is_null() {
                map.remove(key);
            } else {
                map.insert(key.clone(), value.clone());
            }
        }
    }
}

fn new_item(state: &mut State, name: &str) -> Result<Value> {
    Ok(
        json!({"id":state.allocate("item")?, "name":name, "created_at":state.now(),
        "external_connections":[], "metadata":{}, "archived_at":null}),
    )
}

impl Catalog {
    fn item(&mut self, input: &Input, state: &mut State, body: &Value) -> Result<Reply> {
        match input.operation {
            "list-items" => return Ok(input.page(self.items.values().cloned())?),
            "create-item" => {
                let mut row = new_item(state, required(body, "name")?)?;
                metadata(&mut row, body);
                self.items
                    .insert(required(&row, "id")?.to_owned(), row.clone());
                return Ok(http::json(201, row));
            }
            _ => {}
        }
        let id = &input.params["item_id"];
        let row = self.items.get_mut(id).ok_or(Missing)?;
        match input.operation {
            "archive-item" => {
                if !row["archived_at"].is_null() {
                    return Err(Invalid("item_id"));
                }
                row["archived_at"] = json!(state.now());
                for price in self
                    .prices
                    .values_mut()
                    .filter(|p| p.row["item"]["id"] == *id)
                {
                    price.archived_at.get_or_insert(state.now());
                }
            }
            "update-item" => {
                if !body["name"].is_null() {
                    row["name"] = json!(required(body, "name")?);
                    for price in self
                        .prices
                        .values_mut()
                        .filter(|p| p.row["item"]["id"] == *id)
                    {
                        price.row["item"]["name"] = row["name"].clone();
                    }
                }
                if let Some(connections) = body.get("external_connections") {
                    row["external_connections"] = json!(array(connections));
                }
                metadata(row, body);
            }
            _ => {}
        }
        Ok(http::json(200, row.clone()))
    }
}
