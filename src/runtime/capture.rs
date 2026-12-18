//! One transient batch per optimistic computation. Independent attempts share
//! gauges with producers, never tentative rows, child contexts or outcomes.
use super::{Cause, Outcome, Stage, Transition};
use crate::telemetry::{self, Carrier, Failure, Operation, Telemetry};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex},
};

pub(super) type Samples = BTreeMap<Stage, (u64, Option<Carrier>)>;

#[derive(Clone, Default)]
pub(super) struct Capture(Option<Arc<Mutex<Recorder>>>);

struct Recorder {
    active: Arc<Mutex<BTreeMap<Stage, u64>>>,
    sdk: Telemetry,
    batch: Batch,
    sending: Option<Running>,
    last: Samples,
}

struct Running {
    key: (u64, u64),
    stage: Stage,
    operation: Operation,
}

#[derive(Default)]
struct Batch {
    producer: Option<Operation>,
    accepted: Option<(Operation, u64, u64)>,
    running: Option<Running>,
    outcome: Option<telemetry::Outcome>,
    file_retry: Option<Failure>,
    samples: Option<Samples>,
}

impl Capture {
    pub(super) fn new(sdk: Telemetry) -> Self {
        Self(sdk.enabled().then(|| {
            Arc::new(Mutex::new(Recorder {
                active: Arc::default(),
                sdk,
                batch: Batch::default(),
                sending: None,
                last: Samples::new(),
            }))
        }))
    }

    pub(super) fn fork(&self) -> Self {
        let Some(r) = self.recorder() else {
            return Self::default();
        };
        Self(Some(Arc::new(Mutex::new(Recorder {
            active: r.active.clone(),
            sdk: r.sdk.clone(),
            batch: Batch::default(),
            sending: None,
            last: Samples::new(),
        }))))
    }

    pub(super) fn enabled(&self) -> bool {
        self.0.is_some()
    }

    fn recorder(&self) -> Option<std::sync::MutexGuard<'_, Recorder>> {
        self.0.as_ref()?.lock().ok()
    }

    pub(super) fn sdk(&self) -> Telemetry {
        self.recorder().map(|r| r.sdk.clone()).unwrap_or_default()
    }

    pub(super) fn attempt_trace(&self, sequence: u64) -> Option<String> {
        let r = self.recorder()?;
        let work = r.batch.running.as_ref().or(r.sending.as_ref())?;
        if work.key.1 != sequence {
            return None;
        }
        work.operation.trace_id()
    }

    pub(super) fn accept(&self, cause: Cause, added: usize, duplicates: usize) {
        let Some(mut r) = self.recorder() else { return };
        // One accepted HTTP request or the successful chunks of a single S3
        // attempt. Aggregate per transaction even during per-key recovery.
        let Recorder { sdk, batch, .. } = &mut *r;
        let (_, total, repeated) = batch.accepted.get_or_insert_with(|| {
            let parent = batch.running.as_ref().and_then(|a| a.operation.enqueue());
            (sdk.accept_after(cause.name(), parent), 0, 0)
        });
        *total += added as u64;
        *repeated += duplicates as u64;
    }

    pub(super) fn enqueue(&self, stage: Stage, cause: Cause) -> Option<Carrier> {
        let mut r = self.recorder()?;
        let Recorder {
            sdk,
            batch,
            sending,
            ..
        } = &mut *r;
        // S3 cursor continuations belong to the file worker, not a row batch.
        if stage != Stage::S3
            && let Some((accept, ..)) = &batch.accepted
        {
            return accept.enqueue();
        }
        if let Some(work) = batch.running.as_ref().or(sending.as_ref()) {
            return work.operation.enqueue();
        }
        batch
            .producer
            .get_or_insert_with(|| sdk.producer(cause.name()))
            .enqueue()
    }

    pub(super) fn file_retry(&self, outcome: Outcome) {
        if let Some(mut r) = self.recorder() {
            r.batch.file_retry = match outcome {
                Outcome::Rejection => Some(Failure::Rejection),
                Outcome::Timeout => Some(Failure::Timeout),
                Outcome::Success => None,
            };
        }
    }

    // Publication order, including for a speculative prefix, is known only
    // in the writer. Link the preceding cumulative result at that point.
    pub(super) fn publish(&self, prior: Option<&Carrier>) -> Option<Carrier> {
        let mut r = self.recorder()?;
        let work = &mut r.batch.running.as_mut()?.operation;
        if let Some(prior) = prior {
            work.link(prior, false);
        }
        work.enqueue()
    }

    pub(super) fn link_staged(&self, inputs: &[Carrier]) {
        if let Some(mut r) = self.recorder()
            && let Some(work) = &mut r.batch.running
        {
            for input in inputs.iter().take(telemetry::MAX_LINKS) {
                work.operation.link(input, true);
            }
        }
    }

    pub(super) fn start(
        &self,
        key: (u64, u64),
        stage: Stage,
        attempt: telemetry::Attempt<'_>,
        parent: Option<&Carrier>,
    ) {
        let Some(mut r) = self.recorder() else { return };
        if r.batch.running.as_ref().is_some_and(|a| a.key == key) {
            // The scheduler reloaded the pristine row to commit a retry.
            // Keep the real start time but discard tentative acceptance.
            r.batch.accepted = None;
            r.batch.file_retry = None;
            return;
        }
        let operation = r
            .sdk
            .attempt(attempt, parent.map_or(&[], std::slice::from_ref));
        r.change(stage, true);
        r.batch.running = Some(Running {
            key,
            stage,
            operation,
        });
    }

    // A compare-and-swap conflict replays the acknowledgement on fresh
    // state, where the endpoint may already have canceled the pending job.
    pub(super) fn begin_ack(&self) {
        if let Some(mut r) = self.recorder() {
            r.batch.outcome = None;
        }
    }

    pub(super) fn end(&self, key: (u64, u64), transition: Transition, outcome: Option<Outcome>) {
        let Some(mut r) = self.recorder() else { return };
        if r.batch
            .running
            .as_ref()
            .or(r.sending.as_ref())
            .is_none_or(|a| a.key != key)
        {
            return;
        }
        let failure = match outcome {
            Some(Outcome::Timeout) => Failure::Timeout,
            Some(Outcome::Rejection) => Failure::Rejection,
            _ => Failure::Transaction,
        };
        r.batch.outcome = Some(match transition {
            Transition::Completed => r
                .batch
                .file_retry
                .map_or(telemetry::Outcome::Success, telemetry::Outcome::Retry),
            Transition::Retry => telemetry::Outcome::Retry(failure),
            Transition::Exhausted => telemetry::Outcome::Exhausted(failure),
            _ => return,
        });
    }

    pub(super) fn sample(&self, samples: Samples) {
        if let Some(mut r) = self.recorder() {
            r.batch.samples = Some(samples);
        }
    }

    pub(super) fn settle(&self, committed: bool) {
        let Some(mut r) = self.recorder() else { return };
        let batch = std::mem::take(&mut r.batch);
        if !committed {
            if let Some(work) = batch.running {
                r.change(work.stage, false);
            }
            return;
        }
        if let Some(work) = batch.producer {
            work.finish(telemetry::Outcome::Success);
        }
        if let Some((work, added, duplicates)) = batch.accepted {
            work.rows(added, duplicates);
            work.finish(telemetry::Outcome::Success);
        }
        if let Some(work) = batch.running.or_else(|| r.sending.take()) {
            if let Some(outcome) = batch.outcome {
                work.operation.finish(outcome);
                r.change(work.stage, false);
            } else {
                r.sending = Some(work);
            }
        }
        if let Some(samples) = batch.samples {
            for stage in r.last.keys().filter(|s| !samples.contains_key(s)) {
                let active = r.active.lock().unwrap();
                r.sdk.queue(
                    stage.name(),
                    0,
                    None,
                    active.get(stage).copied().unwrap_or_default(),
                );
            }
            r.last = samples;
            r.gauges();
        }
    }

    // A fenced drive or a cancellation during I/O may have no ack transition.
    pub(super) fn finish_drive(&self) {
        if let Some(mut r) = self.recorder()
            && let Some(work) = r.sending.take()
        {
            work.operation.finish(telemetry::Outcome::Canceled);
            r.change(work.stage, false);
        }
    }
}

impl Recorder {
    fn change(&self, stage: Stage, started: bool) {
        let mut active = self.active.lock().unwrap();
        let count = active.entry(stage).or_default();
        if started {
            *count += 1;
        } else {
            *count -= 1;
        }
        self.sdk.active(stage.name(), *count);
    }

    fn gauges(&self) {
        let counts = self.active.lock().unwrap();
        for (stage, (depth, oldest)) in &self.last {
            let active = counts.get(stage).copied().unwrap_or_default();
            self.sdk
                .queue(stage.name(), *depth, oldest.as_ref(), active);
        }
    }
}
