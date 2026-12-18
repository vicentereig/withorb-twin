//! Customer identities live in the enclosing SQLite scope. Alias reservations
//! survive deletion. Hierarchy edges are independent of usage price intervals.
mod fields;
pub mod gateways;
mod hierarchy;
pub mod portal;
pub mod sellers;

use crate::{
    http::{Input, Reply, Routes, json, problem, validation},
    runtime::{Instant, JobKind, State},
};
use anyhow::Result;
use hyper::Method;
use serde_json::{Value, json};

const ROW: &str = "customer.row.";
const DELETING: &str = "customer.deleting.";
const ALIAS: &str = "customer.alias.";
const INTERNAL: &str = "/customers/{customer_id}";
const EXTERNAL: &str = "/customers/external_customer_id/{external_customer_id}";

pub(crate) fn is_currency(unit: &str) -> bool {
    fields::CURRENCIES
        .split_whitespace()
        .any(|code| unit == code)
}

pub fn register(routes: &mut Routes) -> Result<()> {
    routes.add(Method::GET, "/customers", list)?;
    routes.add(Method::POST, "/customers", write)?;
    sellers::register(routes)?;
    for path in [INTERNAL, EXTERNAL] {
        gateways::register(routes, path)?;
        portal::register(routes, path)?;
        routes.add(Method::GET, path, fetch)?;
        routes.add(Method::PUT, path, write)?;
    }
    routes.add(Method::DELETE, INTERNAL, delete)
}

fn missing() -> Reply {
    problem(404, "resource-not-found", "Customer not found")
}

fn constraint(detail: &str) -> Reply {
    problem(400, "constraint-violation", detail)
}

fn stored<'a>(state: &'a State, id: &str) -> Option<&'a Value> {
    state.resources.get(&format!("{ROW}{id}"))
}

fn project(state: &State, row: &Value) -> Value {
    let mut result = hierarchy::project(state, row);
    gateways::reflect(state, &mut result);
    result
}

/// Resolve an active customer for downstream domains. Never interpret an
/// unrecognized internal ID as an alias, or a retained reservation as active.
pub fn resolve(state: &State, id: Option<&str>, alias: Option<&str>) -> Option<Value> {
    let id = match (id, alias) {
        (Some(id), None) => id,
        (None, Some(alias)) => state.resources.get(&format!("{ALIAS}{alias}"))?.as_str()?,
        _ => return None,
    };
    let row = stored(state, id)?;
    (row["deleted"] != true).then(|| project(state, row))
}

/// Existing subscription and invoice reads can still render the payer until
/// cleanup. Billing jobs, new lookups and mutations must keep using resolve.
pub fn billing_read_owner(state: &State, record: &Value) -> Option<Value> {
    let id = record["customer"]["id"].as_str()?;
    resolve(state, Some(id), None)
        .or_else(|| state.resources.get(&format!("{DELETING}{id}")).cloned())
}

fn lookup<'a>(input: &Input, state: &'a State) -> Option<&'a Value> {
    if let Some(id) = input.params.get("customer_id") {
        return stored(state, id);
    }
    let alias = input.params.get("external_customer_id")?;
    stored(
        state,
        state.resources.get(&format!("{ALIAS}{alias}"))?.as_str()?,
    )
}

fn fetch(input: &Input, state: &mut State) -> Result<Reply> {
    Ok(match lookup(input, state) {
        None => missing(),
        Some(row) if row["deleted"] == true => json(200, row.clone()),
        Some(row) => json(200, project(state, row)),
    })
}

fn list(input: &Input, state: &mut State) -> Result<Reply> {
    let mut bounds = vec![];
    for op in ["gte", "gt", "lt", "lte"] {
        let field = format!("created_at[{op}]");
        if let Some(value) = input.param(&field) {
            let Ok(at) = value.parse::<Instant>() else {
                return Ok(validation(&field));
            };
            bounds.push((op, at));
        }
    }
    let mut rows = vec![];
    for (key, row) in &state.resources {
        if !key.starts_with(ROW) || row["deleted"] == true {
            continue;
        }
        let at: Instant = serde_json::from_value(row["created_at"].clone())?;
        if bounds.iter().all(|(op, t)| match *op {
            "gte" => at >= *t,
            "gt" => at > *t,
            "lt" => at < *t,
            "lte" => at <= *t,
            _ => unreachable!(),
        }) {
            rows.push(project(state, row));
        }
    }
    input.page(rows)
}

fn write(input: &Input, state: &mut State) -> Result<Reply> {
    sellers::seed(input, state);
    let create = input.method == Method::POST;
    let mut row = if create {
        fields::new(
            &state.allocate("cust")?,
            state.now(),
            &input.fixture["timezone"],
        )
    } else {
        match lookup(input, state) {
            Some(row) if row["deleted"] != true => row.clone(),
            _ => return Ok(missing()),
        }
    };
    if create {
        portal::initialize(input, &mut row);
    }
    let before = (!create).then(|| project(state, &row));
    let body = input.body.as_ref().unwrap();
    let id = row["id"].as_str().unwrap().to_owned();
    if let Err(reply) = fields::apply(input, state, &mut row, body) {
        return Ok(reply);
    }
    if let Some(alias) = row["external_customer_id"].as_str() {
        let key = format!("{ALIAS}{alias}");
        if state.resources.get(&key).is_some_and(|owner| owner != &id) {
            return Ok(problem(
                400,
                "duplicate-resource-creation",
                "Customer alias already reserved",
            ));
        }
        state.resources.insert(key, json!(id));
    }
    // Domain errors and dry runs discard the entire working snapshot.
    state.resources.insert(format!("{ROW}{id}"), row);
    gateways::invalidate_stale_methods(state, &id);
    if let Err(reply) = hierarchy::attach(input, state, &id, &body["hierarchy"]) {
        return Ok(reply);
    }
    // The full provider configuration is write-only. Preserve it for billing
    // and detect changes even if the two public tax booleans stay the same.
    let tax_key = format!("customer.tax.{id}");
    let tax_changed = body.get("tax_configuration").is_some_and(|config| {
        let old = if config.is_null() {
            state.resources.remove(&tax_key)
        } else {
            state.resources.insert(tax_key, config.clone())
        };
        old.as_ref().unwrap_or(&Value::Null) != config
    });
    let customer = resolve(state, Some(&id), None).unwrap();
    if tax_changed || before.as_ref() != Some(&customer) {
        let (kind, properties) = match before {
            None => ("customer.created", json!({})),
            Some(old) => {
                let mut previous = json!({});
                for (field, value) in customer.as_object().unwrap() {
                    if *value != old[field] {
                        if field == "default_payment_method" {
                            previous["default_payment_method_id"] = old[field]["id"].clone();
                        } else {
                            previous[field] = old[field].clone();
                        }
                    }
                }
                ("customer.edited", json!({"previous_attributes":previous}))
            }
        };
        state.emit(
            &id,
            json!({"type":kind,"customer":customer,"properties":properties}),
            None,
        )?;
    }
    Ok(json(if create { 201 } else { 200 }, customer))
}

fn issued(state: &State, id: &str, usage_only: bool) -> bool {
    state.resources.iter().any(|(key, invoice)| {
        key.starts_with("customer.invoice.")
            && invoice["customer"]["id"] == id
            && (!invoice["issued_at"].is_null()
                || matches!(
                    invoice["status"].as_str(),
                    Some("issued" | "paid" | "synced")
                ))
            && (!usage_only
                || invoice["line_items"].as_array().is_some_and(|lines| {
                    lines
                        .iter()
                        .any(|line| line["price"]["price_type"] == "usage_price")
                }))
    })
}

fn delete(input: &Input, state: &mut State) -> Result<Reply> {
    let id = &input.params["customer_id"];
    let Some(row) = stored(state, id) else {
        return Ok(missing());
    };
    if row["deleted"] != true {
        if input.fixture["mode"] == "live" && issued(state, id, false) {
            return Ok(constraint("Customer has issued invoices"));
        }
        let payer = project(state, row);
        state.resources.insert(format!("{DELETING}{id}"), payer);
        state
            .resources
            .insert(format!("{ROW}{id}"), json!({"id":id,"deleted":true}));
        hierarchy::detach(state, id);
        state.schedule(state.now(), 0, id, None, JobKind::CustomerCleanup)?;
    }
    Ok(json(204, Value::Null))
}

pub(crate) fn cleanup(state: &mut State, id: &str) {
    portal::cleanup(state, id);
    gateways::cleanup(state, id);
    state.resources.remove(&format!("{ROW}{id}"));
    state.resources.remove(&format!("{DELETING}{id}"));
    state.resources.remove(&format!("customer.tax.{id}"));
    state.resources.retain(|key, row| {
        !(key.starts_with("customer.invoice.") || key.starts_with("customer.subscription."))
            || row["customer"]["id"] != id
    });
}
