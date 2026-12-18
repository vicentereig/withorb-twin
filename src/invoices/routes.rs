use super::*;
use hyper::Method;

pub fn register(routes: &mut Routes) -> Result<()> {
    for (method, path) in [
        (Method::POST, "/invoice_line_items"),
        (Method::POST, "/invoices"),
        (Method::GET, "/invoices"),
        (Method::GET, "/invoices/summary"),
        (Method::GET, "/invoices/upcoming"),
        (Method::GET, "/invoices/{invoice_id}"),
        (Method::PUT, "/invoices/{invoice_id}"),
        (
            Method::DELETE,
            "/invoices/{invoice_id}/invoice_line_items/{line_item_id}",
        ),
        (Method::POST, "/invoices/{invoice_id}/issue"),
        (Method::POST, "/invoices/summary/{invoice_id}/issue"),
        (
            Method::POST,
            "/invoices/{invoice_id}/regenerate_invoice_pdf",
        ),
        (
            Method::POST,
            "/invoices/{invoice_id}/reset_hosted_invoice_url",
        ),
    ] {
        routes.add(method, path, handle)?;
    }
    Ok(())
}
fn missing() -> Reply {
    http::problem(404, "resource-not-found", "Invoice resource not found")
}
fn handle(input: &Input, state: &mut State) -> Result<Reply> {
    Ok(dispatch(input, state).unwrap_or_else(|_| {
        http::problem(400, "constraint-violation", "Invalid invoice operation")
    }))
}
fn metadata(doc: &mut Value, body: &Value) {
    if let Some(fields) = body.get("metadata") {
        if let Some(fields) = fields.as_object() {
            for (k, v) in fields {
                if v.is_null() {
                    doc["metadata"].as_object_mut().unwrap().remove(k);
                } else {
                    doc["metadata"][k] = v.clone();
                }
            }
        } else {
            doc["metadata"] = json!({});
        }
    }
}
fn edit(
    doc: &mut Value,
    settings: &mut Value,
    body: &Value,
    c: &Value,
    now: Instant,
) -> Result<()> {
    metadata(doc, body);
    if doc["status"] != "draft" {
        ensure!(
            body.as_object()
                .context("update")?
                .keys()
                .all(|k| k == "metadata")
        );
        return Ok(());
    }
    let cal = calendar(c)?;
    ensure!(body["net_terms"].is_null() || body["due_date"].is_null());
    if let Some(date) = body["due_date"].as_str() {
        doc["due_date"] = Value::Null;
        settings["due_date"] = json!(cal.parse(date)?);
        settings["net_terms"] = Value::Null;
        settings["override_terms"] = json!(true);
    } else if !body["net_terms"].is_null() {
        let n = subscriptions::whole_number(&body["net_terms"])?;
        cal.days(now, n.saturating_sub(1))?;
        settings["due_date"] = Value::Null;
        settings["net_terms"] = json!(n);
        settings["override_terms"] = json!(true);
    }
    if let Some(flag) = body["auto_collection"].as_bool() {
        settings["override_collection"] = json!(true);
        doc["auto_collection"]["enabled"] = json!(flag);
    }
    if let Some(date) = body["invoice_date"].as_str() {
        ensure!(doc["invoice_source"] == "one_off");
        let at = cal.parse(date)?;
        ensure!(at <= cal.months(now, 12)?);
        doc["invoice_date"] = json!(at);
        timing(doc, at, doc["will_auto_issue"] == true);
    }
    Ok(())
}
fn create(state: &mut State, body: &Value, cfg: &Config) -> Result<Reply> {
    let Some(c) = customers::resolve(
        state,
        body["customer_id"].as_str(),
        body["external_customer_id"].as_str(),
    ) else {
        return Ok(missing());
    };
    let currency = body["currency"].as_str().context("currency")?;
    ensure!(
        customers::is_currency(currency) && (c["currency"].is_null() || c["currency"] == currency)
    );
    let cal = calendar(&c)?;
    let alias = body["external_billing_entity_id"].as_str();
    let mut entity = body["billing_entity_id"].as_str();
    if entity.is_none() && alias.is_none() {
        entity = c["billing_entity_id"].as_str().or_else(|| {
            state
                .resources
                .get("seller.default")
                .and_then(Value::as_str)
        });
    }
    let seller = customers::sellers::resolve(state, entity, alias)
        .filter(|e| e["status"] == "active")
        .context("seller")?["id"]
        .clone();
    let i = state.allocate("inv")?;
    let mut doc = draft(&i, state.now(), state.now(), &c, currency, body);
    doc["billing_entity_id"] = seller;
    doc["invoice_number"] = reserved_number(state, 1)?;
    commit_numbers(state, 1)?;
    let mut settings = json!({"net_terms":cfg.settings["net_terms"],"discount":body["discount"]});
    if body["memo"].is_null() {
        doc["memo"] = cfg.memo(state, &doc, &Value::Null);
        settings["inherit_memo"] = json!(true);
    }
    edit(&mut doc, &mut settings, body, &c, state.now())?;
    for l in array(&body["line_items"]) {
        let line = lines::manual(state, &doc, l, &cal)?;
        doc["line_items"].as_array_mut().unwrap().push(line);
    }
    lines::recalculate(&mut doc, &settings)?;
    state.resources.insert(meta(&i), settings);
    if doc["will_auto_issue"] == true && instant(&doc["invoice_date"])? <= state.now() {
        auto_issue(state, &mut doc, cfg)?;
    }
    crate::alerts::producers::invoice_date(state, &doc)?;
    state.resources.insert(key(&i), doc.clone());
    Ok(http::json(201, doc))
}

fn project(input: &Input, mut doc: Value) -> Value {
    let fields = doc.as_object_mut().unwrap();
    fields.remove("is_payable_now");
    if input.operation.ends_with("summary") {
        for k in [
            "line_items",
            "hidden_line_item_count",
            "subtotal",
            "minimum",
            "minimum_amount",
            "maximum",
            "maximum_amount",
            "discount",
            "discounts",
        ] {
            fields.remove(k);
        }
    } else if input.param("include_zero_quantity_line_items") == Some("false") {
        let lines = doc["line_items"].as_array_mut().unwrap();
        let n = lines.len();
        lines.retain(|l| {
            decimal(&l["quantity"]).is_ok_and(|q| q != Amount::default())
                || array(&l["adjustments"])
                    .iter()
                    .any(|a| a["adjustment_type"] == "minimum" && a["is_invoice_level"] == false)
        });
        doc["hidden_line_item_count"] = json!(n - lines.len());
    }
    doc
}

fn read(input: &Input, doc: Value, now: Instant) -> Reply {
    let mut reply = http::json(200, project(input, doc));
    if input
        .headers
        .get("orb-cache-control")
        .is_some_and(|h| h == "cache")
    {
        reply = reply.header("orb-cache-updated-at", &now.to_rfc3339());
    }
    reply
}
fn matches_filter(input: &Input, doc: &Value, c: &Value, now: Instant) -> Result<bool> {
    for (k, v) in [
        ("customer_id", &c["id"]),
        ("external_customer_id", &c["external_customer_id"]),
        ("subscription_id", &doc["subscription"]["id"]),
    ] {
        if input.param(k).is_some_and(|s| v != s) {
            return Ok(false);
        }
    }
    if input
        .param("is_recurring")
        .is_some_and(|s| (s == "true") == doc["subscription"].is_null())
    {
        return Ok(false);
    }
    for k in ["status", "billing_entity_id"] {
        let list = format!("{k}[]");
        if let Some(v) = input.param(k) {
            if doc[k] != v {
                return Ok(false);
            }
        } else if let Some(ids) = input.query.get(&list) {
            if !ids.iter().any(|s| doc[k] == *s) {
                return Ok(false);
            }
        } else if k == "status" && !matches!(doc[k].as_str(), Some("paid" | "issued" | "synced")) {
            return Ok(false);
        }
    }
    let cal = calendar(c)?;
    for (k, values) in &input.query {
        let value = &values[0];
        let field = k.split('[').next().unwrap();
        let cmp = match field {
            "amount" => number(&doc["total"])?.cmp(&Decimal::from_str_exact(value)?),
            "invoice_date" => instant(&doc["invoice_date"])?.cmp(&value.parse()?),
            "due_date" => {
                if doc["due_date"].is_null() {
                    return Ok(false);
                }
                cal.date(instant(&doc["due_date"])?)?.cmp(&value.parse()?)
            }
            "due_date_window" => {
                let (n, suffix) = value
                    .split_at_checked(value.len().checked_sub(1).context("window")?)
                    .context("window")?;
                let count = n.parse::<u32>()?;
                let from = match suffix {
                    "m" => cal.months(now, -i64::from(count))?,
                    "d" => now
                        .checked_sub_signed(TimeDelta::days(count.into()))
                        .context("window")?,
                    _ => anyhow::bail!("window"),
                };
                if doc["due_date"].is_null() || !(from..=now).contains(&instant(&doc["due_date"])?)
                {
                    return Ok(false);
                }
                continue;
            }
            _ => continue,
        };
        let ok = if k.ends_with("[lt]") {
            cmp.is_lt()
        } else if k.ends_with("[gt]") {
            cmp.is_gt()
        } else if k.ends_with("[lte]") {
            cmp.is_le()
        } else if k.ends_with("[gte]") {
            cmp.is_ge()
        } else {
            cmp.is_eq()
        };
        if !ok {
            return Ok(false);
        }
    }
    Ok(true)
}
fn list(input: &Input, state: &State) -> Result<Reply> {
    let (limit, after) = match input.page_window() {
        Ok(p) => p,
        Err(r) => return Ok(r),
    };
    let mut docs = vec![];
    for (k, d) in &state.resources {
        if !k.starts_with(PREFIX) || d["invoice_date"].is_null() {
            continue;
        }
        let Some(c) = customers::billing_read_owner(state, d) else {
            continue;
        };
        if !matches_filter(input, d, &c, state.now())? {
            continue;
        }
        let field = input.param("date_type").unwrap_or("invoice_date");
        let date = if d[field].is_null() {
            instant(&d["invoice_date"])?
        } else {
            instant(&d[field])?
        };
        let position = (date, id(d).to_owned());
        if after.as_ref().is_none_or(|a| position < *a) {
            docs.push((position, d));
        }
    }
    docs.sort_by(|a, b| b.0.cmp(&a.0));
    let more = docs.len() > limit;
    docs.truncate(limit);
    let next = if more {
        Some(input.token(&docs[limit - 1].0)?)
    } else {
        None
    };
    let data = docs
        .into_iter()
        .map(|(_, d)| project(input, d.clone()))
        .collect::<Vec<_>>();
    Ok(http::json(
        200,
        json!({"data":data,"pagination_metadata":{"has_more":more,"next_cursor":next}}),
    ))
}
fn dispatch(input: &Input, state: &mut State) -> Result<Reply> {
    let body = input.body.as_ref().unwrap_or(&Value::Null);
    let cfg = Config::request(input);
    let now = state.now();
    match input.operation {
        "create-invoice" => return create(state, body, &cfg),
        "list-invoices" | "list-invoices-summary" => return list(input, state),
        "fetch-upcoming-invoice" => {
            let Some(sub) = subscriptions::load(
                state,
                input.param("subscription_id").context("subscription")?,
            )?
            else {
                return Ok(missing());
            };
            let schedule = recurring::Schedule::new(state, &sub, &cfg)?;
            let Some((&k, g)) = schedule.groups.iter().find(|((at, _, _), _)| *at > now) else {
                return Ok(missing());
            };
            let mut doc = schedule.render(k, g, false, None)?.doc;
            doc["target_date"] = doc.as_object_mut().unwrap().remove("invoice_date").unwrap();
            return Ok(read(input, doc, now));
        }
        _ => {}
    }
    let i = input
        .params
        .get("invoice_id")
        .map(String::as_str)
        .or(body["invoice_id"].as_str())
        .context("invoice")?;
    let Some(mut doc) = state
        .resources
        .get(&key(i))
        .filter(|v| !v["invoice_date"].is_null())
        .cloned()
    else {
        return Ok(missing());
    };
    if input.operation == "fetch-invoice" {
        return Ok(match customers::billing_read_owner(state, &doc) {
            Some(_) => read(input, doc, now),
            None => missing(),
        });
    }
    let Some(c) = owner(state, &doc) else {
        return Ok(missing());
    };
    let mut settings = state
        .resources
        .get(&meta(i))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let mut result = None;
    match input.operation {
        "update-invoice" => edit(&mut doc, &mut settings, body, &c, now)?,
        "create-invoice-line-item" => {
            ensure!(doc["status"] == "draft");
            let line = lines::manual(state, &doc, body, &calendar(&c)?)?;
            if !settings["discount"].is_null() {
                // This endpoint supplies a total. The derived unit rate can
                // be a repeating decimal, so keep the input for later edits.
                settings["manual_totals"][id(&line)] = body["amount"].clone();
            }
            doc["line_items"].as_array_mut().unwrap().push(line);
            lines::recalculate(&mut doc, &settings)?;
            result = Some(http::json(
                201,
                array(&doc["line_items"]).last().unwrap().clone(),
            ));
        }
        "delete-invoice-line-item" => {
            ensure!(doc["status"] == "draft");
            let line = &input.params["line_item_id"];
            let Some(index) = array(&doc["line_items"]).iter().position(|l| id(l) == line) else {
                return Ok(missing());
            };
            ensure!(line.starts_with("manual_"));
            doc["line_items"].as_array_mut().unwrap().remove(index);
            if let Some(totals) = settings
                .get_mut("manual_totals")
                .and_then(Value::as_object_mut)
            {
                totals.remove(line);
            }
            lines::recalculate(&mut doc, &settings)?;
            result = Some(http::json(204, Value::Null));
        }
        "issue-invoice" | "issue-invoice-summary" => {
            ensure!(
                doc["status"] == "draft"
                    && doc["will_auto_issue"] == false
                    && instant(&doc["eligible_to_issue_at"])? <= now
            );
            ensure!(
                body["synchronous"] != true
                    || array(&doc["line_items"])
                        .iter()
                        .all(|l| l["price"]["price_type"] == "fixed_price")
            );
            issue(state, &mut doc, &cfg)?;
            if body["synchronous"] == true {
                crate::providers::synchronous(state, &mut doc, input.providers)?;
            }
        }
        "regenerate-invoice-pdf" => {
            ensure!(doc["status"] != "draft" && !doc["invoice_pdf"].is_null());
            state
                .resources
                .entry(format!("invoice.pdfs.{i}"))
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .unwrap()
                .push(doc["invoice_pdf"].clone());
            doc["invoice_pdf"] = opaque(state, "pdf")?;
            // Keep issuance evidence immutable. The local PDF stand-in pairs
            // each new URL with the seller and memo at regeneration time.
            let seller =
                customers::sellers::resolve(state, doc["billing_entity_id"].as_str(), None);
            let memo = if settings["inherit_memo"] == true {
                cfg.memo(state, &doc, &Value::Null)
            } else {
                doc["memo"].clone()
            };
            let render = json!({"pdf":doc["invoice_pdf"],"seller":seller,"memo":memo});
            state
                .resources
                .entry(format!("invoice.rendered_sellers.{i}"))
                .or_insert_with(|| json!([]))
                .as_array_mut()
                .unwrap()
                .push(render);
        }
        "reset-hosted-invoice-url" => rotate(state, &mut doc)?,
        _ => return Ok(missing()),
    }
    if doc["status"] == "draft" {
        let mut prior = state.resources[&key(i)].clone();
        prior["net_terms"] =
            state.resources.get(&meta(i)).unwrap_or(&Value::Null)["net_terms"].clone();
        let mut current = doc.clone();
        current["net_terms"] = settings["net_terms"].clone();
        crate::alerts::producers::edited(
            state,
            "invoice",
            &prior,
            &current,
            &[
                "metadata",
                "net_terms",
                "due_date",
                "line_items",
                "discounts",
                "minimum",
                "maximum",
                "amount_due",
                "subtotal",
                "total",
            ],
        )?;
    }
    state.resources.insert(meta(i), settings);
    state.resources.insert(key(i), doc.clone());
    Ok(result.unwrap_or_else(|| http::json(200, project(input, doc))))
}
