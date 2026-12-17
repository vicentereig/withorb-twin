//! Private reporting inputs. The caller owns the runtime transaction. No HTTP routes.
mod aging;
mod control;
mod journal;
mod revenue;

pub use aging::{Receivable, aging};
pub(crate) use control::Action;
pub use journal::{Axis, Line};
pub use revenue::report;

use crate::{
    rating::{Amount, decimal, display},
    runtime::{Instant, State},
    subscriptions::Calendar,
};
use anyhow::{Context, Result, ensure};
use chrono::{Datelike, Months, NaiveDate as Date};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const BOOK: &str = "reporting.journal";

#[derive(Serialize, Deserialize, Default)]
struct Book {
    history: Vec<Lock>,
    revisions: Vec<Revision>,
}

#[derive(Serialize, Deserialize)]
struct Revision {
    source: String,
    recorded: Instant,
    first_open: Option<Date>,
    line: Line,
    #[serde(skip_serializing_if = "Option::is_none")]
    invoice_basis: Option<journal::InvoiceBasis>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Transition {
    Pending,
    Closed,
    Open,
}

#[derive(Serialize, Deserialize)]
struct Lock {
    sequence_number: usize,
    at: Instant,
    month: Date,
    status: Transition,
    first_open: Option<Date>,
}

impl Book {
    fn load(state: &State) -> Result<Self> {
        state
            .resources
            .get(BOOK)
            .cloned()
            .map(serde_json::from_value)
            .transpose()
            .map(Option::unwrap_or_default)
            .map_err(Into::into)
    }

    fn first_open(&self) -> Option<Date> {
        self.history.last().and_then(|lock| lock.first_open)
    }

    fn save(self, state: &mut State) -> Result<()> {
        state
            .resources
            .insert(BOOK.into(), serde_json::to_value(self)?);
        Ok(())
    }
}

/// Each source is an immutable upstream revision ID. Resubmission is safe even
/// after a later correction, close or restart. The line itself is a full snapshot.
pub fn record(state: &mut State, source: String, line: Line) -> Result<bool> {
    record_revision(state, source, line, None)
}

fn record_revision(
    state: &mut State,
    source: String,
    line: Line,
    invoice_basis: Option<journal::InvoiceBasis>,
) -> Result<bool> {
    ensure!(!source.is_empty());
    let mut book = Book::load(state)?;
    if let Some(old) = book.revisions.iter().find(|r| r.source == source) {
        ensure!(
            old.line == line && old.invoice_basis == invoice_basis,
            "conflicting revision"
        );
        return Ok(false);
    }
    line.schedule(invoice_basis.as_ref())?;
    if let Some(old) = book.revisions.iter().rev().find(|r| r.line.id == line.id) {
        ensure!(
            old.line.currency == line.currency && old.line.dimensions == line.dimensions,
            "line identity changed"
        );
    }
    book.revisions.push(Revision {
        source,
        recorded: state.now(),
        first_open: book.first_open(),
        line,
        invoice_basis,
    });
    book.save(state)?;
    Ok(true)
}

pub fn history(state: &State) -> Result<Value> {
    Ok(serde_json::to_value(Book::load(state)?.history)?)
}

/// Validate authority and pending work in the same transaction as the lock.
fn transition(
    state: &mut State,
    runtime: &crate::runtime::Runtime,
    month: Date,
    status: Transition,
    key: &str,
) -> Result<()> {
    ensure!(runtime.admin(state, key) && month.day() == 1);
    let zone = &runtime.fixture()["timezone"];
    let next = month.checked_add_months(Months::new(1)).context("month")?;
    ensure!(
        next <= Calendar::new(zone)?.date(state.now())?,
        "unfinished month"
    );
    let mut book = Book::load(state)?;
    let pending = book
        .history
        .last()
        .filter(|x| x.status == Transition::Pending);
    let boundary = book.first_open();
    let first_open = match status {
        Transition::Pending => {
            ensure!(pending.is_none() && boundary.is_none_or(|d| month >= d));
            boundary
        }
        Transition::Closed => {
            ensure!(!state.has_due_work() && pending.is_some_and(|x| x.month == month));
            Some(next)
        }
        Transition::Open => {
            ensure!(pending.is_none() && boundary.is_some_and(|d| month < d));
            Some(month)
        }
    };
    book.history.push(Lock {
        sequence_number: book.history.len() + 1,
        at: state.now(),
        month,
        status,
        first_open,
    });
    book.save(state)
}

fn plan(state: &State, invoice: &Value, at: Instant) -> Result<Option<String>> {
    let Some(id) = invoice["subscription"]["id"].as_str() else {
        return Ok(None);
    };
    let Some(sub) = crate::subscriptions::load(state, id)? else {
        return Ok(None);
    };
    Ok(sub
        .assignments
        .iter()
        .rev()
        .find(|a| a.start <= at)
        .and_then(|a| a.plan_at(at)["id"].as_str())
        .map(str::to_owned))
}

fn notes<'a>(state: &'a State, invoice: &'a str) -> impl Iterator<Item = &'a Value> {
    state.resources.iter().filter_map(move |(k, v)| {
        (k.starts_with("terms.credit_note.") && v["invoice_id"] == invoice).then_some(v)
    })
}
