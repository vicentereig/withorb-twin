//! A publication is a change to the effective report set. Each consumer
//! independently commits that change. A later success cannot fill a hole
//! left by an exhausted attempt, even after the bounded trace rolls over.
use super::{Cause, Instant, JobKind, Runtime, Stage, StageInput, State};
use crate::{alerts, events, invoices, ledger, metrics, rating};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Billing {
    pub(super) revisions: BTreeMap<Stage, u64>,
    waiting: BTreeMap<Stage, BTreeSet<u64>>,
    observation: u64,
}

// Metering completions can arrive in either order. From that point each
// cumulative calculation must see its predecessors, including during retry.
// Alerts have their own order, including intervening funding transactions.
#[derive(Default)]
pub(super) struct Heads(BTreeMap<Stage, u64>);

impl JobKind {
    fn ordinal(&self) -> Option<u64> {
        match self {
            Self::Rate { revision }
            | Self::PostCredits { revision }
            | Self::RefreshInvoices { revision } => Some(*revision),
            Self::EvaluateAlerts { observation, .. } => Some(*observation),
            _ => None,
        }
    }
}

impl Heads {
    pub(super) fn includes(&self, kind: &JobKind) -> bool {
        kind.ordinal().is_none_or(|n| self.0[&kind.stage()] == n)
    }
}

impl State {
    // A scheduled wake owns its boundary even when paused or retrying.
    // An intervening write must not admit a future report or close a draft.
    pub(crate) fn pending_wake(&self, payer: Option<&str>) -> Option<Instant> {
        if !self.is_queued() {
            return None;
        }
        self.jobs
            .iter()
            .filter(|j| match payer {
                None => matches!(j.kind, JobKind::Invoice),
                Some(owner) => matches!(j.kind, JobKind::Ledger { .. }) && j.correlation == owner,
            })
            .map(|j| j.requested_due())
            .filter(|at| *at <= self.now)
            .min()
    }

    pub(super) fn billing_heads(&self) -> Heads {
        let mut heads = Heads::default();
        for job in &self.jobs {
            if let Some(n) = job.kind.ordinal() {
                let first = heads.0.entry(job.kind.stage()).or_insert(n);
                *first = (*first).min(n);
            }
        }
        heads
    }

    pub(crate) fn billing_revision(&self, stage: Stage) -> u64 {
        self.queue
            .as_ref()
            .and_then(|q| q.billing.revisions.get(&stage))
            .copied()
            .unwrap_or_default()
    }

    pub(crate) fn published(&self, stage: Stage, revision: u64) -> bool {
        self.queue
            .as_ref()
            .and_then(|q| q.billing.waiting.get(&stage))
            .is_none_or(|waiting| !waiting.contains(&revision))
    }

    pub(super) fn publish(&mut self, stage: Stage, revision: u64) -> Result<()> {
        let billing = &mut self.queue.as_mut().context("queued billing")?.billing;
        ensure!(billing.waiting.entry(stage).or_default().remove(&revision));
        billing.revisions.insert(stage, revision);
        Ok(())
    }

    pub(crate) fn publish_correction(&mut self, runtime: &Runtime) -> Result<()> {
        let correlation = self.allocate("usage")?;
        self.publish_usage(
            runtime,
            &correlation,
            StageInput {
                cause: Cause::Http,
                input_revision: events::version(self),
            },
        )
    }

    pub(super) fn publish_usage(
        &mut self,
        runtime: &Runtime,
        correlation: &str,
        input: StageInput,
    ) -> Result<()> {
        let quantities = metrics::quantities(self, runtime.providers())?;
        self.install_usage(correlation, input, quantities)
    }

    pub(super) fn install_usage(
        &mut self,
        correlation: &str,
        input: StageInput,
        quantities: Value,
    ) -> Result<()> {
        let revision = events::version(self);
        let billing = &mut self.queue.as_mut().context("queued billing")?.billing;
        billing.revisions.insert(Stage::Metering, revision);
        for stage in [Stage::Rating, Stage::Ledger, Stage::Invoice, Stage::Alert] {
            ensure!(billing.waiting.entry(stage).or_default().insert(revision));
        }
        self.resources.insert("billing.meters".into(), quantities);
        self.schedule_with_input(
            self.now,
            0,
            correlation,
            None,
            JobKind::Rate { revision },
            input,
        )
    }

    pub(super) fn schedule_posting(
        &mut self,
        correlation: &str,
        revision: u64,
        rated: Value,
    ) -> Result<()> {
        rating::install(self, revision, rated);
        self.schedule(
            self.now,
            0,
            correlation,
            None,
            JobKind::PostCredits { revision },
        )
    }

    pub(super) fn post_credits(
        &mut self,
        runtime: &Runtime,
        correlation: &str,
        revision: u64,
    ) -> Result<()> {
        // Preserve the credit offsets that belong to the previous report
        // view until its invoice and alert consumers have both moved on.
        ledger::retain_offsets(self);
        self.publish(Stage::Ledger, revision)?;
        ledger::reconcile(self, runtime)?;
        rating::consumed(self, revision);
        self.schedule(
            self.now,
            0,
            correlation,
            None,
            JobKind::RefreshInvoices { revision },
        )?;
        self.observe_alerts(Some((revision, correlation)))
    }

    pub(super) fn refresh_invoices(&mut self, runtime: &Runtime, revision: u64) -> Result<()> {
        let old = self.billing_revision(Stage::Invoice);
        self.publish(Stage::Invoice, revision)?;
        invoices::reconcile(self, runtime)?;
        self.release_offsets(old);
        Ok(())
    }

    pub(crate) fn observe_alerts(&mut self, posting: Option<(u64, &str)>) -> Result<()> {
        let changes = alerts::observe(self)?;
        if posting.is_none() && changes.is_empty() {
            return Ok(());
        }
        let billing = &mut self.queue.as_mut().context("queued billing")?.billing;
        billing.observation = billing
            .observation
            .checked_add(1)
            .context("alert sequence")?;
        let observation = billing.observation;
        self.resources.insert(
            format!("billing.observation.{observation}"),
            Value::Object(changes),
        );
        let revision = posting.map(|(revision, _)| revision);
        let correlation = posting.map_or("balances", |(_, correlation)| correlation);
        self.schedule(
            self.now,
            0,
            correlation,
            None,
            JobKind::EvaluateAlerts {
                revision,
                observation,
            },
        )
    }

    pub(super) fn evaluate_alerts(
        &mut self,
        runtime: &Runtime,
        revision: Option<u64>,
        observation: u64,
    ) -> Result<()> {
        let old = self.billing_revision(Stage::Alert);
        if let Some(revision) = revision {
            self.publish(Stage::Alert, revision)?;
        }
        let changes = self
            .resources
            .remove(&format!("billing.observation.{observation}"))
            .context("balance observation")?;
        alerts::evaluate_observed(self, runtime, &changes)?;
        self.release_offsets(old);
        Ok(())
    }

    fn release_offsets(&mut self, old: u64) {
        if self.billing_revision(Stage::Invoice) > old && self.billing_revision(Stage::Alert) > old
        {
            self.resources.remove(&format!("billing.offsets.{old}"));
        }
    }
}
