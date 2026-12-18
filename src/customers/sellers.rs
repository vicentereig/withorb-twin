//! Account sellers and their gateway connections. The synthetic account
//! starts with one seller, three Stripe accounts and one Adyen merchant.
use super::{
    Input, Method, Reply, Result, Routes, State, Value, constraint, gateways, json, problem,
    validation,
};
use crate::fixture::sha256;
use std::collections::BTreeSet;

const ENTITIES: &str = "/account/billing_entities";
const CONNECTIONS: &str = "/account/payment_gateway_connections";
const SELLER: &str = "seller.row.";
const GATEWAY: &str = "seller.gateway.";
const DEFAULT: &str = "seller.default";
const DETAILS: [&str; 4] = ["name", "legal_name", "address", "tax_registrations"];

pub(super) fn register(routes: &mut Routes) -> Result<()> {
    routes.add(Method::GET, ENTITIES, list)?;
    routes.add(Method::POST, ENTITIES, create)?;
    for selector in [
        "{billing_entity_id}",
        "external_billing_entity_id/{external_billing_entity_id}",
    ] {
        let path = format!("{ENTITIES}/{selector}");
        routes.add(Method::GET, &path, entity)?;
        routes.add(Method::PUT, &path, entity)?;
        for action in ["archive", "unarchive"] {
            routes.add(Method::POST, &format!("{path}/{action}"), entity)?;
        }
    }
    routes.add(Method::GET, CONNECTIONS, list)?;
    routes.add(
        Method::GET,
        &format!("{CONNECTIONS}/{{payment_gateway_connection_id}}"),
        fetch_gateway,
    )
}

fn empty(id: &str, at: &Value, default: bool) -> Value {
    json!({"id":id,"created_at":at,"is_default":default,"status":"active",
        "name":"Synthetic","legal_name":"Synthetic Seller","external_billing_entity_id":null,
        "address":null,"tax_registrations":[],"invoice_settings":{"memo":null},
        "payment_gateway_connections":[],"default_payment_gateway_connection_id":null})
}

// GET rolls back the working snapshot. Derive initial IDs and timestamps
// independently of request order, including before the first committed write.
pub(super) fn seed(input: &Input, state: &mut State) {
    if state.resources.contains_key(DEFAULT) {
        return;
    }
    let fixture = |kind: &str, label: &str| {
        let f = input.fixture;
        let digest =
            sha256(format!("{}:{}:{}:{label}", f["account"], f["mode"], f["idSeed"]).as_bytes());
        format!("{kind}_{}", &digest[..24])
    };
    let id = fixture("be", "default");
    let mut row = empty(&id, &json!(input.fixture["clock"]), true);
    let mut gateways = vec![];
    for (provider, account) in [
        ("stripe", "acct_a"),
        ("stripe", "acct_b"),
        ("stripe", "acct_c"),
        ("adyen", "merchant_a"),
    ] {
        gateways.push(json!({"id":fixture("pgc",account),"provider_type":provider,
            "external_account_id":account,"billing_entity_id":id,"created_at":row["created_at"],
            "is_default":account=="acct_a"}));
    }
    install(state, &mut row, gateways);
    state.resources.insert(DEFAULT.into(), json!(id));
    version(state, &row, &fixture("bev", "first"));
    store(state, row);
}

fn store(state: &mut State, row: Value) {
    let id = row["id"].as_str().unwrap();
    state.resources.insert(
        format!("customer.billing_entity.{id}"),
        json!({"active":row["status"]=="active"}),
    );
    state.resources.insert(format!("{SELLER}{id}"), row);
}

fn version(state: &mut State, row: &Value, version_id: &str) {
    let id = row["id"].as_str().unwrap();
    let now = state.now();
    let history = state
        .resources
        .entry(format!("seller.versions.{id}"))
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .unwrap();
    let at = if let Some(last) = history.last_mut() {
        last["is_current"] = json!(false);
        last["updated_at"] = json!(now);
        json!(now)
    } else {
        row["created_at"].clone()
    };
    let mut snapshot = json!({"id":version_id,"billing_entity_id":id,"version_number":history.len()+1,
        "is_current":true,"created_at":at,"updated_at":at,"deleted_at":null});
    for field in DETAILS {
        snapshot[field] = row[field].clone();
    }
    history.push(snapshot);
}

pub(super) fn default_id(state: &State) -> Option<&str> {
    state.resources.get(DEFAULT)?.as_str()
}

/// Catalog fixtures can predate the seller API. A stored seller's actual
/// status takes precedence over that fixture, including after archival.
pub fn active_for_plan(input: &Input, state: &mut State, id: &str) -> bool {
    seed(input, state);
    match resolve(state, Some(id), None) {
        Some(row) => row["status"] == "active",
        None => input
            .providers
            .get("catalog")
            .and_then(|cfg| cfg["billing_entities"].as_array())
            .is_some_and(|ids| ids.iter().any(|v| v == id)),
    }
}

pub(crate) fn invoice_memo(
    state: &State,
    entity: &Value,
    explicit: &Value,
    account: &Value,
) -> Value {
    if !explicit.is_null() {
        return explicit.clone();
    }
    resolve(state, entity.as_str(), None)
        .map(|row| &row["invoice_settings"]["memo"])
        .filter(|memo| !memo.is_null())
        .unwrap_or(account)
        .clone()
}

pub fn resolve<'a>(state: &'a State, id: Option<&str>, alias: Option<&str>) -> Option<&'a Value> {
    match (id, alias) {
        (Some(id), None) => state.resources.get(&format!("{SELLER}{id}")),
        (None, Some(alias)) => {
            rows(state, SELLER).find(|r| r["external_billing_entity_id"] == alias)
        }
        _ => None,
    }
}

fn rows<'a>(state: &'a State, prefix: &'static str) -> impl Iterator<Item = &'a Value> {
    state
        .resources
        .iter()
        .filter_map(move |(key, row)| key.starts_with(prefix).then_some(row))
}

pub(super) fn gateway<'a>(state: &'a State, id: &str) -> Option<&'a Value> {
    state.resources.get(&format!("{GATEWAY}{id}"))
}

fn list(input: &Input, state: &mut State) -> Result<Reply> {
    seed(input, state);
    let (prefix, fields): (_, &[&str]) = if input.path == ENTITIES {
        (SELLER, &["status"])
    } else {
        (GATEWAY, &["provider_type", "billing_entity_id"])
    };
    input.page(
        rows(state, prefix)
            .filter(|row| {
                fields
                    .iter()
                    .all(|f| input.param(f).is_none_or(|v| row[*f] == v))
            })
            .cloned(),
    )
}

fn fetch_gateway(input: &Input, state: &mut State) -> Result<Reply> {
    seed(input, state);
    Ok(
        match gateway(state, &input.params["payment_gateway_connection_id"]) {
            Some(row) => json(200, row.clone()),
            None => problem(404, "resource-not-found", "Gateway connection not found"),
        },
    )
}

fn fields(row: &mut Value, body: &Value) -> Result<(), Reply> {
    for name in ["name", "legal_name"] {
        if let Some(v) = body.get(name) {
            if v.is_null() {
                return Err(validation(name));
            }
            row[name] = v.clone();
        }
    }
    if let Some(a) = body.get("address") {
        row["address"] = if a.is_null() {
            Value::Null
        } else {
            json!({"line1":a["line1"],"line2":a["line2"],"city":a["city"],"state":a["state"],"postal_code":a["postal_code"],"country":a["country"]})
        };
    }
    if let Some(tax) = body.get("tax_registrations") {
        let mut registrations = tax.as_array().cloned().unwrap_or_default();
        for r in &mut registrations {
            if r.get("applies_to").is_none() {
                r["applies_to"] = Value::Null;
            }
        }
        row["tax_registrations"] = Value::Array(registrations);
    }
    if let Some(settings) = body.get("invoice_settings")
        && (settings.is_null() || settings.get("memo").is_some())
    {
        row["invoice_settings"]["memo"] = settings["memo"].clone();
    }
    Ok(())
}

fn create(input: &Input, state: &mut State) -> Result<Reply> {
    seed(input, state);
    let body = input.body.as_ref().unwrap();
    let alias = &body["external_billing_entity_id"];
    if resolve(state, None, alias.as_str()).is_some() {
        return Ok(problem(
            400,
            "duplicate-resource-creation",
            "Billing entity alias already reserved",
        ));
    }
    let mut row = empty(&state.allocate("be")?, &json!(state.now()), false);
    row["external_billing_entity_id"] = alias.clone();
    if let Err(e) = fields(&mut row, body) {
        return Ok(e);
    }
    commit(state, row, None, "created")
}

fn entity(input: &Input, state: &mut State) -> Result<Reply> {
    seed(input, state);
    let Some(old) = resolve(
        state,
        input.params.get("billing_entity_id").map(String::as_str),
        input
            .params
            .get("external_billing_entity_id")
            .map(String::as_str),
    )
    .cloned() else {
        return Ok(problem(
            404,
            "resource-not-found",
            "Billing entity not found",
        ));
    };
    let mut row = old.clone();
    let action = match *input.method {
        Method::GET => return Ok(json(200, row)),
        Method::PUT => {
            if row["status"] == "archived" {
                return Ok(constraint("Archived billing entity"));
            }
            let body = input.body.as_ref().unwrap();
            if let Err(e) = fields(&mut row, body) {
                return Ok(e);
            }
            if let Some(error) = connections(input, state, &mut row, body)? {
                return Ok(error);
            }
            "edited"
        }
        _ if input.path.ends_with("/archive") => {
            if row["is_default"] == true {
                return Ok(constraint("Cannot archive the default billing entity"));
            }
            row["status"] = json!("archived");
            "archived"
        }
        _ => {
            row["status"] = json!("active");
            "restored"
        }
    };
    if row == old {
        return Ok(json(200, row));
    }
    commit(state, row, Some(old), action)
}

fn commit(state: &mut State, row: Value, old: Option<Value>, action: &str) -> Result<Reply> {
    if old
        .as_ref()
        .is_none_or(|r| DETAILS.iter().any(|f| r[*f] != row[*f]))
    {
        let version_id = state.allocate("bev")?;
        version(state, &row, &version_id);
    }
    if action != "restored" {
        let mut properties = json!({});
        if action == "edited" {
            let previous = old.as_ref().unwrap();
            let mut changed = json!({});
            for (field, v) in row.as_object().unwrap() {
                if *v != previous[field] {
                    changed[field] = previous[field].clone();
                }
            }
            properties["previous_attributes"] = changed;
        }
        state.emit(
            row["id"].as_str().unwrap(),
            json!({"type":format!("billing_entity.{action}"),
            "billing_entity":row,"properties":properties}),
            None,
        )?;
    }
    store(state, row.clone());
    Ok(json(if old.is_none() { 201 } else { 200 }, row))
}

fn install(state: &mut State, row: &mut Value, connections: Vec<Value>) {
    let mut links = vec![];
    for g in connections {
        if g["is_default"] == true {
            row["default_payment_gateway_connection_id"] = g["id"].clone();
        }
        links.push(json!({"payment_gateway_connection_id":g["id"],"payment_provider_type":g["provider_type"],"is_default":g["is_default"]}));
        state
            .resources
            .insert(format!("{GATEWAY}{}", g["id"].as_str().unwrap()), g);
    }
    row["payment_gateway_connections"] = Value::Array(links);
}

// Resolve the complete set before disconnecting anything. References to a
// foreign seller select its provider account, never its connection identity.
fn connections(
    input: &Input,
    state: &mut State,
    row: &mut Value,
    body: &Value,
) -> Result<Option<Reply>> {
    let default = "default_payment_gateway_connection_id";
    let field = "payment_gateway_connections";
    if body.get(field).is_none() && body.get(default).is_none() {
        return Ok(None);
    }
    let Some(requested) = body
        .get(field)
        .unwrap_or(&row[field])
        .as_array()
        .filter(|v| !v.is_empty())
    else {
        return Ok(Some(validation(field)));
    };
    let chosen = match body[default].as_str() {
        Some(id) => id,
        None if requested.len() == 1 && body.get(default).is_none() => {
            requested[0]["payment_gateway_connection_id"]
                .as_str()
                .unwrap()
        }
        _ => return Ok(Some(validation(default))),
    };
    let mut next = vec![];
    let mut keep = BTreeSet::new();
    for link in requested {
        let id = link["payment_gateway_connection_id"].as_str().unwrap();
        let Some(source) = gateway(state, id) else {
            return Ok(Some(problem(
                404,
                "resource-not-found",
                "Gateway connection not found",
            )));
        };
        if source["provider_type"] != link["payment_provider_type"] {
            return Ok(Some(validation(field)));
        }
        let mut g = source.clone();
        if g["billing_entity_id"] != row["id"] {
            if let Some(existing) = rows(state, GATEWAY)
                .find(|v| {
                    v["billing_entity_id"] == row["id"]
                        && v["provider_type"] == g["provider_type"]
                        && v["external_account_id"] == g["external_account_id"]
                })
                .cloned()
            {
                g = existing;
            } else {
                g["id"] = json!(state.allocate("pgc")?);
                g["billing_entity_id"] = row["id"].clone();
                g["created_at"] = json!(state.now());
            }
        }
        if next.iter().any(|v: &Value| {
            v["provider_type"] == g["provider_type"]
                && v["external_account_id"] == g["external_account_id"]
        }) {
            return Ok(Some(validation(field)));
        }
        g["is_default"] = json!(id == chosen);
        keep.insert(g["id"].as_str().unwrap().to_owned());
        next.push(g);
    }
    if !next.iter().any(|g| g["is_default"] == true) {
        return Ok(Some(validation(default)));
    }
    let mut removals = vec![];
    for link in row[field].as_array().unwrap() {
        let id = link["payment_gateway_connection_id"].as_str().unwrap();
        if keep.contains(id) {
            continue;
        }
        let account = &gateway(state, id).unwrap()["external_account_id"];
        let busy = input.providers.get("gateway").is_some_and(|p| {
            p["in_flight"]
                .as_array()
                .is_some_and(|v| v.contains(account))
        });
        if state
            .resources
            .get(&format!("gateway.busy.{id}"))
            .map_or(busy, |v| v == true)
        {
            return Ok(Some(constraint("Payment in progress")));
        }
        removals.push(id);
    }
    gateways::disconnect(state, &removals);
    for id in removals {
        state.resources.remove(&format!("{GATEWAY}{id}"));
    }
    install(state, row, next);
    Ok(None)
}
