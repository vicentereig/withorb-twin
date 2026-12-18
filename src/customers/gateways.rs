//! Customer mappings are stored in insertion order, including clock ties.
use super::{
    Input, Method, ROW, Reply, Result, Routes, State, Value, constraint, json, lookup, missing,
    problem, sellers, validation,
};
use serde::Deserialize;

const MAPS: &str = "gateway.mappings.";
const METHOD: &str = "customer.payment_method.";
const SYNC: &str = "gateway.sync.";

pub(super) fn register(routes: &mut Routes, path: &str) -> Result<()> {
    let list = format!("{path}/payment_gateway_connections");
    let single = format!("{list}/{{payment_gateway_connection_id}}");
    routes.add(Method::GET, &list, mappings)?;
    routes.add(Method::POST, &list, mappings)?;
    routes.add(Method::PUT, &single, mappings)?;
    routes.add(Method::DELETE, &single, mappings)?;
    routes.add(
        Method::POST,
        &format!("{path}/sync_payment_methods_from_gateway"),
        sync,
    )
}

fn entries<'a>(state: &'a State, id: &str) -> &'a [Value] {
    state
        .resources
        .get(&format!("{MAPS}{id}"))
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn primary<'a>(state: &'a State, id: &str, seller: &str) -> Option<&'a Value> {
    entries(state, id)
        .iter()
        .find(|row| row["billing_entity_id"] == seller && row["is_default"] == true)
}

/// Select a connection for billing, including the fallback after the final deletion.
pub fn route<'a>(state: &'a State, id: &str, seller: &str) -> Option<&'a Value> {
    super::stored(state, id).filter(|row| row["deleted"] != true)?;
    let target = match primary(state, id, seller) {
        Some(mapping) => &mapping["payment_gateway_connection_id"],
        None => {
            &sellers::resolve(state, Some(seller), None)?["default_payment_gateway_connection_id"]
        }
    };
    sellers::gateway(state, target.as_str()?)
}

fn default_mapping<'a>(state: &'a State, id: &str) -> Option<&'a Value> {
    primary(state, id, sellers::default_id(state)?)
}

// Keep the original customer fields separate. A default mapping with a null
// provider ID also takes precedence over a previously configured legacy ID.
pub(super) fn reflect(state: &State, customer: &mut Value) {
    if let Some(map) = default_mapping(state, customer["id"].as_str().unwrap()) {
        customer["payment_provider_id"] = map["provider_customer_id"].clone();
    }
}

fn mappings(input: &Input, state: &mut State) -> Result<Reply> {
    sellers::seed(input, state);
    let Some(customer) = lookup(input, state).filter(|r| r["deleted"] != true) else {
        return Ok(missing());
    };
    let id = customer["id"].as_str().unwrap().to_owned();
    let mut list = entries(state, &id).to_vec();
    let key = "payment_gateway_connection_id";
    if input.method == Method::GET {
        list.retain(|row| {
            [key, "billing_entity_id"]
                .iter()
                .all(|f| input.param(f).is_none_or(|v| row[*f] == v))
        });
        return Ok(json(
            200,
            json!({"customer_id":id,"payment_gateway_connections":list}),
        ));
    }
    let body = input.body.as_ref().unwrap_or(&Value::Null);
    let connection = input
        .params
        .get(key)
        .map(String::as_str)
        .or_else(|| body[key].as_str())
        .unwrap();
    let index = list.iter().position(|row| row[key] == connection);
    let create = input.method == Method::POST;
    let result = if create {
        if index.is_some() {
            return Ok(problem(
                400,
                "duplicate-resource-creation",
                "Customer already mapped",
            ));
        }
        let Some(g) = sellers::gateway(state, connection) else {
            return Ok(problem(
                404,
                "resource-not-found",
                "Gateway connection not found",
            ));
        };
        let seller = &g["billing_entity_id"];
        let promote =
            body["is_default"] == true || !list.iter().any(|r| r["billing_entity_id"] == *seller);
        if promote {
            demote(&mut list, seller);
        }
        let map = json!({"payment_gateway_connection_id":connection,"provider_type":g["provider_type"],
            "external_account_id":g["external_account_id"],"provider_customer_id":body["provider_customer_id"],
            "billing_entity_id":seller,"is_default":promote,"created_at":state.now()});
        list.push(map.clone());
        map
    } else {
        let Some(index) = index else {
            return Ok(problem(
                404,
                "resource-not-found",
                "Customer mapping not found",
            ));
        };
        if input.method == Method::DELETE {
            remove(&mut list, index)
        } else {
            if body.get("is_default").is_some() {
                if body["is_default"] != true {
                    return Ok(validation("is_default"));
                }
                let seller = list[index]["billing_entity_id"].clone();
                demote(&mut list, &seller);
                list[index]["is_default"] = json!(true);
            }
            if let Some(v) = body.get("provider_customer_id") {
                list[index]["provider_customer_id"] = v.clone();
            }
            list[index].clone()
        }
    };
    save(state, &id, list, input.method != Method::DELETE);
    Ok(json(if create { 201 } else { 200 }, result))
}

fn demote(list: &mut [Value], seller: &Value) {
    for row in list
        .iter_mut()
        .filter(|r| r["billing_entity_id"] == *seller)
    {
        row["is_default"] = json!(false);
    }
}

fn remove(list: &mut Vec<Value>, index: usize) -> Value {
    let removed = list.remove(index);
    if removed["is_default"] == true
        && let Some(oldest) = list
            .iter_mut()
            .find(|r| r["billing_entity_id"] == removed["billing_entity_id"])
    {
        oldest["is_default"] = json!(true);
    }
    removed
}

fn save(state: &mut State, id: &str, list: Vec<Value>, linking: bool) {
    let linked = match default_mapping(state, id) {
        Some(map) => map["provider_customer_id"].is_string(),
        None => super::stored(state, id).is_some_and(|row| row["payment_provider_id"].is_string()),
    };
    state
        .resources
        .insert(format!("{MAPS}{id}"), Value::Array(list));
    // Apply the later-link default only on acquiring a provider customer.
    // Automatic fallback on removal must preserve a manual opt-out, even
    // when the removed default's provider customer ID had been cleared.
    if linking
        && !linked
        && default_mapping(state, id).is_some_and(|map| map["provider_customer_id"].is_string())
        && let Some(row) = state.resources.get_mut(&format!("{ROW}{id}"))
        && row["deleted"] != true
    {
        row["auto_collection"] = json!(true);
    }
    invalidate_stale_methods(state, id);
}

// Both a mapping update and a legacy customer edit can change the Stripe target.
pub(super) fn invalidate_stale_methods(state: &mut State, id: &str) {
    if let Some(origin) = state.resources.get(&format!("{SYNC}{id}"))
        && stripe_target(state, id).as_ref() != Some(origin)
    {
        clear_sync(state, id);
    }
}

pub(super) fn disconnect(state: &mut State, connections: &[&str]) {
    if connections.is_empty() {
        return;
    }
    // Compare the original and final mappings once per customer. A temporary
    // default during a multi-connection removal is never a new link.
    let removed = |row: &Value| {
        row["payment_gateway_connection_id"]
            .as_str()
            .is_some_and(|id| connections.contains(&id))
    };
    let affected: Vec<_> = state
        .resources
        .keys()
        .filter_map(|k| k.strip_prefix(MAPS))
        .filter_map(|id| {
            let list = entries(state, id);
            list.iter()
                .any(removed)
                .then(|| (id.to_owned(), list.to_vec()))
        })
        .collect();
    for (id, mut list) in affected {
        while let Some(index) = list.iter().position(removed) {
            remove(&mut list, index);
        }
        save(state, &id, list, false);
    }
}

pub(super) fn cleanup(state: &mut State, id: &str) {
    state.resources.remove(&format!("{MAPS}{id}"));
    state.resources.remove(&format!("{SYNC}{id}"));
    state
        .resources
        .retain(|k, r| !k.starts_with(METHOD) || r["customer_id"] != id);
}

fn stripe_target(state: &State, id: &str) -> Option<Value> {
    if let Some(map) = default_mapping(state, id) {
        if map["provider_type"] != "stripe" {
            return None;
        }
        return Some(json!([
            map["external_account_id"],
            map["provider_customer_id"].as_str()?
        ]));
    }
    let row = super::stored(state, id)?;
    if !matches!(
        row["payment_provider"].as_str(),
        Some("stripe_charge" | "stripe_invoice")
    ) {
        return None;
    }
    Some(json!(["legacy", row["payment_provider_id"].as_str()?]))
}

fn clear_sync(state: &mut State, id: &str) {
    state.resources.remove(&format!("{SYNC}{id}"));
    state.resources.retain(|k, v| {
        !k.starts_with(METHOD) || v["customer_id"] != id || v["provider_type"] != "stripe"
    });
    if let Some(row) = state.resources.get_mut(&format!("{ROW}{id}"))
        && row["default_payment_method"]["provider_type"] == "stripe"
    {
        row["default_payment_method"] = Value::Null;
    }
}

#[derive(Deserialize)]
struct Instrument {
    external_payment_method_id: String,
    payment_method_type: String,
    #[serde(default)]
    default: bool,
}

fn sync(input: &Input, state: &mut State) -> Result<Reply> {
    sellers::seed(input, state);
    let Some(customer) = lookup(input, state).filter(|r| r["deleted"] != true) else {
        return Ok(missing());
    };
    let id = customer["id"].as_str().unwrap().to_owned();
    let Some(target) = stripe_target(state, &id) else {
        return Ok(constraint("A Stripe customer is required"));
    };
    let Some(reply) = input.providers.get("stripe").and_then(|p| {
        p["methods"]
            .get(target[0].as_str()?)?
            .get(target[1].as_str()?)
    }) else {
        return Ok(constraint("No synthetic Stripe response configured"));
    };
    let Ok(methods) = serde_json::from_value::<Vec<Instrument>>(reply.clone()) else {
        return Ok(constraint("Invalid synthetic Stripe response"));
    };
    let mut ids = std::collections::BTreeSet::new();
    if methods.iter().filter(|m| m.default).count() > 1
        || methods.iter().any(|m| {
            m.external_payment_method_id.is_empty()
                || !ids.insert(&m.external_payment_method_id)
                || !matches!(
                    m.payment_method_type.as_str(),
                    "card" | "us_bank_account" | "link" | "amazon_pay" | "crypto"
                )
        })
    {
        return Ok(constraint("Invalid synthetic Stripe response"));
    }
    let old: Vec<_> = state
        .resources
        .iter()
        .filter(|(k, r)| {
            k.starts_with(METHOD) && r["customer_id"] == id && r["provider_type"] == "stripe"
        })
        .map(|(_, r)| r.clone())
        .collect();
    let same = state.resources.get(&format!("{SYNC}{id}")) == Some(&target);
    clear_sync(state, &id);
    state.resources.insert(format!("{SYNC}{id}"), target);
    let mut default = Value::Null;
    for method in methods {
        let external = method.external_payment_method_id;
        let mut row = match old
            .iter()
            .find(|r| same && r["external_payment_method_id"] == external)
        {
            Some(row) => row.clone(),
            None => {
                json!({"id":state.allocate("pm")?,"external_payment_method_id":external,"created_at":state.now(),
                "provider_type":"stripe","customer_id":id})
            }
        };
        row["default"] = json!(method.default);
        row["payment_method_type"] = json!(method.payment_method_type);
        if method.default {
            default = row.clone();
        }
        state
            .resources
            .insert(format!("{METHOD}{}", row["id"].as_str().unwrap()), row);
    }
    state.resources.get_mut(&format!("{ROW}{id}")).unwrap()["default_payment_method"] = default;
    Ok(json(204, Value::Null))
}
