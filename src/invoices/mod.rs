//! Invoice documents and private calculation inputs live in the same scoped
//! SQLite state as terms, ledger, scheduler and idempotency records.
mod diff;
mod lines;
pub(crate) use lines::one_time_price;
mod recurring;
pub(crate) use recurring::alert_total;
mod routes;
mod tiers;
use tiers::RatedService;

use crate::{
    customers,
    http::{self, Input, Reply, Routes},
    ledger, licenses, payments,
    rating::{self, Amount, Line, decimal, display},
    runtime::{Instant, Runtime, Stage, State},
    subscriptions::{
        self, Calendar, Cycle, Interval, Subscription,
        fixture::{money, number},
    },
};
use anyhow::{Context, Result, ensure};
use chrono::TimeDelta;
pub use diff::InvoiceDiff;
pub use routes::register;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::BTreeMap;

const PREFIX: &str = "customer.invoice.";
fn key(id: &str) -> String {
    format!("{PREFIX}{id}")
}
fn meta(id: &str) -> String {
    format!("invoice.settings.{id}")
}

/// Editing metadata or collection creates settings even for a funding draft.
/// Only an explicit terms edit supersedes the purchase's net terms or date.
pub(crate) fn payment_terms<'a>(state: &'a State, id: &str) -> &'a Value {
    let settings = state.resources.get(&meta(id)).unwrap_or(&Value::Null);
    if settings["override_terms"] != true
        && let Some(purchase) = state.resources.get(&format!("ledger.purchase.{id}"))
    {
        return purchase;
    }
    settings
}

pub(crate) fn advance_basis<'a>(
    state: &'a State,
    invoice: &Value,
    p: &Interval,
) -> Option<&'a Value> {
    let settings = state.resources.get(&meta(id(invoice)))?;
    settings["advance_basis"].get(&p.id)
}
pub(crate) fn has_correction(state: &State, sub: &Subscription, p: &Interval, at: Instant) -> bool {
    subscriptions::fixture::invoice_lines(state, &sub.id, p, at)
        .into_iter()
        .any(|(doc, line)| {
            if state
                .resources
                .get(&meta(id(doc)))
                .is_some_and(|settings| settings["reconciled_lines"][id(line)] == true)
            {
                return true;
            }
            // Older snapshots only recorded the link on supplemental invoices.
            state.resources.iter().any(|(key, settings)| {
                key.starts_with("invoice.settings.") && settings["correction_for"] == line["id"]
            })
        })
}
fn array(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn id(v: &Value) -> &str {
    v["id"].as_str().expect("invoice identity")
}
fn instant(v: &Value) -> Result<Instant> {
    Ok(v.as_str().context("timestamp")?.parse()?)
}
fn owner(state: &State, doc: &Value) -> Option<Value> {
    customers::resolve(state, doc["customer"]["id"].as_str(), None)
}
fn calendar(c: &Value) -> Result<Calendar> {
    Calendar::new(c["timezone"].as_str().unwrap_or("UTC"))
}

pub struct Config<'a> {
    settings: &'a Value,
    tax: &'a Value,
    payments: &'a Value,
    costs: &'a Value,
    definitions: &'a Value,
    grace: TimeDelta,
    reports: u32,
}
impl<'a> Config<'a> {
    fn memo(&self, state: &State, doc: &Value, explicit: &Value) -> Value {
        customers::sellers::invoice_memo(
            state,
            &doc["billing_entity_id"],
            explicit,
            &self.settings["default_invoice_memo"],
        )
    }

    fn new(providers: &'a BTreeMap<String, Value>, grace: &BTreeMap<String, u32>) -> Self {
        let settings = providers.get("invoices").unwrap_or(&Value::Null);
        let buffer = settings["buffer_seconds"]
            .as_u64()
            .and_then(|b| u32::try_from(b).ok())
            .unwrap_or_default();
        Self {
            settings,
            tax: providers.get("tax").unwrap_or(&Value::Null),
            payments: providers.get("payments").unwrap_or(&Value::Null),
            costs: providers.get("costs").unwrap_or(&Value::Null),
            reports: grace.get("reports").copied().unwrap_or(43200),
            definitions: providers
                .get("metrics")
                .map_or(&Value::Null, |m| &m["definitions"]),
            grace: TimeDelta::seconds(
                i64::from(grace.get("reports").copied().unwrap_or(43200)) + i64::from(buffer),
            ),
        }
    }
    pub fn request(input: &'a Input) -> Self {
        Self::new(input.providers, input.grace_seconds)
    }
    pub(crate) fn runtime(r: &'a Runtime) -> Self {
        Self::new(r.providers(), r.grace_seconds())
    }
}

/// Read the same committed invoice projection for REST and the live monitor.
/// The caller selects which fields to expose.
pub(crate) fn monitor_upcoming(
    state: &State,
    sub: &Subscription,
    providers: &BTreeMap<String, Value>,
    grace: &BTreeMap<String, u32>,
) -> Result<Option<Value>> {
    let cfg = Config::new(providers, grace);
    let schedule = recurring::Schedule::new(state, sub, &cfg)?;
    let Some((&k, g)) = schedule
        .groups
        .iter()
        .find(|((at, _, _), _)| *at > state.now())
    else {
        return Ok(None);
    };
    let mut doc = schedule.render(k, g, false, None)?.doc;
    doc["target_date"] = doc.as_object_mut().unwrap().remove("invoice_date").unwrap();
    Ok(Some(doc))
}

pub(crate) fn details(doc: &mut Value, c: &Value) {
    for field in ["billing_address", "shipping_address"] {
        doc[field] = c[field].clone();
    }
    doc["customer_tax_id"] = c["tax_id"].clone();
    doc["customer_tax_ids"] = c["tax_ids"].clone();
    doc["customer"] = json!({"id":c["id"],"external_customer_id":c["external_customer_id"]});
}
fn draft(
    id: &str,
    now: Instant,
    at: Instant,
    c: &Value,
    currency: &str,
    settings: &Value,
) -> Value {
    let mut doc = json!({"id":id,"created_at":now,"invoice_number":format!("TEST-{id}"),"metadata":{},
        "status":"draft","invoice_date":at,"invoice_source":"one_off","currency":currency,
        "subscription":null,"billing_entity_id":c["billing_entity_id"],"memo":settings["memo"],
        "line_items":[],"subtotal":"0.00","total":"0.00","amount_due":"0.00","hidden_line_item_count":0,
        "payment_attempts":[],"customer_balance_transactions":[],"credit_notes":[],"discounts":[],
        "auto_collection":{"enabled":settings["auto_collection"].as_bool().unwrap_or(c["auto_collection"]==true),
        "previously_attempted_at":null,"next_attempt_at":null,"num_attempts":0}});
    for field in [
        "service_period_start",
        "service_period_end",
        "due_date",
        "issued_at",
        "voided_at",
        "paid_at",
        "payment_started_at",
        "payment_failed_at",
        "payment_received_at",
        "issue_failed_at",
        "sync_failed_at",
        "hosted_invoice_url",
        "invoice_pdf",
        "minimum",
        "maximum",
        "minimum_amount",
        "maximum_amount",
        "discount",
    ] {
        doc[field] = Value::Null;
    }
    details(&mut doc, c);
    timing(&mut doc, at, settings["will_auto_issue"] == true);
    doc
}
fn timing(doc: &mut Value, at: Instant, auto: bool) {
    doc["will_auto_issue"] = json!(auto);
    doc["eligible_to_issue_at"] = json!(at);
    doc["scheduled_issue_at"] = json!(auto.then_some(at));
}

fn reserved_number(state: &State, offset: u64) -> Result<Value> {
    let current = state
        .resources
        .get("invoice.sequence")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let next = current.checked_add(offset).context("sequence")?;
    Ok(json!(format!("TEST-{next:06}")))
}
fn commit_numbers(state: &mut State, count: usize) -> Result<()> {
    if count > 0 {
        let current = state
            .resources
            .get("invoice.sequence")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let last = current.checked_add(count.try_into()?).context("sequence")?;
        state
            .resources
            .insert("invoice.sequence".into(), json!(last));
    }
    Ok(())
}

fn opaque(state: &mut State, kind: &str) -> Result<Value> {
    Ok(json!(format!(
        "https://invoice.invalid/{}",
        state.allocate(kind)?
    )))
}
fn rotate(state: &mut State, doc: &mut Value) -> Result<()> {
    let url = opaque(state, "hosted")?;
    let due = doc["due_date"]
        .as_str()
        .map(str::parse::<Instant>)
        .transpose()?
        .unwrap_or(state.now());
    let expiry = (state.now() + TimeDelta::days(60)).max(due + TimeDelta::days(30));
    state.resources.insert(
        format!("invoice.link.{}", id(doc)),
        json!({"url":url,"expires_at":expiry}),
    );
    doc["hosted_invoice_url"] = url;
    Ok(())
}

pub(crate) fn due_date(customer: &Value, from: Instant, terms: &Value) -> Result<Instant> {
    let cal = calendar(customer)?;
    if let Some(date) = terms["due_date"].as_str() {
        return cal.parse(date);
    }
    let days = terms["net_terms"]
        .as_u64()
        .unwrap_or_default()
        .saturating_sub(1);
    cal.days(from, days)
}

fn calculate(state: &State, doc: &mut Value, cfg: &Config) -> Result<(InvoiceDiff, Value)> {
    let c = owner(state, doc).context("payer")?;
    let at = instant(&doc["invoice_date"])?;
    let settings = &state.resources[&meta(id(doc))];
    let from = if cfg.settings["terms_from_issue"] == true {
        state.now()
    } else {
        at
    };
    let due = due_date(&c, from, settings)?;
    lines::post_advances(doc, settings)?;
    details(doc, &c);
    let context = payments::tax::calculate(state, doc, cfg.tax, &cfg.settings["tax_fraction"])?;
    doc["due_date"] = json!(due);
    crate::providers::preflight(state, doc, &c, settings)?;
    Ok((InvoiceDiff::closing(state, doc)?, context))
}

fn issue(state: &mut State, doc: &mut Value, cfg: &Config) -> Result<()> {
    ensure!(!pending_usage(state, doc)?, "Usage is still processing");
    let (diff, tax) = calculate(state, doc, cfg)?;
    diff.apply(state)?;
    settle(state, doc, None, tax, cfg)
}
fn settle(
    state: &mut State,
    doc: &mut Value,
    receipt: Option<Instant>,
    tax: Value,
    cfg: &Config,
) -> Result<()> {
    let now = state.now();
    let c = owner(state, doc).context("payer")?;
    let total = number(&doc["total"])?;
    let used = if receipt.is_some() {
        Decimal::ZERO
    } else {
        number(&c["balance"])?.min(total)
    };
    if !used.is_zero() {
        let tx = ledger::checkout_cash(state, id(&c), -used, Some(id(doc)), Value::Null)?;
        doc["customer_balance_transactions"] = json!([tx]);
    }
    doc["amount_due"] = json!(money(total - used));

    doc["issued_at"] = json!(now);
    doc["status"] = json!("issued");
    if let Some(at) = receipt {
        doc["payment_received_at"] = json!(at);
        doc["amount_due"] = json!("0.00");
    }
    if total == used || receipt.is_some() {
        doc["status"] = json!("paid");
        doc["paid_at"] = json!(now);
    }
    payments::tax::report(state, doc, tax)?;
    payments::issued(state, doc, cfg.payments)?;
    freeze(state, doc, true)?;
    crate::providers::issued(state, doc, &c)
}

/// Recalculate checkout at apply time, sharing tax, due date, balance
/// posting and frozen evidence with the two public issuance operations.
pub fn checkout(
    state: &mut State,
    changes: &mut Value,
    customer: &str,
    payment: &Value,
    cfg: &Config,
) -> Result<()> {
    let paid = payment["mark_as_paid"] == true;
    let collected = &payment["previously_collected_amount"];
    let receipt = if paid {
        let c = customers::resolve(state, Some(customer), None).context("owner")?;
        let cal = calendar(&c)?;
        Some(
            payment["payment_received_date"]
                .as_str()
                .map(|date| cal.parse(date))
                .transpose()?
                .unwrap_or(state.now()),
        )
    } else {
        None
    };
    let mut delta = Decimal::ZERO;
    if !collected.is_null() {
        delta = Decimal::from_str_exact(collected.as_str().context("payment")?)?;
        ensure!(delta > Decimal::ZERO && delta.scale() <= 2);
    }
    let mut taxes = BTreeMap::new();
    let invoices = changes["created_invoices"]
        .as_array_mut()
        .context("invoices")?;
    for doc in invoices.iter_mut().filter(|d| d["is_payable_now"] == true) {
        if paid || !collected.is_null() || doc["will_auto_issue"] == true {
            let (diff, tax) = calculate(state, doc, cfg)?;
            diff.apply(state)?;
            taxes.insert(id(doc).to_owned(), tax);
            if paid && !collected.is_null() {
                delta = delta
                    .checked_sub(number(&doc["total"])?)
                    .context("payment")?;
            }
        }
    }
    if !delta.is_zero() {
        ledger::checkout_cash(state, customer, delta, None, payment["description"].clone())?;
    }
    for doc in invoices
        .iter_mut()
        .filter(|d| d["is_payable_now"] == true && !d["due_date"].is_null())
    {
        if paid
            && (!payment["payment_external_id"].is_null() || !payment["payment_notes"].is_null())
        {
            state.resources.insert(format!("terms.payment.{}",id(doc)),json!({"payment_external_id":payment["payment_external_id"],"payment_notes":payment["payment_notes"]}));
        }
        let tax = taxes.remove(id(doc)).context("checkout calculation")?;
        settle(state, doc, receipt, tax, cfg)?;
        state.resources.insert(key(id(doc)), doc.clone());
    }
    Ok(())
}

pub(crate) fn freeze(state: &mut State, doc: &mut Value, notify: bool) -> Result<()> {
    doc["scheduled_issue_at"] = Value::Null;
    doc["eligible_to_issue_at"] = Value::Null;
    let seller =
        customers::sellers::resolve(state, doc["billing_entity_id"].as_str(), None).cloned();
    let key = format!("invoice.original.{}", id(doc));
    if state.resources.contains_key(&key) {
        return Ok(());
    }
    doc["invoice_pdf"] = opaque(state, "pdf")?;
    rotate(state, doc)?;
    state
        .resources
        .insert(format!("invoice.seller.{}", id(doc)), json!(seller));
    state.resources.insert(key, doc.clone());
    if notify && !array(&doc["line_items"]).is_empty() {
        state.emit(id(doc),json!({"type":"invoice.issued","invoice":doc,"properties":{"automatically_marked_as_paid":doc["status"]=="paid"}}),None)?;
    }
    Ok(())
}

/// Refresh only drafts. The scheduler calls this after ledger replay at each
/// boundary, and HTTP calls it before committing a successful write.
pub(crate) fn reconcile(state: &mut State, r: &Runtime) -> Result<()> {
    let cfg = Config::runtime(r);
    if state.pending_wake(None).is_none() {
        drafts(state, &cfg)?;
    }
    payments::reconcile(state, cfg.payments)?;
    crate::providers::schedule_sweep(state, r)?;
    crate::alerts::reconcile(state, r.providers(), r.grace_seconds())
}

fn drafts(state: &mut State, cfg: &Config) -> Result<()> {
    if state
        .resources
        .keys()
        .any(|k| k.starts_with(subscriptions::PREFIX))
        && let Some(at) = crate::events::for_stage(state, Stage::Invoice)?
            .iter()
            .filter_map(|e| instant(&e["timestamp"]).ok())
            .filter(|t| *t > state.now())
            .min()
    {
        state.wake_invoice(at)?;
    }
    let subs: Vec<_> = state
        .resources
        .keys()
        .filter_map(|k| k.strip_prefix(subscriptions::PREFIX).map(str::to_owned))
        .collect();
    for sid in subs {
        if let Some(sub) = subscriptions::load(state, &sid)? {
            crate::alerts::producers::lifecycle(state, &sub)?;
            let diff = InvoiceDiff::refresh(state, &sub, cfg)?;
            diff.apply(state)?;
        }
    }
    let mut ids: Vec<_> = state
        .resources
        .iter()
        .filter_map(|(k, v)| {
            k.strip_prefix(PREFIX)
                .filter(|i| {
                    v["status"] == "draft"
                        && state.resources.contains_key(&meta(i))
                        && !state
                            .resources
                            .contains_key(&format!("ledger.purchase.{i}"))
                })
                .map(str::to_owned)
        })
        .collect();
    // A backdated subscription can create several eligible cuts at once.
    // Issue the source charges before the close that credits them.
    ids.sort_by_key(|i| {
        let doc = &state.resources[&key(i)];
        (
            instant(&doc["invoice_date"]).ok(),
            doc["invoice_source"] == "partial",
            doc["invoice_number"].as_str(),
        )
    });
    for i in ids {
        let mut doc = state.resources[&key(&i)].clone();
        let Some(c) = owner(state, &doc) else {
            continue;
        };
        details(&mut doc, &c);
        // A one-off lacks a subscription schedule to rebuild it on seller edits.
        if state.resources[&meta(&i)]["inherit_memo"] == true {
            doc["memo"] = cfg.memo(state, &doc, &Value::Null);
        }
        crate::alerts::producers::invoice_date(state, &doc)?;
        if doc["will_auto_issue"] == true {
            let at = instant(&doc["eligible_to_issue_at"])?;
            if at <= state.now() {
                auto_issue(state, &mut doc, cfg)?;
            } else {
                state.wake_invoice(at)?;
            }
        }
        state.resources.insert(key(&i), doc);
    }
    Ok(())
}

fn auto_issue(state: &mut State, doc: &mut Value, cfg: &Config) -> Result<()> {
    if pending_usage(state, doc)? {
        return Ok(());
    }
    let mut candidate = doc.clone();
    match calculate(state, &mut candidate, cfg) {
        Ok((diff, tax)) => {
            diff.apply(state)?;
            settle(state, &mut candidate, None, tax, cfg)?;
            *doc = candidate;
        }
        Err(e) if e.is::<diff::PendingSource>() => {}
        Err(_) => issue_failed(state, doc)?,
    }
    Ok(())
}

/// A report on another subscription can still consume this payer's pool.
/// Hold usage closes through the cut until the affected books and drafts
/// agree. A later invoice publication rechecks eligibility without polling.
fn pending_usage(state: &State, doc: &Value) -> Result<bool> {
    if !state.is_queued()
        || !array(&doc["line_items"])
            .iter()
            .any(|l| l["price"]["price_type"] == "usage_price")
    {
        return Ok(false);
    }
    let cut = instant(&doc["service_period_end"])?;
    if state
        .pending_wake(doc["customer"]["id"].as_str())
        .is_some_and(|at| at < cut)
    {
        return Ok(true);
    }
    let reports = crate::events::pending_invoice(state)?;
    if reports.is_empty() {
        return Ok(false);
    }
    for (k, row) in &state.resources {
        if let Some(sid) = k.strip_prefix(subscriptions::PREFIX)
            && row["customer"]["id"] == doc["customer"]["id"]
            && let Some(sub) = subscriptions::load(state, sid)?
            && !sub
                .usage(state.now())?
                .candidates(
                    state,
                    reports
                        .iter()
                        .copied()
                        .filter(|r| crate::events::occurrence(r).is_some_and(|t| t < cut)),
                )?
                .is_empty()
        {
            return Ok(true);
        }
    }
    Ok(false)
}

pub(crate) fn issue_failed(state: &mut State, doc: &mut Value) -> Result<()> {
    if doc["issue_failed_at"].is_null() {
        doc["issue_failed_at"] = json!(state.now());
        state.emit(id(doc),json!({"type":"invoice.issue_failed","invoice":doc,"properties":{"reason":"Calculation failed"}}),None)?;
    }
    Ok(())
}
