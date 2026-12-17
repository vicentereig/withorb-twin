use super::*;
use chrono::TimeDelta;

fn pending(i: &str) -> String {
    format!("payments.pending.{i}")
}
fn schedule(i: &str) -> String {
    format!("payments.schedule.{i}")
}
fn token_failure(i: &str) -> String {
    format!("payments.token_failure.{i}")
}
fn transaction(t: &str) -> String {
    format!("payments.transaction.{t}")
}

pub(super) fn route(
    s: &State,
    doc: &Value,
    c: &Value,
    auto: bool,
    token: Option<&str>,
    cfg: &Value,
) -> Result<Value> {
    ensure!(!tax::external(c) && !crate::providers::handed_off(s, id(doc)?));
    let customer = id(c)?;
    let default = s.resources.get("seller.default").and_then(Value::as_str);
    let seller = doc["billing_entity_id"]
        .as_str()
        .or(default)
        .context("seller")?;
    let mut gateway = customers::gateways::route(s, customer, seller).context("gateway")?;
    let mappings = s.resources.get(&format!("gateway.mappings.{customer}"));
    let mapped =
        mappings.is_some_and(|v| array(v).iter().any(|m| m["billing_entity_id"] == seller));
    if !mapped && c["payment_provider"] == "adyen" {
        gateway = s
            .resources
            .iter()
            .find(|(k, g)| {
                k.starts_with("seller.gateway.")
                    && g["billing_entity_id"] == seller
                    && g["provider_type"] == "adyen"
                    && g["external_account_id"]
                        == c["default_payment_method"]["external_account_id"]
            })
            .map(|(_, g)| g)
            .context("merchant")?;
    }
    let provider = &gateway["provider_type"];
    let account = &gateway["external_account_id"];
    let mapping = mappings.and_then(|v| {
        array(v)
            .iter()
            .find(|m| m["payment_gateway_connection_id"] == gateway["id"])
    });
    let legacy =
        mapping.is_none() && Some(seller) == default && c["payment_provider"] == "stripe_charge";
    let target = if provider == "adyen" {
        &c["id"]
    } else if legacy {
        &c["payment_provider_id"]
    } else {
        mapping.map_or(&Value::Null, |m| &m["provider_customer_id"])
    };
    let provider_cfg = array(&c["payment_configuration"]["payment_providers"])
        .iter()
        .find(|v| v["provider_type"] == *provider)
        .unwrap_or(&Value::Null);
    let token = token.or_else(|| {
        if auto {
            provider_cfg["default_shared_payment_token"].as_str()
        } else {
            None
        }
    });
    ensure!(token.is_none_or(|t| !t.is_empty() && provider == "stripe"));
    ensure!(token.is_some() || legacy || mapping.is_some() || c["payment_provider"] == "adyen");
    let selected = &c["default_payment_method"];
    let method = if token.is_some() {
        None
    } else if provider == "adyen" {
        (selected["provider_type"] == "adyen" && selected["external_account_id"] == *account)
            .then_some(selected)
    } else {
        // A synced method belongs to one account and customer pair.
        let expected = json!([
            if legacy {
                json!("legacy")
            } else {
                account.clone()
            },
            target
        ]);
        let sync = s.resources.get(&format!("gateway.sync.{customer}"));
        s.resources
            .iter()
            .filter(|(k, m)| {
                k.starts_with("customer.payment_method.")
                    && m["customer_id"] == customer
                    && m["provider_type"] == *provider
                    && target.is_string()
                    && sync == Some(&expected)
                    && (!auto
                        || !array(&provider_cfg["excluded_payment_method_types"])
                            .contains(&m["payment_method_type"]))
            })
            .map(|(_, m)| m)
            .max_by_key(|m| {
                (
                    m["id"] == selected["id"],
                    m["external_payment_method_id"] == cfg["default_source"],
                    m["created_at"].as_str(),
                    m["id"].as_str(),
                )
            })
    };
    Ok(
        json!({"connection":gateway["id"],"account":account,"provider":provider,"customer":target,
        "method":method.map(|m|&m["external_payment_method_id"]),"token":token}),
    )
}

pub(super) fn receipt(s: &mut State, doc: &mut Value) -> Result<()> {
    let url = pdf(s)?;
    s.resources
        .insert(format!("payments.receipt.{}", id(doc)?), url.clone());
    if let Some(a) = doc["payment_attempts"]
        .as_array_mut()
        .context("attempts")?
        .iter_mut()
        .find(|a| a["succeeded"] == true)
    {
        a["receipt_pdf"] = url;
    }
    Ok(())
}
pub(super) fn settle(s: &mut State, doc: &mut Value, received: Instant) -> Result<()> {
    let i = id(doc)?.to_owned();
    ensure!(doc["status"] == "issued" || doc["status"] == "synced");
    // Ledger settlement activates gated purchases and rechecks top-ups once.
    s.resources.insert(key(&i), doc.clone());
    *doc = ledger::pay_invoice(s, &i)?;
    doc["payment_received_at"] = json!(received);
    doc["auto_collection"]["next_attempt_at"] = Value::Null;
    receipt(s, doc)
}

pub(super) fn attempt(
    s: &mut State,
    doc: &mut Value,
    cfg: &Value,
    auto: bool,
    token: Option<&str>,
) -> Result<()> {
    let i = id(doc)?.to_owned();
    ensure!(doc["status"] == "issued" && !s.resources.contains_key(&pending(&i)));
    let c = owner(s, doc)?;
    let mut route = route(s, doc, &c, auto, token, cfg)?;
    // A cleared explicit mapping creates a new synthetic Stripe customer
    // at payment time. Never reuse the previous target's synced methods.
    if route["provider"] == "stripe" && route["customer"].is_null() {
        let maps = format!("gateway.mappings.{}", id(&c)?);
        if let Some(index) = s.resources.get(&maps).and_then(|v| {
            array(v)
                .iter()
                .position(|m| m["payment_gateway_connection_id"] == route["connection"])
        }) {
            let customer = json!(s.allocate("cus")?);
            s.resources.get_mut(&maps).context("gateway mapping")?[index]["provider_customer_id"] =
                customer.clone();
            route["customer"] = customer;
        }
    }
    let instrument = route["token"].as_str().or(route["method"].as_str());
    let index = array(&doc["payment_attempts"]).len();
    if auto && let Some(plan) = s.resources.get_mut(&schedule(&i)) {
        plan["route"] = route.clone();
    }
    // Scripts are indexed by invoice attempt, so rollback and replay never
    // consume an additional response. Unscripted instruments fail closed.
    let outcome = instrument
        .and_then(|m| cfg["outcomes"].get(m))
        .and_then(|v| v.get(index))
        .and_then(Value::as_str)
        .unwrap_or("declined");
    ensure!(matches!(outcome, "declined" | "processing" | "succeeded"));
    let t = s.allocate("txn")?;
    let a = s.allocate("attempt")?;
    let now = s.now();
    let attempt = json!({"id":a,"amount":doc["amount_due"],"payment_provider":route["provider"],
        "payment_provider_id":t,"created_at":now,"succeeded":false,"receipt_pdf":null});
    doc["payment_attempts"]
        .as_array_mut()
        .context("attempts")?
        .insert(0, attempt);
    crate::providers::native::charge(s, doc, &route, outcome)?;
    doc["payment_started_at"] = json!(now);
    if auto {
        let ac = &mut doc["auto_collection"];
        ac["num_attempts"] = json!(ac["num_attempts"].as_u64().unwrap_or(0) + 1);
        ac["previously_attempted_at"] = json!(now);
    }
    let record = json!({"asynchronous":outcome=="processing","attempt":a,"invoice":i,"started":now,"automatic":auto,"status":"processing",
        "route":route,"amount":doc["amount_due"]});
    s.resources.insert(transaction(&t), record);
    s.resources.insert(pending(&i), json!(t));
    if outcome == "processing" {
        s.resources.insert(
            format!("gateway.busy.{}", id_string(&route["connection"])?),
            json!(true),
        );
        invoice_event(
            s,
            doc,
            "invoice.payment_processing",
            json!({"payment_provider":route["provider"],"payment_provider_id":t}),
        )?;
    } else {
        finish(s, doc, &t, outcome == "succeeded", now)?;
    }
    Ok(())
}

fn id_string(v: &Value) -> Result<&str> {
    v.as_str().context("gateway connection")
}
fn finish(s: &mut State, doc: &mut Value, t: &str, success: bool, received: Instant) -> Result<()> {
    let i = id(doc)?.to_owned();
    let mut tx = s
        .resources
        .get(&transaction(t))
        .context("transaction")?
        .clone();
    let route = &tx["route"];
    ensure!(
        s.resources.get(&pending(&i)) == Some(&json!(t))
            && doc["status"] == "issued"
            && doc["payment_attempts"][0]["id"] == tx["attempt"]
            && doc["amount_due"] == tx["amount"]
    );
    let mut properties = json!({"payment_provider":route["provider"],"payment_provider_id":t,
        "payment_provider_transaction_id":t});
    let now = s.now();
    if success {
        doc["payment_attempts"][0]["succeeded"] = json!(true);
        settle(s, doc, received)?;
        if route["token"].is_string() {
            properties["shared_payment_token_id"] = route["token"].clone();
        }
        s.resources.insert(format!("payments.application.{i}"),json!({"transaction":t,
            "payment_attempt_id":tx["attempt"],"received":received,"applied":now,"amount":tx["amount"],"route":route}));
        invoice_event(s, doc, "invoice.payment_succeeded", properties)?;
    } else {
        doc["payment_failed_at"] = json!(now);
        if route["token"].is_string() {
            // A one-off token can fail before the first due date or during
            // dunning. Neither a clock wake nor a method change may fall back.
            doc["auto_collection"]["next_attempt_at"] = Value::Null;
            s.resources.insert(token_failure(&i), json!(t));
        } else if tx["automatic"] == true {
            if route["method"].is_string() {
                if !s.resources.contains_key(&schedule(&i)) {
                    let start = at(&tx["started"])?;
                    let mut dates = vec![];
                    for day in [1, 4, 9] {
                        dates.push(
                            start
                                .checked_add_signed(TimeDelta::days(day))
                                .context("retry date")?,
                        );
                    }
                    let steps:Vec<_>=dates.iter().enumerate().map(|(index,d)|json!({
                        "step_number":index+1,"timestamp":d,"status":"scheduled","execution_time":null,
                        "manually_triggered_at":null,"created_at":now,"modified_at":now,"actions":["retry_payment"]
                    })).collect();
                    let plan = json!({"start":start,"dates":dates,"cursor":0,"route":route,
                        "dunning_schedule":{"invoice_id":i,"status":"active","start_time":start,
                        "completion_time":null,"created_at":now,"modified_at":now},"dunning_steps":steps});
                    doc["auto_collection"]["next_attempt_at"] = plan["dates"][0].clone();
                    invoice_event(
                        s,
                        doc,
                        "invoice.dunning_schedule_created",
                        json!({"source":"automatic",
                        "dunning_schedule":plan["dunning_schedule"],"dunning_steps":steps}),
                    )?;
                    s.resources.insert(schedule(&i), plan);
                }
            } else {
                doc["auto_collection"]["next_attempt_at"] = Value::Null;
            }
        }
        invoice_event(s, doc, "invoice.payment_failed", properties)?;
    }
    let connection = id_string(&route["connection"])?.to_owned();
    tx["status"] = json!(if success { "success" } else { "failed" });
    tx["completed"] = json!(now);
    let asynchronous = tx["asynchronous"] == true;
    s.resources.insert(transaction(t), tx);
    s.resources.remove(&pending(&i));
    if asynchronous
        && !s.resources.iter().any(|(k, v)| {
            k.starts_with("payments.transaction.")
                && v["status"] == "processing"
                && v["route"]["connection"] == connection
        })
    {
        s.resources.remove(&format!("gateway.busy.{connection}"));
    }
    Ok(())
}

/// Only the first terminal notification can post an application. Late or
/// repeated notifications never settle again or consume another attempt.
pub fn resolve(s: &mut State, t: &str, success: bool, received: Instant) -> Result<bool> {
    let tx = s.resources.get(&transaction(t)).context("transaction")?;
    if tx["status"] != "processing" {
        return Ok(false);
    }
    ensure!(at(&tx["started"])? <= received && received <= s.now());
    let i = tx["invoice"].as_str().context("invoice")?.to_owned();
    let mut doc = s.resources.get(&key(&i)).context("invoice")?.clone();
    finish(s, &mut doc, t, success, received)?;
    if let Some(date) = doc["auto_collection"]["next_attempt_at"].as_str() {
        s.wake_invoice(date.parse()?)?;
    }
    s.resources.insert(key(&i), doc);
    Ok(true)
}

/// Paired legacy and current events describe one retry and share one transaction.
fn step(s: &mut State, doc: &Value, index: usize, skip: bool) -> Result<()> {
    let i = id(doc)?;
    let now = s.now();
    let plan = s.resources.get_mut(&schedule(i)).context("schedule")?;
    let row = &mut plan["dunning_steps"][index];
    row["status"] = json!(if skip { "skipped" } else { "executed" });
    row["execution_time"] = json!(now);
    row["modified_at"] = json!(now);
    let row = row.clone();
    let a = if skip {
        &Value::Null
    } else {
        &doc["payment_attempts"][0]
    };
    let outcome = if skip {
        "skipped"
    } else if a["succeeded"] == true || s.resources.contains_key(&pending(i)) {
        "succeeded"
    } else {
        "failed"
    };
    let action = json!({"action_type":"retry_payment","outcome":outcome,"amount_attempted":a["amount"],
        "currency":doc["currency"],"payment_provider":a["payment_provider"],
        "payment_provider_transaction_id":a["payment_provider_id"],"payment_transaction_record_id":a["id"],
        "failure_reason":if outcome=="failed"{json!("declined")}else{Value::Null}});
    let c = owner(s, doc)?;
    let compact = json!({"id":i,"customer_id":c["id"],"customer_name":c["name"],
        "external_customer_id":c["external_customer_id"],"subscription_id":doc["subscription"]["id"],
        "invoice_number":doc["invoice_number"],"status":doc["status"],"amount_due":doc["amount_due"],
        "currency":doc["currency"],"issued_at":doc["issued_at"],"invoice_date":doc["invoice_date"],
        "due_date":calendar(&c)?.date(at(&doc["due_date"])?)?,"memo":doc["memo"],
        "hosted_invoice_url":doc["hosted_invoice_url"],"payment_method_last_four_digits":null});
    invoice_event(
        s,
        &compact,
        "invoice.automation_schedule_step_executed",
        json!({
        "automation_schedule_template_id":null,"automation_schedule_template_name":null,
        "step_id":format!("{i}_{}",index+1),"label":"Retry payment","scheduled_at":row["timestamp"],
        "executed_at":now,"actions":[action]}),
    )?;
    invoice_event(
        s,
        doc,
        "invoice.dunning_schedule_step_executed",
        json!({"dunning_step":row}),
    )
}

fn end(s: &mut State, doc: &Value) -> Result<()> {
    let now = s.now();
    let Some(plan) = s.resources.get_mut(&schedule(id(doc)?)) else {
        return Ok(());
    };
    let status = &mut plan["dunning_schedule"];
    if status["status"] != "active" {
        return Ok(());
    }
    status["status"] = if doc["status"] == "issued" {
        json!("exhausted")
    } else {
        doc["status"].clone()
    };
    status["completion_time"] = json!(now);
    status["modified_at"] = json!(now);
    let properties = json!({"dunning_schedule":status,"dunning_steps":plan["dunning_steps"]});
    invoice_event(s, doc, "invoice.dunning_schedule_ended", properties)
}

/// Reconcile after an invoice transaction and at each virtual wake. A changed
/// instrument adds a standalone retry without moving the original slots.
pub(super) fn run_due(s: &mut State, cfg: &Value) -> Result<Option<Instant>> {
    let keys: Vec<_> = s
        .resources
        .iter()
        .filter(|(k, v)| {
            k.starts_with(INVOICES)
                && v["due_date"].is_string()
                && v["auto_collection"]["enabled"] == true
        })
        .map(|(k, _)| k.clone())
        .collect();
    let mut next = None;
    for k in keys {
        let mut doc = s.resources[&k].clone();
        let i = id(&doc)?.to_owned();
        if doc["status"] != "issued" || s.resources.contains_key(&token_failure(&i)) {
            end(s, &doc)?;
            continue;
        }
        let Ok(c) = owner(s, &doc) else { continue };
        let Ok(target) = route(s, &doc, &c, true, None, cfg) else {
            if doc["auto_collection"]["next_attempt_at"].is_string() {
                doc["auto_collection"]["next_attempt_at"] = Value::Null;
                s.resources.insert(k, doc);
            }
            continue;
        };
        if cfg["enabled"] == false {
            continue;
        }
        let first = doc["auto_collection"]["num_attempts"].as_u64().unwrap_or(0) == 0;
        if first {
            doc["auto_collection"]["next_attempt_at"] = doc["due_date"].clone();
        }
        if doc["auto_collection"]["next_attempt_at"].is_null() {
            if !s.resources.contains_key(&pending(&i)) {
                end(s, &doc)?;
            }
            continue;
        }
        let due = at(&doc["auto_collection"]["next_attempt_at"])?;
        let busy = s.resources.contains_key(&pending(&i));
        if first && busy {
            continue;
        }
        if due <= s.now() && first {
            doc["auto_collection"]["next_attempt_at"] = Value::Null;
            attempt(s, &mut doc, cfg, true, None)?;
        } else if !first {
            let now = s.now();
            let plan = s.resources.get_mut(&schedule(&i)).context("schedule")?;
            if due <= now {
                let index = plan["cursor"].as_u64().context("cursor")? as usize;
                ensure!(at(&plan["dates"][index])? == due);
                plan["cursor"] = json!(index + 1);
                doc["auto_collection"]["next_attempt_at"] = plan["dates"][index + 1].clone();
                // Late declines can create a plan after one or more slots
                // have passed. Never catch up by charging several times.
                let skip = due < now
                    || busy
                    || plan["muted"] == true
                    || (target["method"].is_null() && target["token"].is_null());
                if !skip {
                    attempt(s, &mut doc, cfg, true, None)?;
                }
                step(s, &doc, index, skip)?;
            } else if !busy && plan["muted"] != true && plan["route"] != target {
                plan["route"] = target.clone();
                if target["method"].is_string() || target["token"].is_string() {
                    attempt(s, &mut doc, cfg, true, None)?;
                }
            }
        }
        // Slow settlement can span a scheduled slot. Skip it without charging
        // again, and keep later slots at their original absolute times.
        if let Some(t) = doc["auto_collection"]["next_attempt_at"].as_str() {
            let time = t.parse()?;
            next = Some(next.map_or(time, |n: Instant| n.min(time)));
        } else if !s.resources.contains_key(&pending(&i)) {
            end(s, &doc)?;
        }
        s.resources.insert(k, doc);
    }
    Ok(next)
}
