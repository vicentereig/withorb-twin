//! Private local observation, outside /v1, the public quota and webhook delivery.
//! The database writer hands off the bytes it already encoded for SQLite. Only
//! the projection thread computes meters, compares state or touches the ring.
mod projection;
mod transport;
mod work;
pub(crate) use projection::Search;
pub(crate) use transport::serve;

use super::{Instant, Run, State};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::{Arc, Mutex, mpsc},
};
use tokio::sync::watch;

const MAX_PENDING: usize = 32;
const MAX_PENDING_BYTES: usize = 16 * 1024 * 1024;
// One full 500-row HTTP upload can produce a report and a raw meter
// for every customer, plus the request itself. Keep that burst together.
const RETENTION: usize = 1024;
const RETENTION_BYTES: usize = 2 * 1024 * 1024;

#[derive(Default)]
pub(crate) struct Journal {
    steps: Vec<Step>,
    requests: Vec<Value>,
    bytes: usize,
    gap: bool,
    pub(super) revoked: BTreeSet<String>,
}

struct Step {
    bytes: Arc<Vec<u8>>,
    requests: Vec<Value>,
    cause: Option<String>,
}

impl Journal {
    pub(crate) fn file(&mut self, status: u16, accepted: usize, duplicates: usize) {
        if self.requests.len() >= RETENTION {
            self.gap = true;
            return;
        }
        self.requests
            .push(json!({"type":"request","source":"file","method":"PUT",
            "path":"object","status":status,"accepted":accepted,"duplicates":duplicates}));
    }

    // One advance can cross several due instants. Keep intermediate economic
    // transitions local to the transaction, including failed/duplicate files.
    pub(super) fn stage(state: &mut State, cause: String) {
        if state.journal.gap {
            return;
        }
        let Ok(bytes) = serde_json::to_vec(state) else {
            state.journal.gap = true;
            return;
        };
        let log = &mut state.journal;
        if log.steps.len() >= MAX_PENDING || log.bytes + bytes.len() > MAX_PENDING_BYTES {
            log.gap = true;
            return;
        }
        log.bytes += bytes.len();
        log.steps.push(Step {
            bytes: Arc::new(bytes),
            requests: std::mem::take(&mut log.requests),
            cause: Some(cause),
        });
    }
}

/// A failed SQLite commit drops this whole object. Request-only outcomes
/// never carry bytes from a rolled-back handler.
#[derive(Default)]
pub(super) struct Batch {
    pub(super) journal: Journal,
    pub(super) bytes: Option<Vec<u8>>,
    pub(super) reset: bool,
    pub(super) refresh: bool,
}

impl Batch {
    pub(super) fn replace(&mut self, state: &State, bytes: Vec<u8>) {
        self.reset = true;
        self.bytes = Some(bytes);
        self.journal.revoked = state
            .resources
            .keys()
            .filter_map(|k| k.strip_prefix("http.revoked.").map(str::to_owned))
            .collect();
    }
    pub(super) fn request(&mut self, request: Value) {
        self.journal.requests.push(request);
    }
}

struct Pending {
    serial: u64,
    reset: bool,
    steps: Vec<Step>,
    size: usize,
}

#[derive(Default)]
struct Inbox {
    serial: u64,
    size: usize,
    latest: Arc<Vec<u8>>,
    revoked: BTreeSet<String>,
    pending: VecDeque<Pending>,
}

pub(super) struct Hub {
    inbox: Arc<Mutex<Inbox>>,
    wake: mpsc::SyncSender<()>,
    head: watch::Receiver<Option<Arc<Head>>>,
}

impl Hub {
    pub(super) fn new(run: Arc<Run>) -> anyhow::Result<Self> {
        let inbox = Arc::new(Mutex::new(Inbox::default()));
        let queue = inbox.clone();
        let (wake, receiver) = mpsc::sync_channel(1);
        let (sender, head) = watch::channel(None);
        let nonce = getrandom::u64().map_err(|_| anyhow::anyhow!("stream generation"))?;
        std::thread::Builder::new()
            .name("billing-monitor".into())
            .spawn(move || {
                let mut view = Head::new(&run, String::new());
                while receiver.recv().is_ok() {
                    loop {
                        let pending = {
                            let mut q = queue.lock().unwrap();
                            let Some(p) = q.pending.pop_front() else {
                                break;
                            };
                            q.size -= p.size;
                            p
                        };
                        if pending.reset {
                            view = Head::new(&run, format!("{nonce:016x}-{}", pending.serial));
                        }
                        view.serial = pending.serial;
                        for step in pending.steps {
                            if view.apply(&run, nonce, step).is_err() {
                                // Closing the watch explicitly disconnects observers.
                                // Projection failures cannot roll back a billing write.
                                return;
                            }
                        }
                        sender.send_replace(Some(Arc::new(view.clone())));
                    }
                }
            })?;
        Ok(Self { inbox, wake, head })
    }

    // Called in commit order, before releasing the SQLite writer. Never wait
    // for the projection thread or a socket. On overload invalidate cursors and
    // rebuild from the newest authoritative row instead of losing a delta.
    pub(super) fn publish(&self, batch: Batch) {
        let mut log = batch.journal;
        if batch.bytes.is_none() && log.requests.is_empty() && !batch.refresh {
            return;
        }
        let mut q = self.inbox.lock().unwrap();
        // The projection reads current claims when applying the snapshot.
        // A pending snapshot already includes any transient worker refresh.
        if batch.refresh
            && q.pending
                .back()
                .is_some_and(|p| p.steps.last().is_some_and(|s| !s.bytes.is_empty()))
        {
            return;
        }
        if batch.reset {
            q.revoked.clear();
        }
        q.revoked.append(&mut log.revoked);
        let changed = batch.bytes.is_some();
        if let Some(bytes) = batch.bytes {
            q.latest = Arc::new(bytes);
        }
        let mut size = log.bytes + if changed { q.latest.len() } else { 0 };
        let reset = batch.reset
            || log.gap
            || q.pending.len() >= MAX_PENDING
            || (q.size > 0 && q.size + size > MAX_PENDING_BYTES);
        if reset {
            q.pending.clear();
            q.size = 0;
            log.steps.clear();
            size = q.latest.len();
        }
        log.steps.push(Step {
            bytes: if changed || reset || batch.refresh {
                q.latest.clone()
            } else {
                Arc::default()
            },
            requests: log.requests,
            cause: None,
        });
        q.serial += 1;
        let serial = q.serial;
        q.size += size;
        q.pending.push_back(Pending {
            serial,
            reset,
            steps: log.steps,
            size,
        });
        let _ = self.wake.try_send(());
    }
}

type Entities = BTreeMap<(String, String), Value>;

// Event keys are customer-supplied. The same text can also be an invoice,
// subscription or request ID, so consumers join on both fields.
fn reference(row: &Value) -> Option<(&'static str, &str)> {
    [
        "event_id",
        "invoice_id",
        "subscription_id",
        "request_key_id",
    ]
    .into_iter()
    .find_map(|field| row[field].as_str().map(|value| (field, value)))
}

#[derive(Clone)]
struct Head {
    serial: u64,
    generation: String,
    state_generation: Option<u64>,
    sequence: u64,
    scope: Arc<Value>,
    now: Instant,
    entities: Arc<Entities>,
    events: VecDeque<Arc<String>>,
    retained: usize,
}

impl Head {
    fn new(run: &Run, generation: String) -> Self {
        Self {
            serial: 0,
            generation,
            state_generation: None,
            sequence: 0,
            scope: Arc::new(json!(run.scope)),
            now: run.anchor,
            entities: Arc::default(),
            events: VecDeque::new(),
            retained: 0,
        }
    }

    fn envelope(&self, ty: &str) -> Value {
        json!({"type":ty,"generation":self.generation,"sequence":self.sequence,
            "time":self.now,"scope":*self.scope})
    }

    fn event(
        &mut self,
        kind: &str,
        row: &Value,
        previous: &Value,
        cause: Option<&str>,
        correlation: Option<(&str, &str)>,
        trace: Option<&str>,
    ) {
        let mut frame = self.frame(kind, row, previous, cause, correlation);
        if let Some(trace) = work::trace(row).or(trace) {
            frame["trace_id"] = json!(trace);
        }
        self.retain(frame);
    }

    fn frame(
        &mut self,
        kind: &str,
        row: &Value,
        previous: &Value,
        cause: Option<&str>,
        correlation: Option<(&str, &str)>,
    ) -> Value {
        self.sequence += 1;
        let mut frame = self.envelope("event");
        frame["kind"] = json!(kind);
        frame["entity"] = row.clone();
        frame["previous"] = previous.clone();
        frame["delta"] = projection::delta(kind, row, previous);
        frame["correlation_type"] = json!(correlation.map(|(ty, _)| ty));
        frame["correlation_id"] = json!(correlation.map(|(_, id)| id));
        frame["causation_id"] = json!(cause);
        frame
    }

    fn retain(&mut self, frame: Value) {
        let text = frame.to_string();
        self.retained += text.len();
        self.events.push_back(Arc::new(text));
        while self.events.len() > RETENTION || self.retained > RETENTION_BYTES {
            self.retained -= self.events.pop_front().unwrap().len();
        }
    }

    fn apply(&mut self, run: &Run, nonce: u64, step: Step) -> anyhow::Result<()> {
        let state = (!step.bytes.is_empty())
            .then(|| serde_json::from_slice::<State>(&step.bytes))
            .transpose()?;
        let inspection = if let Some(state) = &state {
            let inspection = state.monitor_inspection()?;
            // A second process may have replaced the SQLite scope and
            // already reused the previous event sequence and job IDs.
            if self.state_generation.is_some_and(|g| g != state.generation)
                || self.work_gap(&inspection["queue"])
            {
                let serial = self.serial;
                *self = Self::new(run, format!("{nonce:016x}-{serial}"));
                self.serial = serial;
            }
            self.state_generation = Some(state.generation);
            self.now = state.now();
            inspection
        } else {
            Value::Null
        };
        let mut cause = step.cause;
        let mut correlation = cause.clone().map(|id| ("job_id", id));
        let single = step.requests.len() == 1;
        let intake = single
            && step.requests[0]["path"] == "/ingest"
            && step.requests[0]["accepted"].as_u64().is_some_and(|n| n > 0);
        let input = state
            .as_ref()
            .filter(|_| intake)
            .map(crate::events::sequence);
        let producer = work::producer(&inspection, cause.as_deref(), input);
        let trace = producer.and_then(work::trace);
        for mut request in step.requests {
            let slot = request.as_object_mut().unwrap().remove("slot");
            if let Some(slot) = slot {
                request["request_key_id"] = json!(super::sha256(
                    format!("{}:{slot}", self.generation).as_bytes()
                ));
            }
            if run.settings.execution.queued() && request["path"] == "/ingest" {
                // Both customer reference forms in a request are untrusted.
                // A failed or duplicate-only request may lack state bytes.
                let internal = request["customer_id"].as_str();
                let alias = request["external_customer_id"].as_str();
                request["customer_id"] = if let Some(state) = &state {
                    crate::customers::resolve(state, internal, alias)
                        .map(|c| c["id"].clone())
                        .unwrap_or_default()
                } else {
                    self.entities
                        .values()
                        .find(|e| {
                            e["type"] == "customer"
                                && match (internal, alias) {
                                    (Some(id), None) => e["id"] == id,
                                    (None, Some(id)) => e["external_customer_id"] == id,
                                    _ => false,
                                }
                        })
                        .map(|e| e["id"].clone())
                        .unwrap_or_default()
                };
            } else if request["customer_id"].is_null() {
                if let Some(alias) = request["external_customer_id"].as_str() {
                    let key = format!("customer.alias.{alias}");
                    request["customer_id"] = state
                        .as_ref()
                        .and_then(|s| s.resources.get(&key))
                        .cloned()
                        .or_else(|| {
                            self.entities
                                .values()
                                .find(|e| {
                                    e["type"] == "customer" && e["external_customer_id"] == alias
                                })
                                .map(|e| e["id"].clone())
                        })
                        .unwrap_or_else(|| json!(alias));
                } else if let Some(owner) = ["invoice", "subscription", "usage"]
                    .into_iter()
                    .find_map(|ty| {
                        let field = if ty == "usage" {
                            "event_id".into()
                        } else {
                            format!("{ty}_id")
                        };
                        let key = (ty.to_owned(), request[field].as_str()?.to_owned());
                        self.entities.get(&key)?.get("customer_id")
                    })
                {
                    request["customer_id"] = owner.clone();
                }
            }
            projection::redact(&mut request, run);
            let id = format!("request-{}", self.sequence + 1);
            request["id"] = json!(id);
            let kind = if request["replayed"] == true {
                "request.replayed"
            } else if request["status"].as_u64().unwrap_or(500) >= 300 {
                "request.rejected"
            } else if request["dry_run"] == true {
                "request.dry_run"
            } else if request["accepted"] == 0 && request["duplicates"].as_u64().unwrap_or(0) > 0 {
                "request.duplicate"
            } else {
                "request.accepted"
            };
            let (ty, value) = reference(&request)
                .or_else(|| cause.as_deref().map(|job| ("job_id", job)))
                .unwrap_or(("request_id", &id));
            self.event(
                kind,
                &request,
                &Value::Null,
                cause.as_deref(),
                Some((ty, value)),
                trace,
            );
            if single {
                correlation = Some((ty, value.to_owned()));
                cause = Some(id);
            }
        }
        let Some(state) = state else { return Ok(()) };
        let (mut next, batches) = projection::entities(&state, run);
        self.work(
            &inspection,
            run,
            &state,
            &mut next,
            batches,
            cause
                .as_deref()
                .filter(|_| intake)
                .zip(producer.and_then(|j| j["id"].as_str())),
        );
        for row in next.values_mut() {
            projection::redact(row, run);
        }
        if !self.entities.is_empty() {
            let prior = self.entities.clone();
            let correlation = correlation.as_ref().map(|(ty, id)| (*ty, id.as_str()));
            // Job changes already came from the ordered scheduler log. A
            // snapshot diff alone misses attempts that finish in one commit.
            let mut changed: Vec<_> = next
                .iter()
                .filter(|(k, row)| k.0 != "job" && prior.get(*k) != Some(*row))
                .collect();
            changed.sort_by_key(|((ty, _), _)| match ty.as_str() {
                "clock" => 0,
                "customer" => 1,
                "subscription" => 2,
                "usage" => 3,
                "meter" => 4,
                "credit" => 5,
                "invoice" => 6,
                "delivery" => 8,
                "queue" => 9,
                _ => 7,
            });
            for (key, row) in changed {
                let old = prior.get(key).unwrap_or(&Value::Null);
                let kind = projection::kind(row, old);
                self.event(
                    kind,
                    row,
                    old,
                    cause.as_deref().or_else(|| row["job_id"].as_str()),
                    correlation.or_else(|| reference(row)),
                    trace,
                );
            }
            for (key, old) in prior
                .iter()
                .filter(|(k, _)| k.0 != "job" && !next.contains_key(*k))
            {
                let mut row = old.clone();
                row["deleted"] = json!(true);
                let kind = match key.0.as_str() {
                    "usage" => "usage.deprecated",
                    "credit" => "credit.reversed",
                    "subscription" => "subscription.canceled",
                    _ => "entity.removed",
                };
                self.event(kind, &row, old, cause.as_deref(), correlation, trace);
            }
        }
        self.entities = Arc::new(next);
        Ok(())
    }
}
