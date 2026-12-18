use super::{Instant, Runtime, instant, sha256};
use anyhow::{Context, Result, ensure};
use chrono::TimeDelta;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};

mod billing;
mod queue;
mod webhooks;
mod workers;
pub(super) use queue::Execution;
pub use queue::{Cause, Stage, StageEvent, StageInput, Transition};
pub(super) use workers::Workers;

enum Progress {
    Done(Value),
    Continue,
    Post(Box<webhooks::Send>),
}

pub(super) enum Drive<'a> {
    Advance(&'a str),
    Automatic(Instant, u64),
    Drain(u32),
    Step,
}

// Pinned guide, sources/llms-full.txt lines 16306–16318.
const RETRIES: [u32; 7] = [5, 300, 1800, 7200, 18000, 36000, 36000];

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Success,
    Rejection,
    Timeout,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Operation {
    Http,
    Adjust,
    Deliver,
    S3Read,
    S3Ack,
    Stage,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step {
    delay_seconds: u32,
    priority: i32,
}

#[derive(Clone, Serialize, Deserialize)]
pub enum JobKind {
    S3,
    Metering {
        rows: usize,
    },
    Rate {
        revision: u64,
    },
    PostCredits {
        revision: u64,
    },
    RefreshInvoices {
        revision: u64,
    },
    EvaluateAlerts {
        revision: Option<u64>,
        observation: u64,
    },
    Webhook(webhooks::Delivery),
    CustomerCleanup,
    ExpireSubscriptionChange,
    Migration,
    Backfill,
    Invoice,
    Provider,
    AccountingSweep,
    Ledger {
        unit: String,
    },
    FollowUp(VecDeque<Step>),
    Deliver {
        event_id: String,
        attempt: usize,
    },
}

#[derive(Clone, Serialize, Deserialize)]
struct Job {
    id: String,
    due: Instant,
    priority: i32,
    sequence: u64,
    correlation: String,
    parent: Option<String>,
    kind: JobKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    metadata: Option<queue::Metadata>,
}

impl Job {
    fn order(&self) -> (Instant, i32, u64) {
        (self.due, self.priority, self.sequence)
    }

    fn trace(&self) -> Value {
        let mut trace = json!({
            "id": self.id, "due": self.due, "priority": self.priority,
            "sequence": self.sequence, "parent": self.parent, "correlation": self.correlation,
            "kind": self.kind.stage(),
        });
        match &self.kind {
            JobKind::Rate { revision }
            | JobKind::PostCredits { revision }
            | JobKind::RefreshInvoices { revision } => trace["usage_revision"] = json!(revision),
            JobKind::EvaluateAlerts {
                revision,
                observation,
            } => {
                trace["usage_revision"] = json!(revision);
                trace["observation"] = json!(observation);
            }
            JobKind::Webhook(d) => d.trace(&mut trace),
            JobKind::Deliver { event_id, attempt } => {
                trace["event_id"] = json!(event_id);
                trace["attempt"] = json!(attempt + 1);
            }
            _ => {}
        }
        if let Some(meta) = &self.metadata {
            meta.trace(&mut trace);
        }
        trace
    }
}

#[derive(Serialize, Deserialize)]
struct Change {
    at: Instant,
    customer_hash: String,
    correlation: String,
    delta: i64,
    balance: i64,
}

#[derive(Serialize, Deserialize)]
struct Event {
    id: String,
    correlation: String,
    at: Instant,
    #[serde(deserialize_with = "crate::json::value")]
    payload: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    event_type: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    customer_id: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Callback {
    id: String,
    correlation: String,
    at: Instant,
    payload_sha256: String,
}

#[derive(Default, Serialize, Deserialize)]
struct FakeReceiver {
    outcomes: VecDeque<Outcome>,
    callbacks: Vec<Callback>,
}

impl FakeReceiver {
    // Simulate timeout after receipt. The receiver can observe a delivery
    // even if the sender never receives an acknowledgement.
    fn receive(&mut self, event: &Event, at: Instant) -> Result<Outcome> {
        self.callbacks.push(Callback {
            id: event.id.clone(),
            correlation: event.correlation.clone(),
            at,
            payload_sha256: sha256(&serde_json::to_vec(&event.payload)?),
        });
        Ok(self.outcomes.pop_front().unwrap_or(Outcome::Success))
    }
}

#[derive(Serialize, Deserialize)]
struct Attempt {
    event_id: String,
    correlation: String,
    at: Instant,
    number: usize,
    outcome: Outcome,
    endpoint_id: Option<String>,
    status: Option<u16>,
}

#[derive(Serialize, Deserialize)]
pub struct State {
    #[serde(skip)]
    pub(crate) journal: super::live::Journal,
    #[serde(default)]
    pub(super) generation: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    queue: Option<queue::Queue>,
    #[serde(skip)]
    current: Option<(String, StageInput)>,
    now: Instant,
    seed: String,
    sequence: u64,
    // Domain modules own names within these maps. Neither map is serialized
    // by inspection. Only explicitly selected diagnostic fields leave the run.
    #[serde(deserialize_with = "crate::json::values")]
    pub resources: BTreeMap<String, Value>,
    #[serde(deserialize_with = "crate::json::values")]
    pub replay: BTreeMap<String, Value>,
    jobs: Vec<Job>,
    executed: Vec<Job>,
    outbox: Vec<Event>,
    attempts: Vec<Attempt>,
    changes: Vec<Change>,
    adjustments: VecDeque<Outcome>,
    #[serde(default)]
    pub(crate) http_outcomes: VecDeque<Outcome>,
    #[serde(default)]
    pub(crate) webhooks: crate::webhooks::Registry,
    #[serde(default)]
    pub(crate) storage: crate::s3::Storage,
    receiver: FakeReceiver,
}

impl State {
    pub(super) fn new(run: &super::Run) -> Self {
        Self {
            journal: Default::default(),
            generation: 0,
            queue: queue::Queue::new(&run.scope, &run.settings.execution),
            current: None,
            now: run.anchor,
            seed: run.fingerprint.clone(),
            sequence: 0,
            resources: BTreeMap::new(),
            replay: BTreeMap::new(),
            jobs: vec![],
            executed: vec![],
            outbox: vec![],
            attempts: vec![],
            changes: vec![],
            adjustments: VecDeque::new(),
            http_outcomes: VecDeque::new(),
            webhooks: Default::default(),
            storage: Default::default(),
            receiver: FakeReceiver::default(),
        }
    }

    pub fn now(&self) -> Instant {
        self.now
    }

    pub(crate) fn has_due_work(&self) -> bool {
        self.jobs.iter().any(|job| job.due <= self.now)
    }

    // Count rows, not jobs. A single admission can cover the entire HTTP
    // batch, and retries replace their predecessor in the same transaction.
    pub(crate) fn can_meter(&self, rows: usize) -> bool {
        const MAX_WAITING_ROWS: usize = 2_000;
        if !self.is_queued() || rows == 0 {
            return true;
        }
        let waiting: usize = self
            .jobs
            .iter()
            .filter_map(|job| match job.kind {
                JobKind::Metering { rows } => Some(rows),
                _ => None,
            })
            .sum();
        rows <= MAX_WAITING_ROWS.saturating_sub(waiting)
    }

    fn next_sequence(&mut self) -> Result<u64> {
        self.sequence = self.sequence.checked_add(1).context("ID overflow")?;
        Ok(self.sequence)
    }

    pub fn allocate(&mut self, kind: &str) -> Result<String> {
        self.next_sequence()?;
        let hash = sha256(format!("{}:{}", self.seed, self.sequence).as_bytes());
        Ok(format!("{kind}_{}", &hash[..24]))
    }

    pub(crate) fn cancel_backfill(&mut self, id: &str) {
        self.cancel(|job| matches!(job.kind, JobKind::Backfill) && job.correlation == id);
    }

    pub fn cancel_terms_jobs(&mut self, id: &str) {
        self.cancel(|job| {
            matches!(
                job.kind,
                JobKind::ExpireSubscriptionChange | JobKind::Migration
            ) && job.correlation == id
        });
    }

    pub(crate) fn wake_invoice(&mut self, at: Instant) -> Result<()> {
        if at > self.now
            && !self
                .jobs
                .iter()
                .any(|j| matches!(j.kind, JobKind::Invoice) && j.requested_due() == at)
        {
            self.schedule(at, 20, "invoices", None, JobKind::Invoice)?;
        }
        Ok(())
    }

    pub fn schedule(
        &mut self,
        due: Instant,
        priority: i32,
        correlation: &str,
        parent: Option<String>,
        kind: JobKind,
    ) -> Result<()> {
        let input = self
            .current
            .as_ref()
            .map(|(_, input)| *input)
            .unwrap_or_else(|| StageInput {
                cause: match kind {
                    JobKind::S3 => Cause::S3,
                    JobKind::FollowUp(_) | JobKind::Deliver { .. } => Cause::Fixture,
                    _ => Cause::Scheduler,
                },
                input_revision: crate::events::version(self),
            });
        self.schedule_with_input(due, priority, correlation, parent, kind, input)
    }

    pub fn emit(
        &mut self,
        correlation: &str,
        payload: Value,
        parent: Option<String>,
    ) -> Result<String> {
        if let Some(id) = crate::webhooks::publish_intent(self, correlation, &payload)? {
            return Ok(id);
        }
        let id = self.allocate("evt")?;
        self.outbox.push(Event {
            id: id.clone(),
            correlation: correlation.to_owned(),
            at: self.now,
            payload,
            event_type: None,
            customer_id: None,
        });
        self.schedule(
            self.now,
            0,
            correlation,
            parent,
            JobKind::Deliver {
                event_id: id.clone(),
                attempt: 0,
            },
        )?;
        Ok(id)
    }

    pub(super) fn arrange(
        &mut self,
        operation: Operation,
        stage: Option<Stage>,
        outcomes: VecDeque<Outcome>,
    ) -> Result<()> {
        ensure!(matches!(operation, Operation::Stage) == stage.is_some());
        match operation {
            Operation::Http => self.http_outcomes = outcomes,
            Operation::Adjust => self.adjustments = outcomes,
            Operation::Deliver => self.receiver.outcomes = outcomes,
            Operation::S3Read => self.storage.read_outcomes = outcomes,
            Operation::S3Ack => self.storage.ack_outcomes = outcomes,
            Operation::Stage => self.arrange_stage(stage.context("Missing stage")?, outcomes)?,
        }
        Ok(())
    }

    fn after(&self, seconds: u32) -> Result<Instant> {
        self.now
            .checked_add_signed(TimeDelta::seconds(seconds.into()))
            .context("Clock overflow")
    }

    fn follow_up(
        &mut self,
        correlation: &str,
        parent: Option<String>,
        mut steps: VecDeque<Step>,
    ) -> Result<()> {
        if let Some(step) = steps.pop_front() {
            self.schedule(
                self.after(step.delay_seconds)?,
                step.priority,
                correlation,
                parent,
                JobKind::FollowUp(steps),
            )?;
        }
        Ok(())
    }

    fn execute(
        &mut self,
        runtime: &Runtime,
        job: &mut Job,
        calculation: workers::Calculation,
    ) -> Result<Outcome> {
        let parent = Some(job.id.clone());
        let requested_due = job.requested_due();
        match &mut job.kind {
            JobKind::S3 => {
                let parsed = match calculation {
                    workers::Calculation::File(file) => file,
                    _ => None,
                };
                crate::s3::deliver(runtime, self, &job.correlation, parent, parsed)?;
            }
            JobKind::Metering { .. } => {
                let input = job
                    .metadata
                    .as_ref()
                    .context("Missing metering input")?
                    .input;
                crate::events::meter(self, input.input_revision)?;
                match calculation {
                    workers::Calculation::Meters(quantities) => {
                        self.install_usage(&job.correlation, input, quantities)?
                    }
                    _ => self.publish_usage(runtime, &job.correlation, input)?,
                }
            }
            JobKind::Rate { revision } => {
                self.publish(Stage::Rating, *revision)?;
                let rated = match calculation {
                    workers::Calculation::Rated(rated) => rated,
                    _ => crate::rating::calculate(self, runtime)?,
                };
                self.schedule_posting(&job.correlation, *revision, rated)?;
            }
            JobKind::PostCredits { revision } => {
                self.post_credits(runtime, &job.correlation, *revision)?;
            }
            JobKind::RefreshInvoices { revision } => self.refresh_invoices(runtime, *revision)?,
            JobKind::EvaluateAlerts {
                revision,
                observation,
            } => {
                self.evaluate_alerts(runtime, *revision, *observation)?;
            }
            JobKind::Webhook(_) => unreachable!("Webhook dispatch runs outside the transaction"),
            JobKind::Backfill => {
                crate::events::transition(self, &job.correlation)?;
                if self.is_queued() && crate::events::has_reports(self) {
                    let input = StageInput {
                        cause: Cause::Scheduler,
                        input_revision: crate::events::version(self),
                    };
                    self.publish_usage(runtime, &job.correlation, input)?;
                }
            }
            JobKind::ExpireSubscriptionChange => {
                crate::subscriptions::expire(self, &job.correlation)
            }
            JobKind::Migration => {
                crate::subscriptions::migration::process(self, &job.correlation, runtime)?
            }
            JobKind::CustomerCleanup => crate::customers::cleanup(self, &job.correlation),
            JobKind::Invoice => {}
            JobKind::Provider => crate::providers::dispatch(self, runtime, &job.correlation)?,
            JobKind::AccountingSweep => crate::providers::sweep(self, runtime)?,
            JobKind::Ledger { unit } => {
                crate::ledger::wake(self, &job.correlation, unit, requested_due)?
            }
            JobKind::FollowUp(remaining) => {
                self.emit(&job.correlation, json!({"source":job.id}), parent.clone())?;
                self.follow_up(&job.correlation, parent, std::mem::take(remaining))?;
            }
            JobKind::Deliver { event_id, attempt } => {
                let event = self
                    .outbox
                    .iter()
                    .find(|e| e.id == *event_id)
                    .context("Missing intent")?;
                let outcome = self.receiver.receive(event, self.now)?;
                self.attempts.push(Attempt {
                    event_id: event.id.clone(),
                    correlation: event.correlation.clone(),
                    at: self.now,
                    number: *attempt + 1,
                    outcome,
                    endpoint_id: None,
                    status: None,
                });
                if !self.is_queued()
                    && !matches!(outcome, Outcome::Success)
                    && let Some(delay) = RETRIES.get(*attempt)
                {
                    self.schedule(
                        self.after(*delay)?,
                        job.priority,
                        &job.correlation,
                        parent,
                        JobKind::Deliver {
                            event_id: event_id.clone(),
                            attempt: *attempt + 1,
                        },
                    )?;
                }
                return Ok(outcome);
            }
        }
        if matches!(
            job.kind,
            JobKind::Invoice | JobKind::Ledger { .. } | JobKind::Migration
        ) || (matches!(job.kind, JobKind::S3 | JobKind::Backfill) && !self.is_queued())
        {
            crate::ledger::reconcile(self, runtime)?;
            crate::invoices::reconcile(self, runtime)?;
        }
        Ok(Outcome::Success)
    }

    fn finish(&mut self, job: Job, outcome: Outcome) -> Result<()> {
        if matches!(outcome, Outcome::Success) {
            self.record(&job, Transition::Completed, Some(outcome));
        } else if self.is_queued() {
            // Only deliveries can fail after producing an observable receipt.
            self.retry(&job, outcome, &RETRIES)?;
        }
        if matches!(
            job.kind,
            JobKind::S3
                | JobKind::Metering { .. }
                | JobKind::Rate { .. }
                | JobKind::PostCredits { .. }
                | JobKind::RefreshInvoices { .. }
                | JobKind::EvaluateAlerts { .. }
                | JobKind::Backfill
                | JobKind::ExpireSubscriptionChange
                | JobKind::Migration
                | JobKind::CustomerCleanup
                | JobKind::Invoice
                | JobKind::Ledger { .. }
                | JobKind::Provider
        ) {
            super::live::Journal::stage(self, job.id.clone());
        }
        self.executed.push(job);
        Ok(())
    }

    fn drive(
        &mut self,
        runtime: &Runtime,
        target: Option<Instant>,
        limit: u32,
        step: bool,
        count: &mut u32,
    ) -> Result<Progress> {
        let target = target.unwrap_or(self.now);
        ensure!(target >= self.now && limit <= 100_000 && (!step || self.is_queued()));
        loop {
            let heads = self.billing_heads();
            let next = self
                .jobs
                .iter()
                .enumerate()
                .filter(|(_, job)| self.eligible(job) && heads.includes(&job.kind))
                .min_by_key(|(_, j)| j.order());
            let next_due = next.map(|(_, j)| j.due);
            let Some((index, job)) =
                next.filter(|(_, j)| j.due <= target && !(step && *count == 1))
            else {
                self.now = target;
                return Ok(Progress::Done(
                    json!({"count":count, "now":self.now, "next_due":next_due}),
                ));
            };
            if *count == limit {
                return Ok(Progress::Done(
                    json!({"error":"job_limit","count":count,"now":self.now,
                    "next_due":next_due,"pending":self.pending(&Filter::default())}),
                ));
            }
            *count += 1;
            self.now = self.now.max(job.due);
            if let JobKind::Webhook(d) = &job.kind {
                let send = self.prepare(job, d)?;
                self.record(&send.job, Transition::Started, None);
                return Ok(Progress::Post(Box::new(send)));
            }
            let mut job = self.jobs.swap_remove(index);
            self.record(&job, Transition::Started, None);
            self.current = job.metadata.as_ref().map(|m| (job.id.clone(), m.input));
            let result = self.execute(runtime, &mut job, workers::Calculation::Serial);
            self.current = None;
            self.finish(job, result?)?;
        }
    }

    fn pending(&self, filter: &Filter) -> Vec<Value> {
        let mut jobs: Vec<_> = self
            .jobs
            .iter()
            .filter(|j| filter.includes(j.due, &j.correlation))
            .collect();
        jobs.sort_by_key(|j| j.order());
        jobs.into_iter().map(Job::trace).collect()
    }

    // Keep the private inline inspection wire and durable format unchanged.
    // Only the projection thread needs the signed intent's catalog metadata.
    pub(super) fn monitor_inspection(&self) -> Result<Value> {
        let mut report = self.inspect(Query::default())?;
        if !self.is_queued() {
            for (event, row) in self
                .outbox
                .iter()
                .zip(report["outbox"].as_array_mut().unwrap())
            {
                if let Some((wire, owner)) = self.signed_metadata(&event.id, &event.payload) {
                    row["event_type"] = wire;
                    row["customer_id"] = owner;
                }
            }
        }
        Ok(report)
    }

    pub(super) fn inspect(&self, query: Query) -> Result<Value> {
        let filter = Filter::new(query, &self.changes)?;
        let changes: Vec<_> = self
            .changes
            .iter()
            .filter(|c| filter.includes(c.at, &c.correlation))
            .map(|c| {
                json!({
                    "at": c.at, "correlation": c.correlation,
                    "delta": c.delta, "balance": c.balance,
                })
            })
            .collect();
        let outbox: Vec<_> = self
            .outbox
            .iter()
            .filter(|e| filter.includes(e.at, &e.correlation))
            .map(|e| {
                let mut row = json!({"at": e.at, "correlation": e.correlation, "id": e.id});
                if let Some(wire) = &e.event_type {
                    row["event_type"] = json!(wire);
                }
                if let Some(id) = &e.customer_id {
                    row["customer_id"] = json!(id);
                }
                row
            })
            .collect();
        let callbacks: Vec<_> = self
            .receiver
            .callbacks
            .iter()
            .filter(|c| filter.includes(c.at, &c.correlation))
            .collect();
        let attempts: Vec<_> = self
            .attempts
            .iter()
            .filter(|a| filter.includes(a.at, &a.correlation))
            .map(|a| {
                let mut trace = json!({
                    "at": a.at, "correlation": a.correlation, "id": a.event_id,
                    "number": a.number, "outcome": a.outcome,
                });
                if let Some(id) = &a.endpoint_id {
                    trace["endpoint_id"] = json!(id);
                    trace["status"] = json!(a.status);
                }
                trace
            })
            .collect();
        let executed: Vec<_> = self
            .executed
            .iter()
            .filter(|j| filter.includes(j.due, &j.correlation))
            .map(Job::trace)
            .collect();
        let mut report = json!({
            "now": self.now, "balance": self.balance(), "replay_count": self.replay.len(),
            "changes": changes, "pending": self.pending(&filter), "executed": executed,
            "outbox": outbox, "attempts": attempts, "callbacks": callbacks,
        });
        if let Some(q) = &self.queue {
            report["queue"] = q.snapshot(&filter);
        }
        Ok(report)
    }

    fn balance(&self) -> i64 {
        self.resources
            .get("fixture.balance")
            .and_then(Value::as_i64)
            .unwrap_or_default()
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Query {
    customer: Option<String>,
    correlation: Option<String>,
    from: Option<String>,
    until: Option<String>,
}

#[derive(Default)]
struct Filter {
    correlations: Option<Vec<String>>,
    from: Option<Instant>,
    until: Option<Instant>,
}

impl Filter {
    fn new(q: Query, changes: &[Change]) -> Result<Self> {
        let from = q.from.as_deref().map(instant).transpose()?;
        let until = q.until.as_deref().map(instant).transpose()?;
        ensure!(from.zip(until).is_none_or(|(a, b)| a <= b));
        ensure!(q.customer.is_none() || q.correlation.is_none());
        let correlations = if let Some(customer) = q.customer {
            let hash = sha256(customer.as_bytes());
            Some(
                changes
                    .iter()
                    .filter(|c| c.customer_hash == hash)
                    .map(|c| c.correlation.clone())
                    .collect(),
            )
        } else {
            q.correlation.map(|id| vec![id])
        };
        Ok(Self {
            correlations,
            from,
            until,
        })
    }

    fn includes(&self, at: Instant, correlation: &str) -> bool {
        self.from.is_none_or(|t| t <= at)
            && self.until.is_none_or(|t| at < t)
            && self
                .correlations
                .as_ref()
                .is_none_or(|ids| ids.iter().any(|id| id == correlation))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Adjustment {
    key: String,
    customer: String,
    delta: i64,
    #[serde(default)]
    steps: VecDeque<Step>,
}

impl Runtime {
    // Test-only producer. The outer transaction consumes one scripted result
    // even when we roll back the SQLite write at the pre-commit fault point.
    pub(super) fn adjust(&self, request: Adjustment) -> Result<Value> {
        ensure!(!request.key.is_empty() && !request.customer.is_empty());
        let key = sha256(request.key.as_bytes());
        let digest = sha256(&serde_json::to_vec(&request)?);
        self.write_observed(|tx, batch| {
            let mut state = self.load(tx, "")?;
            if let Some(saved) = state.replay.get(&key) {
                ensure!(saved["digest"] == digest);
                return Ok(saved["response"].clone());
            }
            let outcome = state.adjustments.pop_front().unwrap_or(Outcome::Success);
            if !matches!(outcome, Outcome::Success) {
                self.save(tx, &state)?;
            }
            let mut point = tx.savepoint()?;
            let correlation = state.allocate("adj")?;
            let balance = state
                .balance()
                .checked_add(request.delta)
                .context("Balance overflow")?;
            state
                .resources
                .insert("fixture.balance".into(), json!(balance));
            state.changes.push(Change {
                at: state.now,
                customer_hash: sha256(request.customer.as_bytes()),
                correlation: correlation.clone(),
                delta: request.delta,
                balance,
            });
            let event_id = state.emit(&correlation, json!({"balance":balance}), None)?;
            state.follow_up(&correlation, None, request.steps)?;
            let response = json!({"balance":balance,"correlation":correlation,"event_id":event_id});
            state
                .replay
                .insert(key, json!({"digest":digest,"response":response}));
            let bytes = self.save(&point, &state)?;
            if !matches!(outcome, Outcome::Success) {
                point.rollback()?;
                point.commit()?;
                return Ok(json!({"error":"transaction_failed","outcome":outcome}));
            }
            point.commit()?;
            if state.is_queued() {
                batch.bytes = Some(bytes);
            }
            Ok(response)
        })
    }
}
