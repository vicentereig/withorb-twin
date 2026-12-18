//! A single scope reservation owns dispatch and the ordered commit cursor.
//! The durable job stays pending until compare-and-swap succeeds. A worker
//! never has to recover another process's thread, channel or wall-clock lease.
use super::*;
use crate::runtime::{capture::Capture, live};
use rusqlite::params;
use std::sync::{Arc, Condvar, Mutex};
use tokio::sync::{mpsc, oneshot};

// Limit replicated snapshot inputs in addition to the worker count. Large
// snapshots still make progress on the driver's single owned copy.
const REPLICA_BYTES: usize = 16 * 1024 * 1024;

#[derive(Default)]
struct Activity {
    claims: BTreeMap<(u64, u64), (Stage, &'static str)>,
    held: Option<Stage>,
    peak: BTreeMap<Stage, usize>,
    saturated: u64,
    stopping: bool,
}

pub(in crate::runtime) struct Workers {
    slots: Vec<mpsc::Sender<Work>>,
    activity: Mutex<Activity>,
    wake: Condvar,
    pub(in crate::runtime) driver: tokio::sync::Mutex<()>,
}

impl Workers {
    pub(in crate::runtime) fn new(execution: &Execution) -> Self {
        let n = if execution.queued() {
            execution.workers.unwrap_or(1)
        } else {
            0
        };
        let slots = (0..n)
            .map(|_| {
                let (send, mut ready) = mpsc::channel::<Work>(1);
                tokio::spawn(async move {
                    while let Some(work) = ready.recv().await {
                        // CPU work never runs on the current-thread I/O reactor.
                        let _ = tokio::task::spawn_blocking(move || work.run()).await;
                    }
                });
                send
            })
            .collect();
        Self {
            slots,
            activity: Mutex::default(),
            wake: Condvar::new(),
            driver: Default::default(),
        }
    }

    pub(in crate::runtime) fn snapshot(&self, generation: u64) -> Value {
        let a = self.activity.lock().unwrap();
        let mut active = BTreeMap::<Stage, usize>::new();
        let mut claims = Vec::new();
        for (&(g, sequence), &(stage, phase)) in &a.claims {
            if g == generation {
                *active.entry(stage).or_default() += 1;
                claims.push(
                    json!({"generation":g, "sequence":sequence, "phase":phase, "stage":stage}),
                );
            }
        }
        json!({"capacity":self.slots.len(), "active":active, "claims":claims,
            "peak_computing":a.peak,"saturated":a.saturated,"held":a.held,"stopping":a.stopping})
    }

    pub(in crate::runtime) fn stop(&self) {
        self.activity.lock().unwrap().stopping = true;
        self.wake.notify_all();
    }

    pub(in crate::runtime) fn stopped(&self) -> bool {
        self.activity.lock().unwrap().stopping
    }

    fn before_commit(&self, stage: Stage) -> Result<()> {
        let mut activity = self.activity.lock().unwrap();
        while activity.held == Some(stage) && !activity.stopping {
            activity = self.wake.wait(activity).unwrap();
        }
        ensure!(!activity.stopping);
        Ok(())
    }
}

impl Runtime {
    pub(in crate::runtime) fn hold(&self, stage: Option<Stage>) -> Result<()> {
        let pool = &self.run.workers;
        ensure!(!pool.slots.is_empty() && stage != Some(Stage::Webhook));
        pool.activity.lock().unwrap().held = stage;
        pool.wake.notify_all();
        self.refresh_workers();
        Ok(())
    }

    fn refresh_workers(&self) {
        self.live.publish(live::Batch {
            refresh: true,
            ..Default::default()
        });
    }
}

struct Claim {
    rt: Runtime,
    key: (u64, u64),
    capture: Capture,
}

impl Claim {
    fn new(rt: &Runtime, generation: u64, job: &Job) -> Self {
        let key = (generation, job.sequence);
        let stage = job.kind.stage();
        let mut a = rt.run.workers.activity.lock().unwrap();
        a.claims.insert(key, (stage, "dispatched"));
        Self {
            rt: rt.clone(),
            key,
            capture: rt.capture.fork(),
        }
    }

    fn phase(&self, phase: &'static str) {
        let mut a = self.rt.run.workers.activity.lock().unwrap();
        let entry = a.claims.get_mut(&self.key).unwrap();
        if entry.1 == phase {
            return;
        }
        entry.1 = phase;
        let stage = entry.0;
        if phase == "computing" {
            let n = a.claims.values().filter(|v| **v == (stage, phase)).count();
            let peak = a.peak.entry(stage).or_default();
            *peak = n.max(*peak);
        }
        drop(a);
        self.rt.refresh_workers();
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        self.capture.settle(false);
        self.capture.finish_drive();
        self.rt
            .run
            .workers
            .activity
            .lock()
            .unwrap()
            .claims
            .remove(&self.key);
        self.rt.refresh_workers();
    }
}

pub(super) enum Calculation {
    Serial,
    File(Option<crate::s3::Parsed>),
    Meters(Value),
    Rated(Value),
}

struct Work {
    claim: Claim,
    base: Arc<Vec<u8>>,
    prefix: Vec<Job>,
    reply: oneshot::Sender<(Claim, Result<Calculation>)>,
}

impl Work {
    fn run(self) {
        let Self {
            claim,
            base,
            prefix,
            reply,
        } = self;
        let calculation = (|| {
            let mut view: State = serde_json::from_slice(&base)?;
            let job = prefix.last().context("Empty prefix")?;
            view.now = view.now.max(job.due);
            view.attach_capture(&claim.capture);
            view.record(job, Transition::Started, None);
            claim.phase("computing");
            // Quantities depend on exact published report membership, not on
            // earlier quantities. Similarly a price needs report visibility,
            // not earlier price outputs. Project just that cumulative prefix.
            match job.kind {
                JobKind::Metering { .. } => {
                    for j in &prefix {
                        crate::events::meter(
                            &mut view,
                            j.metadata
                                .as_ref()
                                .context("Missing batch")?
                                .input
                                .input_revision,
                        )?;
                    }
                    Ok(Calculation::Meters(crate::metrics::quantities(
                        &view,
                        claim.rt.providers(),
                    )?))
                }
                JobKind::Rate { .. } => {
                    for j in &prefix {
                        let JobKind::Rate { revision } = j.kind else {
                            anyhow::bail!("Invalid rating prefix")
                        };
                        view.publish(Stage::Rating, revision)?;
                    }
                    Ok(Calculation::Rated(crate::rating::calculate(
                        &view, &claim.rt,
                    )?))
                }
                JobKind::S3 => Ok(Calculation::File(crate::s3::parse_file(
                    &claim.rt,
                    &view,
                    &job.correlation,
                )?)),
                _ => anyhow::bail!("Unexpected projection"),
            }
        })();
        claim.phase("calculated");
        let _ = reply.send((claim, calculation));
    }
}

impl State {
    fn next_job(&self) -> Option<usize> {
        let heads = self.billing_heads();
        self.jobs
            .iter()
            .enumerate()
            .filter(|(_, job)| self.eligible(job) && heads.includes(&job.kind))
            .min_by_key(|(_, job)| job.order())
            .map(|(i, _)| i)
    }

    // Only speculate a contiguous equal-deadline prefix. Recheck the real
    // scheduler head before each publication (children may take priority).
    fn prefix(&self, first: &Job, limit: usize) -> Vec<Job> {
        if limit < 2
            || !matches!(
                first.kind,
                JobKind::Metering { .. } | JobKind::Rate { .. } | JobKind::S3
            )
        {
            return vec![first.clone()];
        }
        let mut jobs: Vec<_> = self
            .jobs
            .iter()
            .filter(|j| j.due == first.due && j.order() >= first.order())
            .collect();
        jobs.sort_by_key(|j| j.order());
        jobs.into_iter()
            .take(limit)
            .take_while(|j| j.kind.stage() == first.kind.stage() && self.eligible(j))
            .cloned()
            .collect()
    }
}

pub(super) struct Driver {
    target: Option<Instant>,
    limit: u32,
    step: bool,
    count: u32,
    pub(super) generation: Option<u64>,
    sending: Option<Claim>,
}

impl Driver {
    pub(super) fn new(target: Option<Instant>, limit: u32, step: bool) -> Self {
        Self {
            target,
            limit,
            step,
            count: 0,
            generation: None,
            sending: None,
        }
    }

    pub(super) fn turn(
        &mut self,
        rt: &Runtime,
        ack: Option<(Job, Instant, Option<u16>)>,
    ) -> Result<Progress> {
        let pool = &rt.run.workers;
        ensure!(self.limit <= 100_000 && (ack.is_some() || !pool.stopped()));
        let (mut base, mut state) = loop {
            let mut base = {
                let db = rt
                    .db
                    .lock()
                    .map_err(|_| anyhow::anyhow!("Store unavailable"))?;
                Arc::new(rt.snapshot_bytes(&db, "")?)
            };
            let mut state: State = serde_json::from_slice(&base)?;
            ensure!(
                *self.generation.get_or_insert(state.generation) == state.generation,
                "Stale drive"
            );
            let Some((job, at, status)) = &ack else {
                break (base, state);
            };
            // A concurrent producer may win the CAS. Reapply just the ack
            // to fresh state, never post again to resolve contention.
            let claim = self.sending.as_ref().context("Missing dispatch")?;
            ensure!(claim.key == (state.generation, job.sequence));
            state.attach_capture(&claim.capture);
            state.complete(job.clone(), *at, *status)?;
            if commit(rt, &mut base, &mut state)? {
                claim.capture.settle(true);
                self.sending = None;
                return Ok(Progress::Continue);
            }
            ensure!(!pool.stopped());
        };
        let target = self.target.unwrap_or(state.now);
        ensure!(target >= state.now);
        let next = state.next_job();
        let next_due = next.map(|i| state.jobs[i].due);
        let Some(index) =
            next.filter(|&i| state.jobs[i].due <= target && !(self.step && self.count == 1))
        else {
            if state.now != target {
                state.now = target;
                if !commit(rt, &mut base, &mut state)? {
                    return Ok(Progress::Continue);
                }
            }
            return Ok(Progress::Done(
                json!({"count":self.count,"now":state.now,"next_due":next_due}),
            ));
        };
        if self.count == self.limit {
            return Ok(Progress::Done(
                json!({"error":"job_limit","count":self.count,"now":state.now,
                "next_due":next_due,"pending":state.pending(&Filter::default())}),
            ));
        }
        let first = &state.jobs[index];
        if let JobKind::Webhook(d) = &first.kind {
            state.now = state.now.max(first.due);
            let send = state.prepare(first, d)?;
            let claim = Claim::new(rt, state.generation, first);
            state.attach_capture(&claim.capture);
            state.record(&send.job, Transition::Started, None);
            if !commit(rt, &mut base, &mut state)? {
                return Ok(Progress::Continue);
            }
            claim.capture.settle(true);
            claim.phase("sending");
            self.sending = Some(claim);
            self.count += 1;
            return Ok(Progress::Post(Box::new(send)));
        }
        self.calculate(rt, &mut base, &mut state, index)
    }

    fn calculate(
        &mut self,
        rt: &Runtime,
        base: &mut Arc<Vec<u8>>,
        state: &mut State,
        first_index: usize,
    ) -> Result<Progress> {
        let pool = &rt.run.workers;
        let first = &state.jobs[first_index];
        let width = pool
            .slots
            .len()
            .min((self.limit - self.count) as usize)
            .min((REPLICA_BYTES / base.len()).max(1));
        let jobs = state.prefix(first, width + 1);
        if jobs.len() > width {
            pool.activity.lock().unwrap().saturated += 1;
        }
        let jobs = &jobs[..jobs.len().min(width)];
        let mut results = Vec::new();
        if jobs.len() > 1 {
            for (i, job) in jobs.iter().enumerate() {
                let (reply, result) = oneshot::channel();
                let work = Work {
                    claim: Claim::new(rt, state.generation, job),
                    base: base.clone(),
                    prefix: jobs[..=i].to_vec(),
                    reply,
                };
                pool.slots[i]
                    .try_send(work)
                    .map_err(|_| anyhow::anyhow!("Worker unavailable"))?;
                results.push(result);
            }
        }
        // Join every dispatched calculation before leaving this reservation,
        // even on rollback, pause or a superseded attempt.
        let results: Vec<_> = results.into_iter().map(|r| r.blocking_recv()).collect();
        let mut results = results.into_iter();
        for expected in jobs {
            let Some(index) = state.next_job() else { break };
            if state.jobs[index].sequence != expected.sequence {
                break;
            }
            let (claim, calculation) = match results.next() {
                Some(r) => r?,
                None => {
                    let claim = Claim::new(rt, state.generation, expected);
                    claim.phase("computing");
                    (claim, Ok(Calculation::Serial))
                }
            };
            ensure!(claim.key == (state.generation, expected.sequence));
            state.attach_capture(&claim.capture);
            let mut job = state.jobs.swap_remove(index);
            state.now = state.now.max(job.due);
            state.record(&job, Transition::Started, None);
            state.current = job.metadata.as_ref().map(|m| (job.id.clone(), m.input));
            let result = crate::payments::tax::with_funding_settings(state, rt.providers(), |s| {
                s.execute(rt, &mut job, calculation?)
            });
            state.current = None;
            let stage = job.kind.stage();
            let injected = state.stage_outcome(stage);
            let failed = match (result, injected) {
                (Ok(outcome), Outcome::Success) => {
                    state.finish(job, outcome)?;
                    false
                }
                (result, _) => {
                    *state = serde_json::from_slice(base)?;
                    state.attach_capture(&claim.capture);
                    state.failed_stage(
                        index,
                        if result.is_err() {
                            Outcome::Rejection
                        } else {
                            injected
                        },
                    )?;
                    true
                }
            };
            claim.phase("calculated");
            pool.before_commit(stage)?;
            if !commit(rt, base, state)? {
                break;
            }
            claim.capture.settle(true);
            self.count += 1;
            if failed {
                break;
            }
        }
        Ok(Progress::Continue)
    }
}

// Every change, including pause, new usage, reset, or a retry with the same
// job ID, invalidates the whole uncommitted suffix. Serialize before BEGIN.
// The compare includes generation, job sequence and every economic input.
fn commit(rt: &Runtime, base: &mut Arc<Vec<u8>>, state: &mut State) -> Result<bool> {
    let bytes = serde_json::to_vec(&state)?;
    let next = Arc::new(bytes.clone());
    let samples = rt.capture.enabled().then(|| state.queue_samples());
    let committed = rt.write_observed(|tx, batch| {
        let n = tx.execute(
            "UPDATE twin_v1 SET state=?1 WHERE scope=?2 AND label='' AND fingerprint=?3 AND state=?4",
            params![&bytes,rt.run.key,rt.run.fingerprint,base.as_slice()],
        )?;
        if n == 0 { return Ok(false); }
        if let Some(samples) = samples { rt.capture.sample(samples); }
        batch.bytes = Some(bytes);
        batch.journal = std::mem::take(&mut state.journal);
        Ok(true)
    })?;
    if committed {
        *base = next;
    }
    Ok(committed)
}
