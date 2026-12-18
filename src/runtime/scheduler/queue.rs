//! Durable scheduler metadata. No handler inputs or error strings enter the trace.
use super::{Filter, Job, JobKind, Outcome, State};
use crate::runtime::{Instant, Scope, capture::Capture};
use crate::telemetry::{Attempt, Carrier, MAX_LINKS};
use anyhow::{Context, Result, ensure};
use chrono::TimeDelta;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

const HISTORY: usize = 1024;
const STAGE_RETRIES: &[u32] = &[1, 2];

#[derive(Default, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Mode {
    #[default]
    Inline,
    Queued,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(in crate::runtime) struct Execution {
    mode: Mode,
    // These are process options, never part of durable job identity.
    #[serde(skip_serializing)]
    pub(in crate::runtime) workers: Option<usize>,
    #[serde(skip_serializing)]
    pub(in crate::runtime) auto_tick_ms: Option<u64>,
    delay_seconds: BTreeMap<Stage, u32>,
    paused: BTreeSet<Stage>,
}

impl Execution {
    pub(in crate::runtime) fn queued(&self) -> bool {
        self.mode == Mode::Queued
    }

    pub(in crate::runtime) fn validate(&self) -> Result<()> {
        ensure!(
            self.queued()
                || (self.delay_seconds.is_empty()
                    && self.paused.is_empty()
                    && self.workers.is_none()
                    && self.auto_tick_ms.is_none())
        );
        ensure!((1..=8).contains(&self.workers.unwrap_or(1)));
        ensure!(
            self.auto_tick_ms
                .is_none_or(|ms| (20..=60_000).contains(&ms))
        );
        Ok(())
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    S3,
    Metering,
    Rating,
    Ledger,
    Invoice,
    Alert,
    Webhook,
    Backfill,
    SubscriptionChangeExpiry,
    Migration,
    CustomerCleanup,
    Provider,
    AccountingSweep,
    FollowUp,
    Deliver,
}

impl Stage {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::S3 => "s3",
            Self::Metering => "metering",
            Self::Rating => "rating",
            Self::Ledger => "ledger",
            Self::Invoice => "invoice",
            Self::Alert => "alert",
            Self::Webhook => "webhook",
            Self::Backfill => "backfill",
            Self::SubscriptionChangeExpiry => "subscription_change_expiry",
            Self::Migration => "migration",
            Self::CustomerCleanup => "customer_cleanup",
            Self::Provider => "provider",
            Self::AccountingSweep => "accounting_sweep",
            Self::FollowUp => "follow_up",
            Self::Deliver => "deliver",
        }
    }
}

impl JobKind {
    pub(super) fn stage(&self) -> Stage {
        match self {
            Self::S3 => Stage::S3,
            Self::Metering { .. } => Stage::Metering,
            Self::Rate { .. } => Stage::Rating,
            Self::PostCredits { .. } => Stage::Ledger,
            Self::RefreshInvoices { .. } => Stage::Invoice,
            Self::EvaluateAlerts { .. } => Stage::Alert,
            Self::Webhook(_) => Stage::Webhook,
            Self::CustomerCleanup => Stage::CustomerCleanup,
            Self::ExpireSubscriptionChange => Stage::SubscriptionChangeExpiry,
            Self::Migration => Stage::Migration,
            Self::Backfill => Stage::Backfill,
            Self::Invoice => Stage::Invoice,
            Self::Provider => Stage::Provider,
            Self::AccountingSweep => Stage::AccountingSweep,
            Self::Ledger { .. } => Stage::Ledger,
            Self::FollowUp(_) => Stage::FollowUp,
            Self::Deliver { .. } => Stage::Deliver,
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    Http,
    S3,
    Scheduler,
    Fixture,
}

impl Cause {
    pub(in crate::runtime) fn name(self) -> &'static str {
        match self {
            Self::Http => "http",
            Self::S3 => "s3",
            Self::Scheduler => "scheduler",
            Self::Fixture => "fixture",
        }
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub struct StageInput {
    pub cause: Cause,
    pub input_revision: u64,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Metadata {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    carrier: Option<Carrier>,
    scope: Scope,
    stage: Stage,
    pub(super) input: StageInput,
    attempt: usize,
    enqueued_at: Instant,
    delay_seconds: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    calendar_at: Option<Instant>,
}

impl Metadata {
    pub(super) fn trace(&self, trace: &mut Value) {
        if let Some(id) = self.carrier.as_ref().and_then(Carrier::trace_id) {
            trace["trace_id"] = json!(id);
        }
        trace["scope"] = json!(self.scope);
        trace["stage"] = json!(self.stage);
        trace["cause"] = json!(self.input.cause);
        trace["input_revision"] = json!(self.input.input_revision);
        trace["attempt"] = json!(self.attempt);
        trace["enqueued_at"] = json!(self.enqueued_at);
        trace["delay_seconds"] = json!(self.delay_seconds);
    }
}

impl Job {
    pub(super) fn requested_due(&self) -> Instant {
        if let Some(at) = self.metadata.as_ref().and_then(|m| m.calendar_at) {
            return at;
        }
        let delay = self.metadata.as_ref().map_or(0, |m| m.delay_seconds);
        self.due - TimeDelta::seconds(delay.into())
    }
}

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Transition {
    Enqueued,
    Started,
    Completed,
    Retry,
    Exhausted,
    Canceled,
}

#[derive(Serialize, Deserialize)]
pub struct StageEvent {
    pub event_sequence: u64,
    pub at: Instant,
    pub transition: Transition,
    pub outcome: Option<Outcome>,
    pub job: Value,
}

#[derive(Serialize, Deserialize)]
pub(super) struct Queue {
    #[serde(default)]
    pub(super) billing: super::billing::Billing,
    #[serde(skip)]
    capture: Capture,
    // At most one predecessor for each cumulative projection and MAX_LINKS
    // per open backfill. Neither map is projected into the inspection API.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    previous: BTreeMap<Stage, Carrier>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    staged: BTreeMap<String, Vec<Carrier>>,
    scope: Scope,
    delay_seconds: BTreeMap<Stage, u32>,
    paused: BTreeSet<Stage>,
    outcomes: BTreeMap<Stage, VecDeque<Outcome>>,
    event_sequence: u64,
    events: VecDeque<StageEvent>,
    exhausted: Vec<Job>,
}

impl Queue {
    pub(super) fn new(scope: &Scope, execution: &Execution) -> Option<Self> {
        execution.queued().then(|| Self {
            billing: Default::default(),
            capture: Capture::default(),
            previous: BTreeMap::new(),
            staged: BTreeMap::new(),
            scope: scope.clone(),
            delay_seconds: execution.delay_seconds.clone(),
            paused: execution.paused.clone(),
            outcomes: BTreeMap::new(),
            event_sequence: 0,
            events: VecDeque::new(),
            exhausted: Vec::new(),
        })
    }

    fn record(
        &mut self,
        now: Instant,
        job: &Job,
        transition: Transition,
        outcome: Option<Outcome>,
    ) {
        self.event_sequence += 1;
        if self.events.len() == HISTORY {
            self.events.pop_front();
        }
        let mut trace = job.trace();
        // Jobs accepted before opt-in have no parent or measured enqueue
        // time. Join their first observed attempt to its new trace.
        if self.capture.enabled()
            && trace.get("trace_id").is_none()
            && let Some(id) = self.capture.attempt_trace(job.sequence)
        {
            trace["trace_id"] = json!(id);
        }
        self.events.push_back(StageEvent {
            event_sequence: self.event_sequence,
            at: now,
            transition,
            outcome,
            job: trace,
        });
    }

    pub(super) fn snapshot(&self, filter: &Filter) -> Value {
        let events: Vec<_> = self
            .events
            .iter()
            .filter(|e| filter.includes(e.at, e.job["correlation"].as_str().unwrap_or_default()))
            .collect();
        let exhausted: Vec<_> = self
            .exhausted
            .iter()
            .filter(|j| filter.includes(j.due, &j.correlation))
            .map(Job::trace)
            .collect();
        json!({
            "delay_seconds": self.delay_seconds, "paused": self.paused,
            "revisions": self.billing.revisions,
            "event_sequence": self.event_sequence, "events": events, "exhausted": exhausted,
        })
    }
}

impl State {
    pub(in crate::runtime) fn attach_capture(&mut self, capture: &Capture) {
        if let Some(q) = &mut self.queue {
            q.capture = capture.clone();
        }
    }

    pub(in crate::runtime) fn sample_queue(&self, capture: &Capture) {
        if !capture.enabled() {
            return;
        }
        capture.sample(self.queue_samples());
    }

    pub(super) fn queue_samples(&self) -> crate::runtime::capture::Samples {
        // A retry gets a fresh sequence. Earliest due need not be oldest.
        let mut stages = BTreeMap::new();
        for job in &self.jobs {
            if let Some(meta) = &job.metadata {
                let (depth, seq, oldest) =
                    stages
                        .entry(meta.stage)
                        .or_insert((0, job.sequence, &meta.carrier));
                *depth += 1;
                if job.sequence < *seq {
                    *seq = job.sequence;
                    *oldest = &meta.carrier;
                }
            }
        }
        stages
            .into_iter()
            .map(|(stage, (depth, _, oldest))| (stage, (depth, oldest.clone())))
            .collect()
    }

    pub(crate) fn observe_acceptance(
        &mut self,
        cause: Cause,
        accepted: usize,
        duplicates: usize,
        backfill: Option<&str>,
    ) {
        let Some(q) = &mut self.queue else { return };
        if !q.capture.enabled() {
            return;
        }
        q.capture.accept(cause, accepted, duplicates);
        if accepted > 0
            && let Some(id) = backfill
        {
            let inputs = q.staged.entry(id.to_owned()).or_default();
            if inputs.len() < MAX_LINKS
                && let Some(carrier) = q.capture.enqueue(Stage::Backfill, cause)
            {
                inputs.push(carrier);
            }
        }
    }

    pub(crate) fn observe_reflection(&mut self, id: &str) {
        if let Some(q) = &mut self.queue
            && let Some(inputs) = q.staged.remove(id)
        {
            q.capture.link_staged(&inputs);
        }
    }

    pub(crate) fn observe_file_retry(&self, outcome: Outcome) {
        if let Some(q) = &self.queue {
            q.capture.file_retry(outcome);
        }
    }

    pub(super) fn begin_ack(&self) {
        if let Some(q) = &self.queue {
            q.capture.begin_ack();
        }
    }

    pub fn is_queued(&self) -> bool {
        self.queue.is_some()
    }

    pub fn pending_jobs(&self) -> Vec<Value> {
        self.pending(&Filter::default())
    }

    pub fn queue_snapshot(&self) -> Option<Value> {
        self.queue.as_ref().map(|q| q.snapshot(&Filter::default()))
    }

    pub fn stage_events(&self) -> impl Iterator<Item = &StageEvent> {
        self.queue.iter().flat_map(|q| q.events.iter())
    }

    fn queue_mut(&mut self) -> Result<&mut Queue> {
        self.queue.as_mut().context("Queued execution required")
    }

    pub(in crate::runtime) fn delay(&mut self, stage: Stage, seconds: u32) -> Result<()> {
        let q = self.queue_mut()?;
        if seconds == 0 {
            q.delay_seconds.remove(&stage);
        } else {
            q.delay_seconds.insert(stage, seconds);
        }
        Ok(())
    }

    pub(in crate::runtime) fn pause(&mut self, stage: Stage, paused: bool) -> Result<()> {
        let q = self.queue_mut()?;
        if paused {
            q.paused.insert(stage);
        } else {
            q.paused.remove(&stage);
        }
        Ok(())
    }

    pub(super) fn arrange_stage(
        &mut self,
        stage: Stage,
        outcomes: VecDeque<Outcome>,
    ) -> Result<()> {
        ensure!(!matches!(stage, Stage::Webhook | Stage::Deliver));
        self.queue_mut()?.outcomes.insert(stage, outcomes);
        Ok(())
    }

    pub(super) fn stage_outcome(&mut self, stage: Stage) -> Outcome {
        self.queue
            .as_mut()
            .and_then(|q| q.outcomes.get_mut(&stage))
            .and_then(VecDeque::pop_front)
            .unwrap_or(Outcome::Success)
    }

    pub fn eligible_sequences(&self) -> BTreeSet<u64> {
        let heads = self.billing_heads();
        self.jobs
            .iter()
            .filter(|j| self.eligible(j) && heads.includes(&j.kind))
            .map(|j| j.sequence)
            .collect()
    }

    pub(super) fn eligible(&self, job: &Job) -> bool {
        self.queue.as_ref().is_none_or(|q| {
            !q.paused.contains(&job.kind.stage())
                && (!matches!(job.kind, JobKind::S3)
                    || self.can_meter(self.storage.waiting_for(&job.correlation)))
        })
    }

    pub(super) fn cancel(&mut self, matches: impl Fn(&Job) -> bool) {
        self.jobs.retain(|job| {
            if !matches(job) {
                return true;
            }
            if let Some(q) = &mut self.queue {
                q.record(self.now, job, Transition::Canceled, None);
            }
            false
        });
    }

    pub(super) fn record(&mut self, job: &Job, transition: Transition, outcome: Option<Outcome>) {
        if let Some(q) = &mut self.queue {
            if matches!(transition, Transition::Completed)
                && matches!(job.kind, JobKind::Metering { .. } | JobKind::Rate { .. })
            {
                let stage = job.kind.stage();
                let prior = q.previous.remove(&stage);
                if let Some(result) = q.capture.publish(prior.as_ref()) {
                    q.previous.insert(stage, result);
                }
            }
            if matches!(transition, Transition::Exhausted) && matches!(job.kind, JobKind::Backfill)
            {
                q.staged.remove(&job.correlation);
            }
            if q.capture.enabled()
                && let Some(meta) = &job.metadata
            {
                let key = (self.generation, job.sequence);
                match transition {
                    Transition::Started => q.capture.start(
                        key,
                        meta.stage,
                        Attempt {
                            stage: meta.stage.name(),
                            cause: meta.input.cause.name(),
                            attempt: meta.attempt,
                            virtual_wait_ms: (self.now - meta.enqueued_at).num_milliseconds().max(0)
                                as u64,
                            virtual_lateness_ms: (self.now - job.due).num_milliseconds().max(0)
                                as u64,
                            delay_seconds: meta.delay_seconds,
                        },
                        meta.carrier.as_ref(),
                    ),
                    Transition::Completed | Transition::Retry | Transition::Exhausted => {
                        q.capture.end(key, transition, outcome);
                    }
                    _ => {}
                }
            }
            q.record(self.now, job, transition, outcome);
        }
    }

    pub fn schedule_with_input(
        &mut self,
        due: Instant,
        priority: i32,
        correlation: &str,
        parent: Option<String>,
        kind: JobKind,
        input: StageInput,
    ) -> Result<()> {
        ensure!(due >= self.now);
        let stage = kind.stage();
        let metadata = self.queue.as_ref().map(|q| Metadata {
            carrier: q.capture.enqueue(stage, input.cause),
            scope: q.scope.clone(),
            stage,
            input,
            attempt: 1,
            enqueued_at: self.now,
            delay_seconds: q.delay_seconds.get(&stage).copied().unwrap_or_default(),
            calendar_at: matches!(kind, JobKind::Invoice | JobKind::Ledger { .. }).then_some(due),
        });
        let delay = metadata.as_ref().map_or(0, |m| m.delay_seconds);
        let due = due
            .checked_add_signed(TimeDelta::seconds(delay.into()))
            .context("Clock overflow")?;
        let job = Job {
            id: self.allocate("job")?,
            due,
            priority,
            sequence: self.sequence,
            correlation: correlation.to_owned(),
            parent: parent.or_else(|| self.current.as_ref().map(|(id, _)| id.clone())),
            kind,
            metadata,
        };
        self.enqueue(job);
        Ok(())
    }

    fn enqueue(&mut self, job: Job) {
        self.record(&job, Transition::Enqueued, None);
        self.jobs.push(job);
    }

    // Re-load the original job from the unmodified transaction snapshot. This
    // discards partial domain writes, emitted events, children and allocated IDs.
    pub(super) fn failed_stage(&mut self, index: usize, outcome: Outcome) -> Result<()> {
        let job = self.jobs.swap_remove(index);
        self.now = self.now.max(job.due);
        self.stage_outcome(job.kind.stage());
        self.record(&job, Transition::Started, None);
        self.retry(&job, outcome, STAGE_RETRIES)
    }

    pub(super) fn retry(&mut self, job: &Job, outcome: Outcome, delays: &[u32]) -> Result<()> {
        let mut next = job.clone();
        let meta = next.metadata.as_mut().context("Missing stage metadata")?;
        let Some(delay) = delays.get(meta.attempt - 1) else {
            self.record(job, Transition::Exhausted, Some(outcome));
            self.queue_mut()?.exhausted.push(next);
            return Ok(());
        };
        self.record(job, Transition::Retry, Some(outcome));
        meta.carrier = self
            .queue_mut()?
            .capture
            .enqueue(meta.stage, meta.input.cause);
        meta.attempt += 1;
        meta.enqueued_at = self.now;
        meta.delay_seconds = 0;
        match &mut next.kind {
            JobKind::Webhook(d) => d.attempt += 1,
            JobKind::Deliver { attempt, .. } => *attempt += 1,
            _ => {}
        }
        next.due = self.after(*delay)?;
        next.sequence = self.next_sequence()?;
        self.enqueue(next);
        Ok(())
    }
}
