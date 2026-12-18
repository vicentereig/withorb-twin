//! Allowlisted fields only. Never copy a request body, HTTP headers, free-form
//! properties, provider routes, callback payloads or customer contact details.
use super::{Entities, Run, State, work::Batches};
use crate::{
    events, invoices, ledger, metrics,
    rating::{self, Amount},
    subscriptions,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

// Keep a single-ID readback on the request frame. A search can return zero
// or several originals (backfills), and never supplies an amended meter.
pub(crate) struct Search {
    id: String,
    start: Option<String>,
    end: Option<String>,
}

impl Search {
    pub(crate) fn from_request(body: &Value) -> Option<Self> {
        let [id] = body["event_ids"].as_array()?.as_slice() else {
            return None;
        };
        Some(Self {
            id: id.as_str()?.to_owned(),
            start: body["timeframe_start"].as_str().map(str::to_owned),
            end: body["timeframe_end"].as_str().map(str::to_owned),
        })
    }

    pub(crate) fn observe(self, request: &mut Value, reply: &Value) {
        let Some(rows) = reply["data"].as_array() else {
            return;
        };
        request["event_id"] = json!(self.id);
        request["timeframe_start"] = json!(self.start);
        request["timeframe_end"] = json!(self.end);
        request["matches"] = json!(rows.len());
        if let [row] = rows.as_slice() {
            request["customer_id"] = row["customer_id"].clone();
            request["external_customer_id"] = row["external_customer_id"].clone();
            request["deprecated"] = row["deprecated"].clone();
            if let Value::Number(n) = &row["properties"]["units"] {
                request["quantity"] = json!(n.as_str());
                request["unit"] = json!("units");
            }
        }
    }
}

// Even allowlisted user labels or identifiers can contain an accidental
// credential. Keep the opaque replacement stable within this run.
pub(super) fn redact(entity: &mut Value, run: &Run) {
    for value in entity.as_object_mut().unwrap().values_mut() {
        let Some(s) = value.as_str() else { continue };
        if s.contains("twin-")
            && s.split(|c: char| !c.is_ascii_alphanumeric() && !"-_.".contains(c))
                .any(|token| {
                    token.starts_with("twin-")
                        && run
                            .credentials
                            .contains(&crate::fixture::sha256(token.as_bytes()))
                })
        {
            *value = json!("[redacted]");
        }
    }
}

fn number(v: &Value) -> Option<Amount> {
    let raw = match v {
        Value::Number(n) => n.as_str(),
        Value::String(s) => s,
        _ => return None,
    };
    if let Some(n) = raw.strip_prefix('-') {
        return rating::decimal(&json!(n)).ok().map(|n| -n);
    }
    rating::decimal(v).ok()
}

fn display(n: &Amount) -> String {
    rating::display(n)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}

pub(super) fn put(out: &mut Entities, entity: Value) {
    if let (Some(t), Some(id)) = (entity["type"].as_str(), entity["id"].as_str()) {
        out.insert((t.to_owned(), id.to_owned()), entity);
    }
}

fn usage(
    state: &State,
    run: &Run,
    out: &mut Entities,
    mut subscriptions: BTreeSet<String>,
    batches: &mut Batches,
) {
    let Ok(history) = events::history(state) else {
        return;
    };
    let mut raw = BTreeMap::<String, Option<Amount>>::new();
    for report in history {
        let event = report.body;
        let owner = events::customer(state, event);
        let resolved = owner.as_ref().and_then(|c| c["id"].as_str());
        if let Some(input) = report.report["input_revision"].as_u64() {
            batches.include(input, resolved);
        }
        // Preserve the legacy inline report feed. An unmatched queued
        // alias might itself spell another customer's internal ID.
        let customer = if state.is_queued() {
            resolved
        } else {
            resolved
                .or(event["customer_id"].as_str())
                .or(event["external_customer_id"].as_str())
        };
        let key = &event["idempotency_key"];
        let id = match report.report["backfill_id"].as_str() {
            Some(batch) => json!(format!("{batch}/{}", key.as_str().unwrap_or_default())),
            None => key.clone(),
        };
        let units = &event["properties"]["units"];
        let quantity = if let Value::Number(n) = units {
            if let Some(customer) = customer {
                let total = raw
                    .entry(customer.to_owned())
                    .or_insert_with(|| Some(Amount::default()));
                if !report.ignored {
                    *total = total.take().zip(number(units)).map(|(sum, n)| sum + n);
                }
            }
            Some(n.as_str())
        } else {
            None
        };
        put(
            out,
            json!({"type":"usage","id":id,"event_id":key,"customer_id":customer,
            "input_revision":report.report["input_revision"],"event_name":event["event_name"],"timestamp":event["timestamp"],"quantity":quantity,
            "unit":"units","deprecated":report.ignored,"amended":report.amended,"revision":report.revision}),
        );
    }
    for (owner, total) in raw {
        put(
            out,
            json!({"type":"meter","id":format!("reported.units/{owner}"),"metric_id":"reported.units",
            "customer_id":owner,"subscription_id":null,"name":"Reported units","unit":"units",
            "quantity":total.as_ref().map(display),"confirmed":total.is_some(),"period_start":null,"period_end":null}),
        );
    }
    let providers = &run.settings.providers;
    if let Some(timelines) = providers
        .get("metrics")
        .and_then(|m| m["timelines"].as_object())
    {
        subscriptions.extend(timelines.keys().cloned());
    }
    // The intake feed and the reports visible to billing can differ while
    // metering is waiting. Use the same economic read as REST.
    if subscriptions.is_empty() {
        return;
    }
    let Ok(effective) = events::effective(state) else {
        return;
    };
    for id in subscriptions {
        if let Ok(rows) = metrics::current_meters(state, providers, &id, &effective) {
            for row in rows {
                put(out, row);
            }
        }
    }
}

fn thresholds(out: &mut Entities, id: &str, config: &Value) {
    let rule = &config["wire"];
    if !config["deleted_at"].is_null() || rule["type"] != "credit_balance_dropped" {
        return;
    }
    for threshold in rule["thresholds"].as_array().into_iter().flatten() {
        let Some(level) = number(&threshold["value"]).as_ref().map(display) else {
            continue;
        };
        let status = rule["balance_alert_status"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|s| s["threshold_value"] == threshold["value"])
            .and_then(|s| s["in_alert"].as_bool());
        put(
            out,
            json!({"type":"threshold","id":format!("{id}/{level}"),"alert_id":id,
            "customer_id":rule["customer"]["id"],"currency":rule["currency"],
            "threshold":level,"enabled":rule["enabled"],"in_alert":status}),
        );
    }
}

fn overages(out: &mut Entities, id: Option<&str>, invoice: &Value) {
    for line in invoice["line_items"].as_array().into_iter().flatten() {
        let price = &line["price"];
        let (Some(line_id), Some(unit)) = (line["id"].as_str(), price["currency"].as_str()) else {
            continue;
        };
        if unit == invoice["currency"]
            || price["price_type"] != "usage_price"
            || !line["amount"].is_string()
        {
            continue;
        }
        let (key, status) = if let Some(id) = id {
            (format!("{id}/{line_id}"), invoice["status"].clone())
        } else {
            // An upcoming calculation has no invoice identity. A zero line
            // from the next cycle must not displace an issued overage.
            if number(&line["amount"]).is_none_or(|amount| amount <= Amount::default()) {
                continue;
            }
            let (Some(sub), Some(date)) = (
                invoice["subscription"]["id"].as_str(),
                invoice["target_date"].as_str(),
            ) else {
                continue;
            };
            (
                format!("upcoming/{sub}/{date}/{line_id}"),
                json!("upcoming"),
            )
        };
        let mut row = json!({"type":"overage","id":key,"invoice_id":id,"target_date":invoice["target_date"],
            "line_id":line_id,"price_name":price["name"],"customer_id":invoice["customer"]["id"],
            "subscription_id":invoice["subscription"]["id"],"pricing_unit":unit,
            "adjusted_subtotal":line["adjusted_subtotal"],"credits_applied":line["credits_applied"],
            "amount":line["amount"],"currency":invoice["currency"],"status":status});
        // Show the simple conversion only when it exactly explains the
        // posted line. Never estimate amounts for tiered or partial billing.
        if let (Some(subtotal), Some(applied), Some(rate), Some(amount)) = (
            number(&line["adjusted_subtotal"]),
            number(&line["credits_applied"]),
            number(&price["conversion_rate"]),
            number(&line["amount"]),
        ) && amount > Amount::default()
            && (&subtotal - &applied) * &rate == amount
        {
            row["uncovered_units"] = json!(display(&(subtotal - applied)));
            row["conversion_rate"] = json!(display(&rate));
        }
        put(out, row);
    }
}

fn subscription(state: &State, run: &Run, id: &str, out: &mut Entities) -> Option<Value> {
    let s = subscriptions::load(state, id).ok()??;
    if state.is_queued()
        && state.billing_revision(crate::runtime::Stage::Invoice) > 0
        && s.intervals
            .iter()
            .any(|p| p.price["price_type"] == "usage_price" && p.price["currency"] != s.currency)
        && let Ok(Some(preview)) = invoices::monitor_upcoming(
            state,
            &s,
            &run.settings.providers,
            &run.settings.grace_seconds,
        )
    {
        overages(out, None, &preview);
    }
    let now = state.now();
    let index = s.index(now);
    let active = s.assignments.get(index)?;
    let plan = active.plan_at(now);
    let mut next = s
        .assignments
        .get(index + 1)
        .map(|a| (&a.plan, json!(a.start)));
    let pending = subscriptions::pending_id(state, id);
    if let Some(change) = pending.and_then(|c| {
        state
            .resources
            .get(&format!("{}{c}", subscriptions::CHANGE))
    }) && change["detail"]["change_type"] == "schedule_plan_change"
        && let Some(a) = change["terms"]["assignments"]
            .as_array()
            .and_then(|a| a.last())
    {
        next = Some((&a["plan"], a["start"].clone()));
    }
    let (proposed, date) = next.unwrap_or((&Value::Null, Value::Null));
    let status = if s.active(now) {
        "active"
    } else if now < s.start() {
        "upcoming"
    } else {
        "ended"
    };
    Some(
        json!({"type":"subscription","id":id,"subscription_id":id,"customer_id":s.customer["id"],
        "plan_id":plan["id"],"plan_name":plan["name"],"proposed_plan_id":proposed["id"],
        "proposed_plan_name":proposed["name"],"effective_date":date,"pending_change_id":pending,
        "active_since":active.start,"end_date":s.end,"status":status}),
    )
}

pub(super) fn entities(state: &State, run: &Run) -> (Entities, Batches) {
    let mut out = Entities::new();
    let mut ids = BTreeSet::new();
    put(
        &mut out,
        json!({"type":"clock","id":"clock","time":state.now()}),
    );
    for (k, v) in &state.resources {
        if let Some(id) = k.strip_prefix("customer.row.") {
            if v["deleted"] != true {
                put(
                    &mut out,
                    json!({"type":"customer","id":id,"customer_id":id,"external_customer_id":v["external_customer_id"]}),
                );
            }
        } else if let Some(id) = k.strip_prefix(subscriptions::PREFIX) {
            if let Some(row) = subscription(state, run, id, &mut out) {
                put(&mut out, row);
                ids.insert(id.to_owned());
            }
        } else if let Some(id) = k.strip_prefix("ledger.book.") {
            if let Ok(rows) = ledger::monitor_balances(id, v, state.now()) {
                for row in rows {
                    put(&mut out, row);
                }
            }
        } else if let Some(id) = k.strip_prefix("alerts.config.") {
            thresholds(&mut out, id, v);
        } else if let Some(id) = k.strip_prefix("customer.invoice.") {
            overages(&mut out, Some(id), v);
            put(
                &mut out,
                json!({"type":"invoice","id":id,"invoice_id":id,"customer_id":v["customer"]["id"],
                "subscription_id":v["subscription"]["id"],"status":v["status"],"total":v["total"],
                "amount_due":v["amount_due"],"currency":v["currency"],"issued_at":v["issued_at"],"paid_at":v["paid_at"]}),
            );
        } else if k.starts_with("payments.transaction.") {
            let Some(id) = v["invoice"].as_str() else {
                continue;
            };
            let Some(invoice) = state.resources.get(&format!("customer.invoice.{id}")) else {
                continue;
            };
            let status = match v["status"].as_str() {
                Some("success") => "succeeded",
                Some("failed") => "declined",
                _ => "pending",
            };
            put(
                &mut out,
                json!({"type":"payment","id":v["attempt"],"invoice_id":id,"customer_id":invoice["customer"]["id"],
                "subscription_id":invoice["subscription"]["id"],"status":status,"amount":v["amount"],
                "currency":invoice["currency"],"started":v["started"],"completed":v["completed"]}),
            );
        }
    }
    let mut batches = Batches::default();
    usage(state, run, &mut out, ids, &mut batches);
    (out, batches)
}

pub(super) fn kind(row: &Value, old: &Value) -> &'static str {
    match row["type"].as_str().unwrap() {
        "clock" => "clock.advanced",
        "queue" => "queue.updated",
        "threshold" => "threshold.updated",
        "overage" => "overage.updated",
        "delivery" => match row["status"].as_str() {
            Some("delivered") => "delivery.delivered",
            Some("retrying") => "delivery.retrying",
            Some("failed") => "delivery.failed",
            _ => "delivery.pending",
        },
        "usage" if row["deprecated"] == true => "usage.deprecated",
        "usage" if old.is_null() => "usage.accepted",
        "usage" => "usage.corrected",
        "meter" if !old.is_null() && row["period_start"] != old["period_start"] => "meter.rollover",
        "meter" => "meter.updated",
        "credit" => {
            let d = number(&row["balance"]).unwrap_or_default()
                - number(&old["balance"]).unwrap_or_default();
            if row["ledger_entry_id"] != old["ledger_entry_id"]
                && matches!(row["entry_type"].as_str(), Some("amendment" | "void"))
            {
                "credit.reversed"
            } else if d < Amount::default() {
                "credit.consumed"
            } else if d > Amount::default() {
                if row["entry_type"] == "increment" {
                    "credit.granted"
                } else {
                    "credit.reversed"
                }
            } else {
                "credit.updated"
            }
        }
        "invoice" if old["status"] == row["status"] => "invoice.updated",
        "invoice" => match row["status"].as_str() {
            Some("draft") => "invoice.draft",
            Some("issued") => "invoice.issued",
            Some("paid") => "invoice.paid",
            Some("void") => "invoice.void",
            _ => "invoice.updated",
        },
        "payment" => match row["status"].as_str() {
            Some("declined") => "payment.declined",
            Some("succeeded") => "payment.succeeded",
            Some("pending") => "payment.pending",
            _ => "payment.updated",
        },
        "subscription" if old.is_null() => "subscription.created",
        "subscription"
            if row["plan_id"] != old["plan_id"] || row["active_since"] != old["active_since"] =>
        {
            "subscription.applied"
        }
        "subscription"
            if !row["effective_date"].is_null()
                && (old["effective_date"] != row["effective_date"]
                    || old["proposed_plan_id"] != row["proposed_plan_id"]) =>
        {
            "subscription.scheduled"
        }
        "subscription" if old["effective_date"].is_string() && row["effective_date"].is_null() => {
            "subscription.canceled"
        }
        "subscription" => "subscription.updated",
        _ => "customer.updated",
    }
}

pub(super) fn delta(kind: &str, row: &Value, old: &Value) -> Value {
    let field = match row["type"].as_str() {
        Some("credit") => "balance",
        Some("meter") if kind != "meter.rollover" => "quantity",
        Some("invoice") if !old.is_null() => "amount_due",
        _ => return Value::Null,
    };
    let zero = Some(Amount::default());
    let after = if row["deleted"] == true {
        zero.clone()
    } else {
        number(&row[field])
    };
    let before = if old.is_null() {
        zero
    } else {
        number(&old[field])
    };
    json!(after.zip(before).map(|(a, b)| display(&(a - b))))
}
