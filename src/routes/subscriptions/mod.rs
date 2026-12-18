//! Catalog-backed commands. The dispatcher discards the entire working state
//! (including inline catalog rows, alias bindings and allocated IDs) on failure.
use super::*;
use orb_twin::{
    customers, invoices,
    subscriptions::{
        billing::{Billing, Offline},
        *,
    },
};
use rust_decimal::Decimal;
use std::str::FromStr;
mod changes;
mod coupons;
mod intervals;
mod migrations;
mod pending;
mod preview;
mod terms;

pub(super) fn register(routes: &mut Routes) -> anyhow::Result<()> {
    for path in ["/coupons", "/migrations", "/subscription_changes"] {
        routes.add(Method::GET, path, handle)?;
        if path != "/subscription_changes" {
            routes.add(Method::POST, path, handle)?;
        }
    }
    for path in [
        "/coupons/{coupon_id}",
        "/coupons/{coupon_id}/subscriptions",
        "/migrations/{migration_id}",
        "/migrations/{migration_id}/subscriptions",
        "/plans/{plan_id}/migrations",
        "/plans/{plan_id}/migrations/{migration_id}",
        "/subscription_changes/{subscription_change_id}",
    ] {
        routes.add(Method::GET, path, handle)?;
    }
    for path in [
        "/coupons/{coupon_id}/archive",
        "/migrations/{migration_id}/cancel",
        "/plans/{plan_id}/migrations/{migration_id}/cancel",
        "/subscription_changes/{subscription_change_id}/apply",
        "/subscription_changes/{subscription_change_id}/cancel",
    ] {
        routes.add(Method::POST, path, handle)?;
    }
    let base = "/subscriptions/{subscription_id}";
    for path in [
        "/subscriptions",
        "/subscriptions/summary",
        base,
        "/subscriptions/{subscription_id}/schedule",
    ] {
        routes.add(Method::GET, path, handle)?;
    }
    routes.add(Method::POST, "/subscriptions", handle)?;
    routes.add(Method::PUT, base, handle)?;
    for action in [
        "redeem_coupon",
        "cancel",
        "price_intervals",
        "schedule_plan_change",
        "trigger_phase",
        "unschedule_cancellation",
        "unschedule_fixed_fee_quantity_updates",
        "unschedule_pending_plan_changes",
        "update_fixed_fee_quantity",
        "update_trial",
    ] {
        routes.add(Method::POST, &format!("{base}/{action}"), handle)?;
    }
    Ok(())
}

fn handle(input: &Input, state: &mut State) -> anyhow::Result<Reply> {
    match execute(input, state) {
        Ok(mut reply) => {
            let dry_run = input.method == Method::POST
                && input
                    .headers
                    .get("dry-run")
                    .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"true"));
            preview::disposable_ids(&mut reply.body, dry_run);
            Ok(reply)
        }
        Err(Invalid(k)) => Ok(http::validation(k)),
        Err(Missing) => Ok(http::problem(
            404,
            "resource-not-found",
            "Subscription not found",
        )),
        Err(Error::Internal(e)) => Err(e),
    }
}

fn optional_whole_number(row: &Value, field: &'static str) -> Result<Option<u64>> {
    let value = &row[field];
    if value.is_null() {
        return Ok(None);
    }
    whole_number(value).map(Some).map_err(|_| Invalid(field))
}

fn settings(body: &Value, plan: &Value, customer: &Value) -> Result<Value> {
    let mut defaults = json!({"net_terms":optional_whole_number(plan, "net_terms")?.unwrap_or(0),
        "default_invoice_memo":plan["default_invoice_memo"],"auto_collection":customer["auto_collection"],
        "auto_issuance":null,"invoicing_threshold":null});
    update_settings(&mut defaults, body)?;
    Ok(defaults)
}
fn update_settings(settings: &mut Value, body: &Value) -> Result<()> {
    for (field, v) in settings.as_object_mut().unwrap() {
        if let Some(value) = body.get(field) {
            if field == "net_terms" {
                if let Some(days) = optional_whole_number(body, "net_terms")? {
                    *v = json!(days);
                }
                continue;
            }
            if field == "invoicing_threshold"
                && !value.is_null()
                && value
                    .as_str()
                    .and_then(|s| Decimal::from_str(s).ok())
                    .is_none_or(|v| v <= Decimal::ZERO)
            {
                return Err(Invalid("invoicing_threshold"));
            }
            *v = value.clone();
        }
    }
    Ok(())
}
fn seller(state: &State, body: &Value, customer: &Value, plan: &Value) -> Result<Value> {
    let mut id = body["billing_entity_id"].as_str();
    let alias = body["external_billing_entity_id"].as_str();
    if id.is_none() && alias.is_none() {
        id = customer["billing_entity_id"]
            .as_str()
            .or(plan["billing_entity_id"].as_str())
            .or_else(|| {
                state
                    .resources
                    .get("seller.default")
                    .and_then(Value::as_str)
            });
    }
    let entity = customers::sellers::resolve(state, id, alias)
        .filter(|r| r["status"] == "active")
        .ok_or(Invalid("billing_entity_id"))?;
    Ok(entity["id"].clone())
}
fn calendar(s: &Subscription) -> Result<Calendar> {
    Ok(Calendar::new(&s.zone)?)
}
fn parse(cal: &Calendar, v: &Value) -> Result<Instant> {
    cal.parse(v.as_str().ok_or(Invalid("date"))?)
        .map_err(|_| Invalid("date"))
}
fn create(
    input: &Input,
    state: &mut State,
    book: &mut Catalog,
    body: &Value,
    fixture: Option<&str>,
) -> Result<Subscription> {
    let (id, alias) = (
        body["customer_id"].as_str(),
        body["external_customer_id"].as_str(),
    );
    if id.is_some() == alias.is_some() {
        return Err(Invalid("customer_id"));
    }
    let customer = customers::resolve(state, id, alias).ok_or(Invalid("customer_id"))?;
    let owner = required(&customer, "id")?.to_owned();
    if state
        .resources
        .iter()
        .filter(|(k, r)| k.starts_with(PREFIX) && r["customer"]["id"] == owner)
        .count()
        >= 100
    {
        return Err(Invalid("customer_id"));
    }
    let (plan, phases) = if fixture.is_some() {
        (Value::Null, vec![])
    } else {
        book.subscription_plan(body)?
    };
    let currency = if fixture.is_some() {
        required(body, "currency")?
    } else {
        required(&plan, "invoicing_currency")?
    };
    if [&body["currency"], &customer["currency"]]
        .iter()
        .any(|v| !v.is_null() && *v != currency)
    {
        return Err(Invalid("currency"));
    }
    let zone = required(&customer, "timezone")?.to_owned();
    let cal = Calendar::new(&zone)?;
    let start = if body["start_date"].is_null() {
        cal.days(state.now(), 0)?
    } else {
        parse(&cal, &body["start_date"])?
    };
    let end = if body["end_date"].is_null() {
        None
    } else {
        Some(parse(&cal, &body["end_date"])?)
    };
    if end.is_some_and(|e| e <= start) || fixture.is_some() && end.is_none() {
        return Err(Invalid("end_date"));
    }
    let mut meta = json!({});
    metadata(&mut meta, body);
    let mut s = Subscription {
        id: match fixture {
            Some(id) => id.to_owned(),
            None => state.allocate("sub")?,
        },
        created_at: state.now(),
        customer: json!({"id":owner}),
        zone,
        currency: currency.to_owned(),
        end,
        name: body["name"]
            .as_str()
            .or(plan["name"].as_str())
            .filter(|n| !n.trim().is_empty())
            .ok_or(Invalid("name"))?
            .to_owned(),
        billing_entity_id: seller(state, body, &customer, &plan)?,
        metadata: meta["metadata"].take(),
        assignments: vec![],
        intervals: vec![],
    };
    let mut ctx = Command {
        input,
        state,
        book,
        cal,
        customer: &customer,
    };
    ctx.assign(&mut s, body, start, plan, &phases)?;
    if let Some(id) = fixture {
        s.assignments[0].id = format!("contract_{id}");
        s.created_at = start;
        s.assignments[0].created_at = start
    }
    Ok(s)
}

struct Command<'a, 'b> {
    input: &'a Input<'b>,
    state: &'a mut State,
    book: &'a mut Catalog,
    cal: Calendar,
    customer: &'a Value,
}
fn execute(input: &Input, state: &mut State) -> Result<Reply> {
    let body = input.body.as_ref().unwrap_or(&Value::Null);
    let config = input.providers.get("subscriptions").unwrap_or(&Value::Null);
    let mut book: Catalog = state
        .resources
        .get("catalog")
        .cloned()
        .map(serde_json::from_value)
        .transpose()
        .map_err(anyhow::Error::from)?
        .unwrap_or_default();
    for contract in array(&config["contracts"]) {
        let id = required(contract, "id")?;
        let key = format!("{PREFIX}{id}");
        if !state.resources.contains_key(&key)
            && customers::resolve(
                state,
                contract["customer_id"].as_str(),
                contract["external_customer_id"].as_str(),
            )
            .is_some()
        {
            let row = create(input, state, &mut book, contract, Some(id))?;
            state.resources.insert(key, json!(row));
        }
    }
    let now = state.now();
    let op = input.operation;
    if op.contains("migration") {
        return migrations::handle(input, state, &book, body);
    }
    if op.contains("subscription-change") {
        return pending::handle(input, state, book, body);
    }
    if op.contains("coupon") && op != "redeem-coupon" {
        return coupons::handle(input, state, body);
    }
    if matches!(op, "list-subscriptions" | "list-subscriptions-summary") {
        return list(input, state);
    }
    if op == "fetch-subscription" {
        let row = state
            .resources
            .get(&format!("{PREFIX}{}", input.params["subscription_id"]))
            .filter(|row| row.get("assignments").is_some())
            .ok_or(Missing)?;
        let customer = customers::billing_read_owner(state, row).ok_or(Missing)?;
        let s = Subscription::from_record(row)?;
        return Ok(http::json(200, live(state, &s, customer, false)?));
    }
    let creating = op == "create-subscription";
    let before = if creating {
        None
    } else {
        Some(load(state, &input.params["subscription_id"])?.ok_or(Missing)?)
    };
    let mut s = if let Some(row) = &before {
        row.clone()
    } else {
        create(input, state, &mut book, body, None)?
    };
    let customer = customers::resolve(state, s.customer["id"].as_str(), None).ok_or(Missing)?;
    if op == "fetch-subscription-schedule" {
        let mut rows = vec![];
        for (i, a) in s.assignments.iter().enumerate() {
            if bound(input, "start_date", a.start)? {
                rows.push(s.schedule(i))
            }
        }
        let mut reply = input.page(rows)?;
        if let Some(data) = reply.body["data"].as_array_mut() {
            for row in data {
                row.as_object_mut().unwrap().remove("id");
            }
        }
        return Ok(reply);
    }
    if pending_id(state, &s.id).is_some() {
        return Err(Invalid("pending_subscription_change"));
    }
    let stage = match header(input, "create-pending-subscription-change")?.as_str() {
        "true"
            if matches!(
                op,
                "create-subscription"
                    | "schedule-plan-change"
                    | "trigger-phase"
                    | "update-fixed-fee-quantity"
                    | "update-trial"
                    | "add-edit-price-intervals"
            ) =>
        {
            true
        }
        "false" => false,
        _ => return Err(Invalid("Create-Pending-Subscription-Change")),
    };
    if s.assignments[0].plan.is_null() && op != "add-edit-price-intervals" {
        return Err(Invalid("plan_id"));
    }
    if !creating {
        let cal = calendar(&s)?;
        let mut ctx = Command {
            input,
            state,
            book: &mut book,
            cal,
            customer: &customer,
        };
        match op {
            "update-subscription" => {
                let mut meta = json!({"metadata":s.metadata});
                metadata(&mut meta, body);
                s.metadata = meta["metadata"].take();
                let i = s.index(now);
                update_settings(&mut s.assignments[i].settings, body)?;
            }
            "redeem-coupon" => {}
            "add-edit-price-intervals" => ctx.edit(&mut s, body)?,
            "update-fixed-fee-quantity" | "unschedule-fixed-fee-quantity" => {
                ctx.quantity(&mut s, body)?
            }
            _ => ctx.change(&mut s, body)?,
        }
    }
    coupons::prepare(state, &mut s, op, body)?;
    validate(&mut s).map_err(Invalid)?;
    Offline(&config["billing"])
        .reconcile(
            state,
            before.as_ref(),
            &s,
            body["allow_invoice_credit_or_void"] != false,
        )
        .map_err(|_| Invalid("billing"))?;
    let mut customer = customer;
    if creating {
        customer["currency"] = json!(s.currency);
    }
    let mut response = s
        .render(customer, now, false)
        .map_err(|_| Invalid("billing_cycle"))?;
    let mode = preview::mode(input)?;
    let diff = invoices::InvoiceDiff::project(
        state,
        before.as_ref(),
        &s,
        &response,
        &invoices::Config::request(input),
        body["allow_invoice_credit_or_void"] != false,
    )
    .map_err(|_| Invalid("billing"))?;
    let charges = diff.resources();
    if stage {
        coupons::reconcile(state, before.as_ref(), &s)?;
        pending::stage(input, state, &book, &s, &mut response, &charges, creating)?;
    } else {
        commit(state, book, before.as_ref(), &s)?;
        diff.apply(state)?;
        // Credits and invoice settlement can change the payer's balance.
        // Return the same customer snapshot as a read after this mutation.
        response["customer"] =
            customers::resolve(state, s.customer["id"].as_str(), None).ok_or(Missing)?;
    }
    preview::include(&mut response, charges, mode);
    Ok(http::json(if creating { 201 } else { 200 }, response))
}

fn header(input: &Input, name: &'static str) -> Result<String> {
    let mut headers = input.headers.get_all(name).iter();
    let value = headers
        .next()
        .map(|v| v.to_str())
        .transpose()
        .map_err(|_| Invalid(name))?;
    if headers.next().is_some() {
        return Err(Invalid(name));
    }
    Ok(value.unwrap_or("false").to_ascii_lowercase())
}

fn commit(
    state: &mut State,
    book: Catalog,
    before: Option<&Subscription>,
    s: &Subscription,
) -> Result<()> {
    if before.is_none() {
        let owner = required(&s.customer, "id")?;
        if state
            .resources
            .iter()
            .filter(|(k, r)| k.starts_with(PREFIX) && r["customer"]["id"] == owner)
            .count()
            >= 100
        {
            return Err(Invalid("customer_id"));
        }
        let customer = state
            .resources
            .get_mut(&format!("customer.row.{owner}"))
            .ok_or(Missing)?;
        if !customer["currency"].is_null() && customer["currency"] != s.currency {
            return Err(Invalid("currency"));
        }
        customer["currency"] = json!(s.currency);
    }
    let updates = coupons::reconcile(state, before, s)?;
    state.resources.extend(updates);
    state
        .resources
        .insert(format!("{PREFIX}{}", s.id), json!(s));
    state.resources.insert("catalog".into(), json!(book));
    orb_twin::alerts::producers::terms(state, before, s)?;
    Ok(())
}

fn live(state: &State, s: &Subscription, customer: Value, summary: bool) -> Result<Value> {
    let mut row = s.render(customer, state.now(), summary)?;
    if !summary && let Some(id) = pending_id(state, &s.id) {
        row["pending_subscription_change"] = json!({"id":id});
    }
    Ok(row)
}

fn page(input: &Input, rows: Vec<Value>, remove: &[&str]) -> Result<Reply> {
    let mut reply = input.page(rows)?;
    if let Some(data) = reply.body["data"].as_array_mut() {
        for row in data {
            for key in remove {
                row.as_object_mut().unwrap().remove(*key);
            }
        }
    }
    Ok(reply)
}

fn bound(input: &Input, field: &'static str, at: Instant) -> Result<bool> {
    for op in ["gt", "gte", "lt", "lte"] {
        if let Some(v) = input.param(&format!("{field}[{op}]")) {
            let t = v.parse::<Instant>().map_err(|_| Invalid(field))?;
            if !match op {
                "gt" => at > t,
                "gte" => at >= t,
                "lt" => at < t,
                _ => at <= t,
            } {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
fn list(input: &Input, state: &State) -> Result<Reply> {
    let mut rows = vec![];
    for (key, row) in &state.resources {
        if !key.starts_with(PREFIX) || row.get("assignments").is_none() {
            continue;
        }
        let Some(customer) = customers::billing_read_owner(state, row) else {
            continue;
        };
        let s = Subscription::from_record(row)?;
        if !bound(input, "created_at", s.created_at)? {
            continue;
        }
        let result = live(state, &s, customer, input.operation.ends_with("summary"))?;
        let filters = [
            ("customer_id", &result["customer"]["id"]),
            (
                "external_customer_id",
                &result["customer"]["external_customer_id"],
            ),
            ("plan_id", &result["plan"]["id"]),
            ("external_plan_id", &result["plan"]["external_plan_id"]),
            ("billing_entity_id", &s.billing_entity_id),
            ("status", &result["status"]),
        ];
        if filters.iter().all(|(k, v)| {
            [k.to_string(), format!("{k}[]")].iter().all(|name| {
                input
                    .query
                    .get(name)
                    .is_none_or(|values| values.iter().any(|item| *v == item))
            })
        }) {
            rows.push(result);
        }
    }
    Ok(input.page(rows)?)
}
