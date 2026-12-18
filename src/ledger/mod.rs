//! One book per active customer in the enclosing SQLite transaction. Payment,
//! threshold evaluation and new funding share the same write lock as HTTP replay.
mod allocations;
mod billing;
mod charges;
pub(crate) use charges::{ArrearsPeriod, fixed_charge, fixed_charge_details, service_line};
mod credits;
mod dates;
mod drawdown;
mod routes;

use crate::{
    customers,
    http::{Input, Reply, Routes, json, problem},
    runtime::{Instant, JobKind, State},
};
pub use allocations::validate_allocation;
pub(crate) use allocations::validate_allocation_terms;
use anyhow::{Context, Result, ensure};
pub(crate) use billing::{activate_funding, reopen_funding};
pub use billing::{issue_arrears, pay_invoice, void_invoice};
pub use drawdown::{issue_usage, projected_usage};
pub(crate) use drawdown::{reconcile, replay_terms};
use hyper::Method;
pub use routes::register;
use rust_decimal::Decimal;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const ZERO: Decimal = Decimal::ZERO;
const DEFAULT_UNIT: &str = "credits";

// Keep just the automatic offsets while downstream consumers are behind.
// Manual entries, cash, funding history and block metadata remain in the book.
pub(crate) fn retain_offsets(state: &mut State) {
    let revision = state.billing_revision(crate::runtime::Stage::Ledger);
    let mut offsets = json!({});
    for (key, book) in &state.resources {
        let Some(id) = key.strip_prefix("ledger.book.") else {
            continue;
        };
        let entries = book["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|e| !e["price_id"].is_null())
            .map(|e| {
                json!({"price_id":e["price_id"], "invoice_id":e["invoice_id"],
                "effective_date":e["effective_date"], "amount":e["amount"]})
            })
            .collect();
        offsets[id] = Value::Array(entries);
    }
    state
        .resources
        .insert(format!("billing.offsets.{revision}"), offsets);
}

pub(crate) fn offsets<'a>(state: &'a State, id: &str, stage: crate::runtime::Stage) -> &'a [Value] {
    let revision = state.billing_revision(stage);
    if revision != state.billing_revision(crate::runtime::Stage::Ledger) {
        return state
            .resources
            .get(&format!("billing.offsets.{revision}"))
            .and_then(|offsets| offsets[id].as_array())
            .map_or(&[], Vec::as_slice);
    }
    state
        .resources
        .get(&format!("ledger.book.{id}"))
        .and_then(|book| book["entries"].as_array())
        .map_or(&[], Vec::as_slice)
}

#[derive(Default, Serialize, Deserialize)]
struct Book {
    blocks: Vec<Block>,
    entries: Vec<Value>,
    rules: BTreeMap<String, Rule>,
    cash: Vec<Value>,
    // Excess manual deductions do not create spendable blocks.
    excess: BTreeMap<String, Decimal>,
    scheduled: BTreeSet<(Instant, String)>,
    sequence: u64,
    #[serde(default)]
    projection: drawdown::Projection,
    #[serde(default)]
    superseded: Vec<Value>,
}

#[derive(Clone, Serialize, Deserialize)]
struct Block {
    id: String,
    unit: String,
    created: Instant,
    effective: Instant,
    expiry: Option<Instant>,
    basis: Option<String>,
    initial: Decimal,
    balance: Decimal,
    spent: Decimal,
    metadata: Value,
    filters: Vec<Value>,
    pending: bool,
    // Payment may fall between two postings with identical timestamps.
    funded_after: Option<u64>,
    deleted: bool,
    funding: Vec<String>,
    top_up: Option<String>,
    origin: Option<String>,
    #[serde(default)]
    allocation: Option<allocations::Source>,
    #[serde(default)]
    activated: Option<Instant>,
}

#[derive(Serialize, Deserialize)]
struct Rule {
    created: Instant,
    active: Instant,
    wire: Value,
}

impl Block {
    fn available(&self, now: Instant) -> bool {
        !self.deleted
            && !self.pending
            && self.effective <= now
            && self.expiry.is_none_or(|t| t > now)
            && self.balance > ZERO
    }

    fn reference(&self) -> Value {
        json!({"id":self.id,"expiry_date":self.expiry,"per_unit_cost_basis":self.basis,
            "filters":self.filters})
    }

    fn wire(&self) -> Value {
        let mut row = self.reference();
        row["effective_date"] = json!(self.effective);
        row["balance"] = number(self.balance);
        row["maximum_initial_balance"] = number(self.initial);
        row["metadata"] = self.metadata.clone();
        row["status"] = json!(if self.deleted {
            "deleted"
        } else if self.pending {
            "pending_payment"
        } else {
            "active"
        });
        row["credit_block_source"] = json!(if self.allocation.is_some() {
            "allocation"
        } else if self.top_up.is_some() {
            "top_up"
        } else {
            "manual"
        });
        row["credit_allocation"] = self
            .allocation
            .as_ref()
            .map_or(Value::Null, |a| a.wire.clone());
        row["credit_commitment"] = Value::Null;
        row
    }
}

// Bound input magnitudes and scale before arithmetic, including invoice products.
// Decimal is stored as a string. Only the numeric credit wire fields use JSON numbers.
fn decimal(v: &Value) -> Result<Decimal> {
    let raw = match v {
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        _ => anyhow::bail!("missing amount"),
    };
    ensure!(raw.len() <= 48 && !raw.contains('_'));
    let d = if v.is_number() && raw.contains(['e', 'E']) {
        Decimal::from_scientific(&raw)?
    } else {
        Decimal::from_str_exact(&raw)?
    }
    .normalize();
    ensure!(d.scale() <= 10 && d.abs() <= Decimal::from(1_000_000_000_000_i64));
    Ok(d)
}

fn positive(v: &Value) -> Result<Decimal> {
    let d = decimal(v)?;
    ensure!(d > ZERO);
    Ok(d)
}

fn number(d: Decimal) -> Value {
    serde_json::from_str(&d.normalize().to_string()).expect("finite decimal")
}

fn metadata(mut current: Value, patch: &Value) -> Value {
    if let Some(fields) = patch.as_object() {
        for (k, v) in fields {
            if v.is_null() {
                current.as_object_mut().unwrap().remove(k);
            } else {
                current[k] = v.clone();
            }
        }
        current
    } else {
        json!({})
    }
}

fn invoice_key(id: &str) -> String {
    format!("customer.invoice.{id}")
}

struct Account<'a> {
    state: &'a mut State,
    id: String,
    customer: Value,
    book: Book,
}

impl<'a> Account<'a> {
    fn load(state: &'a mut State, customer: Value) -> Result<Self> {
        let id = customer["id"]
            .as_str()
            .context("missing customer")?
            .to_owned();
        let book = match state.resources.get(&format!("ledger.book.{id}")) {
            Some(data) => serde_json::from_value(data.clone())?,
            None => Book::default(),
        };
        Ok(Self {
            state,
            id,
            customer,
            book,
        })
    }

    fn save(self) -> Result<()> {
        self.state.resources.insert(
            format!("ledger.book.{}", self.id),
            serde_json::to_value(self.book)?,
        );
        Ok(())
    }

    fn reference(&self) -> Value {
        json!({"id":self.id,"external_customer_id":self.customer["external_customer_id"]})
    }

    fn currency(&self) -> &str {
        self.customer["currency"].as_str().unwrap_or("USD")
    }

    fn validate_unit(&self, unit: &str) -> Result<()> {
        ensure!(!unit.trim().is_empty() && unit.len() <= 255);
        ensure!(unit == self.currency() || !customers::is_currency(unit));
        Ok(())
    }

    fn schedule(&mut self, unit: &str, at: Instant) -> Result<()> {
        if at > self.state.now() && self.book.scheduled.insert((at, unit.to_owned())) {
            self.state.schedule(
                at,
                0,
                &self.id,
                None,
                JobKind::Ledger {
                    unit: unit.to_owned(),
                },
            )?;
        }
        Ok(())
    }

    fn available(&self, unit: &str) -> Decimal {
        self.book
            .blocks
            .iter()
            .filter(|b| b.unit == unit && b.available(self.state.now()))
            .map(|b| b.balance)
            .sum()
    }
}

// A stale wakeup after deactivation/deletion must not buy a replacement grant.
pub(crate) fn wake(state: &mut State, id: &str, unit: &str, scheduled: Instant) -> Result<()> {
    let Some(customer) = customers::resolve(state, Some(id), None) else {
        return Ok(());
    };
    let mut account = Account::load(state, customer)?;
    account.book.scheduled.remove(&(scheduled, unit.to_owned()));
    let mut changed = account
        .book
        .rules
        .get(unit)
        .is_some_and(|r| r.active == scheduled);
    let mut allocation_due = false;
    for i in 0..account.book.blocks.len() {
        let b = &account.book.blocks[i];
        if b.deleted || b.unit != unit {
            continue;
        }
        changed |= b.effective == scheduled && b.balance > ZERO;
        for invoice in b.funding.clone() {
            changed |= account.issue_draft(&invoice)?;
        }
        let b = &account.book.blocks[i];
        if b.allocation.is_some() {
            allocation_due |= b.balance > ZERO && b.expiry == Some(scheduled);
        } else {
            changed |= account.expire(i)?;
        }
    }
    // Replay will expire the allocation and evaluate the final pool once,
    // including other blocks changing at the same instant.
    if changed && !allocation_due {
        account.evaluate(unit)?;
    }
    account.save()
}

/// Cash side of a synthetic subscription checkout, in the caller's transaction.
pub fn checkout_cash(
    state: &mut State,
    customer: &str,
    delta: Decimal,
    invoice: Option<&str>,
    description: Value,
) -> Result<Value> {
    let owner = customers::resolve(state, Some(customer), None).context("inactive customer")?;
    let mut account = Account::load(state, owner)?;
    let action = if invoice.is_some() {
        "applied_to_invoice"
    } else {
        "manual_adjustment"
    };
    let row = account.post_cash(delta, action, invoice, None, description)?;
    account.save()?;
    Ok(row)
}

pub(crate) fn carryover(
    state: &mut State,
    customer: &str,
    invoice: &str,
    amount: Decimal,
) -> Result<Value> {
    let owner = customers::resolve(state, Some(customer), None).context("payer")?;
    let mut account = Account::load(state, owner)?;
    let row = account.post_cash(
        -amount,
        "small_invoice_carryover",
        Some(invoice),
        None,
        Value::Null,
    )?;
    account.save()?;
    Ok(row)
}

pub(crate) fn credit_invoice(
    state: &mut State,
    customer: &str,
    invoice: &str,
    note: &str,
    amount: Decimal,
) -> Result<()> {
    let owner = customers::resolve(state, Some(customer), None).context("payer")?;
    let mut account = Account::load(state, owner)?;
    account.post_cash(
        amount,
        "credit_note_applied",
        Some(invoice),
        Some(note),
        Value::Null,
    )?;
    account.save()
}

// Private observation uses the same eligibility as the public balance summary.
// Keep pending funding, excess debt, descriptions and payment data out of it.
pub(crate) fn monitor_balances(id: &str, data: &Value, now: Instant) -> Result<Vec<Value>> {
    let book: Book = serde_json::from_value(data.clone())?;
    let units: BTreeSet<_> = book
        .blocks
        .iter()
        .map(|b| b.unit.as_str())
        .chain(book.entries.iter().filter_map(|e| e["currency"].as_str()))
        .collect();
    let mut rows = vec![];
    for unit in units {
        let eligible: Vec<_> = book
            .blocks
            .iter()
            .filter(|b| b.unit == unit && b.available(now))
            .collect();
        let balance: Decimal = eligible.iter().map(|b| b.balance).sum();
        let entry = book
            .entries
            .iter()
            .rev()
            .find(|row| row["currency"] == unit)
            .unwrap_or(&Value::Null);
        rows.push(json!({"type":"credit","id":format!("{id}/{unit}"),"customer_id":id,"currency":unit,
            "balance":balance.normalize().to_string(),"ledger_entry_id":entry["id"],
            "invoice_id":entry["invoice_id"],"entry_type":entry["entry_type"],"entry_status":entry["entry_status"],
            "block_id":entry["credit_block"]["id"],"eligible_blocks":eligible.iter().map(|b|&b.id).collect::<Vec<_>>()}));
    }
    Ok(rows)
}
