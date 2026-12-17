//! Persist a projected timeline and only its new inline catalog records.
//! Applying a checkout must never restore the entire catalog as of staging.
use super::*;
use chrono::TimeDelta;
use orb_twin::runtime::JobKind;

const MAPS: [&str; 5] = [
    "items",
    "allocation_items",
    "metric_items",
    "prices",
    "adjustments",
];

pub(super) fn stage(
    input: &Input,
    state: &mut State,
    book: &Catalog,
    s: &Subscription,
    response: &mut Value,
    charges: &Value,
    creating: bool,
) -> Result<()> {
    let body = input.body.as_ref().unwrap_or(&Value::Null);
    let id = state.allocate("change")?;
    let now = state.now();
    let expires = now
        .checked_add_signed(TimeDelta::days(1))
        .ok_or(Invalid("expiration_time"))?;
    let old = state.resources.get("catalog").unwrap_or(&Value::Null);
    let mut catalog = json!(book);
    catalog
        .as_object_mut()
        .unwrap()
        .retain(|key, _| MAPS.contains(&key.as_str()));
    for key in MAPS {
        catalog[key]
            .as_object_mut()
            .unwrap()
            .retain(|id, _| old[key].get(id).is_none());
    }
    response["pending_subscription_change"] = json!({"id":id});
    let mut projected = response.clone();
    projected["changed_resources"] = charges.clone();
    let a = s.assignments.last().ok_or(Missing)?;
    let entry = matches!(
        input.operation,
        "create-subscription" | "schedule-plan-change"
    );
    let detail = json!({"id":id,"status":"pending","applied_at":null,"cancelled_at":null,
        "expiration_time":expires,"subscription":projected,"change_type":input.operation.replace('-',"_"),
        "change_option":body["change_option"],"effective_date":entry.then_some(a.start),
        "billing_cycle_alignment":body["billing_cycle_alignment"],"plan_id":entry.then_some(&a.plan["id"])});
    state.resources.insert(format!("{CHANGE}{id}"),json!({"detail":detail,"created_at":now,
        "terms":s,"catalog":catalog,"creating":creating,"corrections":body["allow_invoice_credit_or_void"]!=false}));
    state.schedule(expires, -20, &id, None, JobKind::ExpireSubscriptionChange)?;
    Ok(())
}

fn merge(book: Catalog, delta: &Value) -> Result<Catalog> {
    for p in delta["prices"].as_object().unwrap().values() {
        if let Some(item) = p["row"]["item"]["id"].as_str()
            && book
                .items
                .get(item)
                .is_some_and(|row| !row["archived_at"].is_null())
        {
            return Err(Invalid("item_id"));
        }
        if let Some(alias) = p["row"]["external_price_id"].as_str()
            && book.price_by_alias(alias).is_some()
        {
            return Err(Invalid("external_price_id"));
        }
    }
    let mut data = json!(book);
    for key in MAPS {
        for (id, v) in delta[key].as_object().unwrap() {
            if data[key].get(id).is_some() && data[key][id] != *v {
                return Err(Invalid("catalog"));
            }
            data[key][id] = v.clone();
        }
    }
    Ok(serde_json::from_value(data).map_err(anyhow::Error::from)?)
}

fn list(input: &Input, state: &State) -> Result<Reply> {
    let customer = customers::resolve(
        state,
        input.param("customer_id"),
        input.param("external_customer_id"),
    )
    .ok_or(Invalid("customer_id"))?;
    let mut rows = vec![];
    for (key, row) in &state.resources {
        let d = &row["detail"];
        if !key.starts_with(CHANGE)
            || row["terms"]["customer"]["id"] != customer["id"]
            || d["status"] != input.param("status").unwrap_or("pending")
        {
            continue;
        }
        let sub = if row["creating"] == true && d["status"] != "applied" {
            Value::Null
        } else {
            row["terms"]["id"].clone()
        };
        rows.push(json!({"created_at":row["created_at"],"id":d["id"],"status":d["status"],"applied_at":d["applied_at"],
            "cancelled_at":d["cancelled_at"],"expiration_time":d["expiration_time"],"subscription_id":sub}));
    }
    page(input, rows, &["created_at"])
}

pub(super) fn handle(
    input: &Input,
    state: &mut State,
    book: Catalog,
    body: &Value,
) -> Result<Reply> {
    if input.operation == "list-subscription-changes" {
        return list(input, state);
    }
    let key = format!("{CHANGE}{}", input.params["subscription_change_id"]);
    let mut row = state.resources.remove(&key).ok_or(Missing)?;
    let owner = required(&row["terms"]["customer"], "id")?;
    let customer = customers::resolve(state, Some(owner), None).ok_or(Missing)?;
    let mut d = row["detail"].take();
    if input.method == Method::GET {
        if !d["subscription"].is_null() && input.headers.contains_key("include-changed-resources") {
            let charges = d["subscription"]["changed_resources"].take();
            preview::include(&mut d["subscription"], charges, preview::mode(input)?);
        }
        return Ok(http::json(200, d));
    }
    if d["status"] != "pending"
        || parse(&Calendar::new("UTC")?, &d["expiration_time"])? <= state.now()
    {
        return Err(Invalid("status"));
    }
    if input.operation == "cancel-subscription-change" {
        d["status"] = json!("cancelled");
        d["cancelled_at"] = json!(state.now());
        d["subscription"] = Value::Null;
    } else {
        let s = Subscription::from_record(&row["terms"])?;
        let before = load(state, &s.id)?;
        if before.is_none() != (row["creating"] == true) || customer["timezone"] != s.zone {
            return Err(Invalid("subscription_id"));
        }
        let book = merge(book, &row["catalog"])?;
        let config = input.providers.get("subscriptions").unwrap_or(&Value::Null);
        Offline(&config["billing"])
            .reconcile(state, before.as_ref(), &s, row["corrections"] == true)
            .map_err(|_| Invalid("billing"))?;
        let response = s.render(customer, state.now(), false)?;
        let diff = invoices::InvoiceDiff::project(
            state,
            before.as_ref(),
            &s,
            &response,
            &invoices::Config::request(input),
            row["corrections"] == true,
        )
        .map_err(|_| Invalid("billing"))?;
        let charges = diff.resources();
        commit(state, book, before.as_ref(), &s)?;
        diff.apply(state)?;
        let charges = preview::post(input, state, &s, &charges, body)?;
        let customer = customers::resolve(state, s.customer["id"].as_str(), None).ok_or(Missing)?;
        d["subscription"] = s.render(customer, state.now(), false)?;
        d["subscription"]["changed_resources"] = charges;
        d["status"] = json!("applied");
        d["applied_at"] = json!(state.now());
    }
    state.cancel_terms_jobs(&input.params["subscription_change_id"]);
    row["catalog"] = Value::Null;
    row["detail"] = d.clone();
    state.resources.insert(key, row);
    if !d["subscription"].is_null() && input.headers.contains_key("include-changed-resources") {
        let charges = d["subscription"]["changed_resources"].take();
        preview::include(&mut d["subscription"], charges, preview::mode(input)?);
    }
    Ok(http::json(200, d))
}
