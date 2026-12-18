//! Scope-local simulations. Call inside the caller's SQLite transaction.
//! No route registration, sockets, clock of our own or financial postings.
pub mod exports;
pub(crate) mod native;
mod service;
pub mod sync;
pub(crate) use service::{
    Action, dispatch, external_accepted, handed_off, issued, preflight, reopened, schedule_sweep,
    sweep, synchronous, validate,
};

use crate::runtime::{Instant, State};
use anyhow::{Context, Result, ensure};
use chrono::TimeDelta;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const STORE: &str = "providers.operations";

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    ExternalInvoice,
    Customer,
    Invoice,
    Transaction,
    CreditNote,
    DeleteCreditNote,
    Charge,
    TaxCalculation,
    TaxReport,
    TaxReversal,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Accepted,
    LostAck,
    Unavailable,
    Rejected,
    Reconciled,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Attempt {
    pub id: String,
    pub at: Instant,
    pub outcome: Outcome,
    pub event: Option<String>,
    pub failure_reason: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Work {
    pub id: String,
    pub kind: Kind,
    pub destination: String,
    pub resource: String,
    pub revision: String,
    pub reference: String,
    pub request: Value,
    pub source: Value,
    pub dependency: Option<String>,
    pub due: Option<Instant>,
    // A scheduled send consumed while fully credited is distinct from a
    // failed attempt awaiting an operator's decision.
    #[serde(default)]
    pub suspended: bool,
    pub attempts: Vec<Attempt>,
    pub acknowledged: bool,
    // Only an explicit accounting resync may replace this remote ID. Once
    // replaced, even an unacknowledged write must reconcile by reference.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    replacing: Option<String>,
}

#[derive(Serialize, Deserialize)]
pub struct Record {
    pub id: String,
    pub accepted_at: Instant,
    pub request: Value,
    pub response: Value,
}

#[derive(Default, Serialize, Deserialize)]
pub struct Queue {
    pub jobs: BTreeMap<String, Work>,
    // Independent destination state. A record can exist without an ACK.
    pub records: BTreeMap<String, Record>,
}

impl Queue {
    pub fn load(state: &State) -> Result<Self> {
        Ok(state
            .resources
            .get(STORE)
            .cloned()
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or_default())
    }

    pub fn save(self, state: &mut State) -> Result<()> {
        state
            .resources
            .insert(STORE.into(), serde_json::to_value(self)?);
        Ok(())
    }

    pub fn enqueue(&mut self, state: &mut State, mut job: Work) -> Result<String> {
        ensure!(
            !job.destination.is_empty()
                && !job.resource.is_empty()
                && !job.reference.is_empty()
                && !job.revision.is_empty(),
            "Missing provider identity"
        );
        let key = job.key();
        if let Some(old) = self.jobs.values().find(|old| old.key() == key) {
            ensure!(
                old.resource == job.resource
                    && old.revision == job.revision
                    && old.request == job.request
                    && old.dependency == job.dependency,
                "Conflicting provider reference"
            );
            return Ok(old.id.clone());
        }
        if let Some(parent) = &job.dependency {
            let parent = self
                .jobs
                .get(parent)
                .context("Unknown provider dependency")?;
            ensure!(parent.destination == job.destination);
        }
        let id = state.allocate("provider")?;
        job.id = id.clone();
        job.due = Some(state.now());
        self.jobs.insert(id.clone(), job);
        Ok(id)
    }

    pub fn record(&self, id: &str) -> Option<&Record> {
        self.records.get(&self.jobs.get(id)?.key())
    }

    pub fn retry(&mut self, state: &State, id: &str) -> Result<()> {
        let job = self
            .jobs
            .get_mut(id)
            .context("Unknown provider operation")?;
        ensure!(
            !job.acknowledged
                && job.due.is_none()
                && !job.suspended
                && !sync::memo_voided(state, job),
            "Not awaiting operator retry"
        );
        job.due = Some(state.now());
        Ok(())
    }

    /// Drive one due dispatch. The caller supplies only synthetic provider
    /// output. After remote acceptance we always read by stable reference
    /// before considering another write, even if the next script says fail.
    pub fn dispatch(
        &mut self,
        state: &mut State,
        id: &str,
        outcome: Outcome,
        response: Value,
        mut invoice: Option<&mut Value>,
    ) -> Result<bool> {
        let job = self
            .jobs
            .get_mut(id)
            .context("Unknown provider operation")?;
        if job.acknowledged || job.due.is_none_or(|t| t > state.now()) {
            return Ok(false);
        }
        // A parent ACK or a queued retry can arrive before the next sweep.
        if sync::memo_voided(state, job) {
            job.due = None;
            return Ok(true);
        }
        let key = job.key();
        if job.kind == Kind::ExternalInvoice {
            let doc = invoice.as_deref().context("External invoice required")?;
            ensure!(doc["id"] == job.resource && doc["issued_at"] == job.revision);
            if doc["status"] != "issued" {
                return Ok(false);
            }
            // A rejected send is still editable. Lost acknowledgments must
            // reconcile the exact accepted request by reference.
            if !self.records.contains_key(&key) {
                sync::receivable(doc, &mut job.request)?;
            }
        }
        let job = &self.jobs[id];
        let mut request = job.request.clone();
        if let Some(parent) = &job.dependency {
            if !self.jobs[parent].acknowledged {
                return Ok(false);
            }
            let record = self.record(parent).context("Missing parent")?;
            request["parent_id"] = json!(record.id);
            request["provider_customer_id"] = if job.kind == Kind::Invoice {
                json!(record.id)
            } else {
                record.request["provider_customer_id"].clone()
            };
        }
        let mut failure_reason = None;
        let outcome = if job.kind == Kind::DeleteCreditNote {
            let target = job.key_for(Kind::CreditNote);
            if let Some(record) = self.records.get(&target) {
                ensure!(request["remote_id"] == record.id, "Credit memo changed");
                ensure!(outcome != Outcome::Reconciled, "Memo still present");
                if matches!(outcome, Outcome::Accepted | Outcome::LostAck) {
                    self.records.remove(&target);
                }
                outcome
            } else {
                // A delete can also lose its ACK. Absence confirms the effect.
                Outcome::Reconciled
            }
        } else if let Some(existing) = self.records.get(&key)
            && job.replacing.as_ref() != Some(&existing.id)
        {
            ensure!(existing.request == request, "Provider record mismatch");
            Outcome::Reconciled
        } else {
            ensure!(outcome != Outcome::Reconciled, "No prior acceptance");
            failure_reason = sync::mapping_error(job, &request, &self.jobs)?.map(str::to_owned);
            let outcome = if failure_reason.is_some() {
                Outcome::Rejected
            } else {
                outcome
            };
            if matches!(outcome, Outcome::Accepted | Outcome::LostAck) {
                self.records.insert(
                    key,
                    Record {
                        id: state.allocate("remote")?,
                        accepted_at: state.now(),
                        request,
                        response,
                    },
                );
            }
            outcome
        };
        let customer = self.records.get(&job.key()).map(|r| {
            if job.kind == Kind::Customer {
                json!(r.id)
            } else {
                r.request["provider_customer_id"].clone()
            }
        });
        let job = self.jobs.get_mut(id).unwrap();
        let mut attempt = Attempt {
            id: state.allocate("sync")?,
            at: state.now(),
            outcome,
            event: None,
            failure_reason,
        };
        job.acknowledged = matches!(outcome, Outcome::Accepted | Outcome::Reconciled);
        job.due = None;
        if job.acknowledged {
            job.replacing = None;
        }
        // A terminal event closes the previous retry window, even if its
        // last outcome was transient. Operator retries get a fresh window.
        let transient = job
            .attempts
            .iter()
            .rev()
            .take_while(|a| {
                a.event.is_none() && matches!(a.outcome, Outcome::LostAck | Outcome::Unavailable)
            })
            .count();
        if matches!(outcome, Outcome::LostAck | Outcome::Unavailable)
            && job.destination == "netsuite"
            && transient < 3
        {
            job.due = Some(
                state
                    .now()
                    .checked_add_signed(TimeDelta::seconds(5 << transient))
                    .context("Retry time overflow")?,
            );
        } else if let Some((name, fields)) = sync::event(job, &attempt, invoice.take(), customer)? {
            attempt.event = Some(crate::webhooks::publish(state, id, &name, fields)?);
        }
        job.attempts.push(attempt);
        Ok(true)
    }
}

impl Work {
    fn key(&self) -> String {
        self.key_for(self.kind)
    }

    fn key_for(&self, kind: Kind) -> String {
        // JSON arrays avoid separator collisions in external IDs.
        json!([self.destination, kind, self.reference]).to_string()
    }

    fn new(
        kind: Kind,
        destination: &str,
        source: &Value,
        revision: &str,
        reference: &str,
        request: Value,
    ) -> Result<Self> {
        Ok(Self {
            id: String::new(),
            kind,
            destination: destination.into(),
            resource: field(source, "id")?.into(),
            revision: revision.into(),
            reference: reference.into(),
            request,
            source: source.clone(),
            dependency: None,
            due: None,
            suspended: false,
            attempts: vec![],
            acknowledged: false,
            replacing: None,
        })
    }

    /// Payments chooses gateway, method, amount and tax inputs. An attempt
    /// ID (charge) or versioned calculation/report ID (tax) is the key.
    pub fn payment(kind: Kind, destination: &str, request: Value) -> Result<Self> {
        match kind {
            Kind::Charge => ensure!(matches!(destination, "stripe_charge" | "adyen")),
            Kind::TaxCalculation | Kind::TaxReport | Kind::TaxReversal => ensure!(matches!(
                destination,
                "stripe" | "avalara" | "anrok" | "taxjar" | "numeral" | "sphere"
            )),
            _ => anyhow::bail!("Expected payment or tax operation"),
        }
        Self::new(
            kind,
            destination,
            &request,
            field(&request, "revision")?,
            &json!([field(&request, "id")?, field(&request, "revision")?]).to_string(),
            request.clone(),
        )
    }
}

fn field<'a>(v: &'a Value, name: &str) -> Result<&'a str> {
    v[name]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("Missing provider field")
}
