//! Project only scheduler diagnostics. Handler inputs, outbox bodies, receiver
//! details and raw correlation strings never enter a monitor entity.
use super::{Entities, Head, Instant, Run, State, projection};
use crate::runtime::sha256;
use serde_json::{Value, json};
use std::collections::BTreeMap;

fn rows(value: &Value) -> &[Value] {
    value.as_array().map_or(&[], Vec::as_slice)
}

fn instant(value: &Value) -> Option<Instant> {
    value.as_str()?.parse().ok()
}

fn trace_id(value: &Value) -> Option<&str> {
    value.as_str().filter(|s| {
        s.len() == 32
            && s.bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            && s.bytes().any(|c| c != b'0')
    })
}

// A journal step identifies its producing job. An accepted HTTP batch
// identifies the enqueue by its exact revision, even if this process also
// learned of earlier work committed elsewhere.
pub(super) fn producer<'a>(
    inspection: &'a Value,
    cause: Option<&str>,
    intake: Option<u64>,
) -> Option<&'a Value> {
    rows(&inspection["queue"]["events"])
        .iter()
        .rev()
        .find_map(|e| {
            let j = &e["job"];
            let matched = match (cause, intake) {
                (Some(id), _) => j["id"] == id && e["transition"] == "completed",
                (_, Some(input)) => {
                    j["stage"] == "metering"
                        && j["cause"] == "http"
                        && j["input_revision"] == input
                        && e["transition"] == "enqueued"
                        && j["attempt"] == 1
                }
                _ => false,
            };
            matched.then_some(j)
        })
}

pub(super) fn trace(job: &Value) -> Option<&str> {
    trace_id(&job["trace_id"])
}

// A revision can contain multiple owners or unresolved aliases. A correction
// can also reuse an input number from another batch. Require the exact
// publication for every downstream calculation, including invoice and alert.
#[derive(Default)]
pub(super) struct Batches(BTreeMap<u64, Option<String>>);

impl Batches {
    pub(super) fn include(&mut self, input: u64, owner: Option<&str>) {
        self.0
            .entry(input)
            .and_modify(|prior| {
                if prior.as_deref() != owner {
                    *prior = None;
                }
            })
            .or_insert_with(|| owner.map(str::to_owned));
    }

    fn customer(&self, state: &State, job: &Value) -> Option<&str> {
        if !matches!(job["cause"].as_str(), Some("http" | "s3")) {
            return None;
        }
        let input = job["input_revision"].as_u64()?;
        match job["stage"].as_str()? {
            "metering" => {}
            "rating" | "ledger" | "invoice" | "alert" => {
                let revision = job["usage_revision"].as_u64()?;
                if state
                    .resources
                    .get(&format!("events.metered.{input}"))?
                    .as_u64()?
                    != revision
                {
                    return None;
                }
            }
            _ => return None,
        }
        self.0.get(&input)?.as_deref()
    }
}

struct Evidence<'a> {
    state: &'a State,
    batches: Batches,
    intents: BTreeMap<&'a str, &'a Value>,
}

impl Evidence<'_> {
    fn intent(&self, id: &str) -> &Value {
        self.intents.get(id).copied().unwrap_or(&Value::Null)
    }

    fn annotate(&self, row: &mut Value, id: &str) {
        let intent = self.intent(id);
        row["event_type"] = intent["event_type"].clone();
        // The generic test schema can accept unrelated extra fields. They
        // never establish ownership, even if they name a real customer.
        row["customer_id"] = if intent["event_type"] == "resource_event.test" {
            Value::Null
        } else {
            intent["customer_id"].clone()
        };
    }
}

fn job_row(
    evidence: &Evidence,
    generation: &str,
    job: &Value,
    event: &Value,
    started: Option<Instant>,
) -> Value {
    let transition = event["transition"].as_str().unwrap_or("enqueued");
    let wait = started
        .zip(instant(&job["enqueued_at"]))
        .map(|(a, b)| (a - b).num_milliseconds());
    let lag = started
        .zip(instant(&job["due"]))
        .map(|(a, b)| (a - b).num_milliseconds());
    let correlation = job["correlation"]
        .as_str()
        .map(|id| sha256(format!("{generation}:job:{id}").as_bytes()));
    let mut row = json!({
        "type":"job", "id":job["id"], "parent":job["parent"], "stage":job["stage"],
        "usage_revision":job["usage_revision"], "observation":job["observation"],
        "cause":job["cause"], "input_revision":job["input_revision"], "attempt":job["attempt"],
        "priority":job["priority"], "sequence":job["sequence"], "enqueued_at":job["enqueued_at"],
        "delay_seconds":job["delay_seconds"], "due":job["due"], "transition":transition,
        "at":event.get("at").unwrap_or(&job["enqueued_at"]), "outcome":event["outcome"],
        "lag_ms":lag, "wait_ms":wait, "customer_id":evidence.batches.customer(evidence.state, job),
        "correlation_id":correlation, "trace_id":trace_id(&event["trace_id"]).or_else(|| trace_id(&job["trace_id"])),
    });
    if let Some(id) = job["event_id"].as_str() {
        row["event_id"] = json!(id);
        row["endpoint_id"] = job["endpoint_id"].clone();
        if job["endpoint_id"].is_string() {
            evidence.annotate(&mut row, id);
        }
    }
    if !matches!(transition, "enqueued" | "started") {
        row["deleted"] = json!(true);
    }
    row
}

fn deliveries(inspection: &Value, out: &mut Entities, evidence: &Evidence) {
    // The executed log survives scheduler history eviction. A shared event
    // can succeed on one endpoint while another is still retrying.
    let mut attempts = BTreeMap::new();
    for job in rows(&inspection["executed"]) {
        if let (Some(id), Some(endpoint), Some(n)) = (
            job["event_id"].as_str(),
            job["endpoint_id"].as_str(),
            job["attempt"].as_u64(),
        ) {
            attempts.insert((id, endpoint, n), job);
        }
    }
    // A scheduled retry describes the NEXT attempt. Preserve the result and
    // occurrence time of the last acknowledgement separately.
    for attempt in rows(&inspection["attempts"]) {
        let (Some(id), Some(endpoint)) = (attempt["id"].as_str(), attempt["endpoint_id"].as_str())
        else {
            continue;
        };
        let status = if attempt["outcome"] == "success" {
            "delivered"
        } else {
            "failed"
        };
        let job = attempt["number"]
            .as_u64()
            .and_then(|n| attempts.get(&(id, endpoint, n)))
            .copied()
            .unwrap_or(&Value::Null);
        let mut row = json!({
            "type":"delivery", "id":format!("{id}/{endpoint}"), "event_id":id, "endpoint_id":endpoint,
            "status":status, "attempt":attempt["number"], "job_id":job["id"], "trace_id":trace_id(&job["trace_id"]),
            "outcome":attempt["outcome"], "http_status":attempt["status"], "at":attempt["at"], "due":null
        });
        evidence.annotate(&mut row, id);
        projection::put(out, row);
    }
    for job in rows(&inspection["pending"]) {
        let (Some(id), Some(endpoint)) = (job["event_id"].as_str(), job["endpoint_id"].as_str())
        else {
            continue;
        };
        let key = format!("{id}/{endpoint}");
        let row = out
            .entry(("delivery".into(), key.clone()))
            .or_insert_with(|| {
                json!({
                    "type":"delivery", "id":key, "event_id":id, "endpoint_id":endpoint,
                    "status":"pending", "attempt":0, "outcome":null, "http_status":null, "at":null
                })
            });
        evidence.annotate(row, id);
        row["job_id"] = job["id"].clone();
        row["trace_id"] = json!(trace_id(&job["trace_id"]));
        if row["attempt"] != 0 {
            row["status"] = json!("retrying");
        }
        row["next_attempt"] = job["attempt"].clone();
        row["due"] = job["due"].clone();
    }
}

impl Head {
    // A scheduler sequence is independent of the WebSocket cursor. Never
    // splice a truncated transition log onto an older materialized view.
    pub(super) fn work_gap(&self, queue: &Value) -> bool {
        let prior = self.entities.get(&("queue".into(), "queue".into()));
        let Some(last) = prior.and_then(|q| q["event_sequence"].as_u64()) else {
            return !self.entities.is_empty() && !queue.is_null();
        };
        let mut cursor = last;
        for event in rows(&queue["events"]) {
            let Some(sequence) = event["event_sequence"].as_u64() else {
                return true;
            };
            if sequence > last {
                if cursor.checked_add(1) != Some(sequence) {
                    return true;
                }
                cursor = sequence;
            }
        }
        queue["event_sequence"].as_u64() != Some(cursor)
    }

    pub(super) fn work(
        &mut self,
        inspection: &Value,
        run: &Run,
        state: &State,
        next: &mut Entities,
        batches: Batches,
        intake: Option<(&str, &str)>,
    ) {
        let evidence = Evidence {
            state,
            batches,
            intents: rows(&inspection["outbox"])
                .iter()
                .filter_map(|row| Some((row["id"].as_str()?, row)))
                .collect(),
        };
        deliveries(inspection, next, &evidence);
        let queue = &inspection["queue"];
        let Some(high) = queue["event_sequence"].as_u64() else {
            return;
        };
        let last = self
            .entities
            .get(&("queue".into(), "queue".into()))
            .and_then(|q| q["event_sequence"].as_u64())
            .unwrap_or(high);
        let mut starts = BTreeMap::new();
        let prior = self.entities.clone();
        let mut changes = Entities::new();
        for event in rows(&queue["events"]) {
            let job = &event["job"];
            let seq = job["sequence"].as_u64().unwrap();
            let start = match event["transition"].as_str() {
                Some("started") => {
                    starts.insert(seq, event);
                    Some(event)
                }
                Some("enqueued") => None,
                _ => starts.remove(&seq),
            };
            if event["event_sequence"].as_u64().is_none_or(|n| n <= last) {
                continue;
            }
            let started = start.and_then(|e| instant(&e["at"]));
            let mut row = job_row(&evidence, &self.generation, job, event, started);
            projection::redact(&mut row, run);
            let id = row["id"].as_str().unwrap().to_owned();
            let key = ("job".to_owned(), id);
            let previous = changes
                .get(&key)
                .or_else(|| prior.get(&key))
                .filter(|e| e["deleted"] != true)
                .unwrap_or(&Value::Null);
            let kind = format!("job.{}", event["transition"].as_str().unwrap());
            let mut frame = self.frame(
                &kind,
                &row,
                previous,
                row["parent"].as_str().or_else(|| {
                    let (request, job_id) = intake?;
                    (row["id"] == job_id && row["attempt"] == 1 && row["transition"] == "enqueued")
                        .then_some(request)
                }),
                row["correlation_id"]
                    .as_str()
                    .map(|id| ("job_correlation", id)),
            );
            frame["event_sequence"] = event["event_sequence"].clone();
            frame["trace_id"] = row["trace_id"].clone();
            self.retain(frame);
            changes.insert(key, row);
        }

        // Rebuild pending state independently of the bounded log on every
        // snapshot, including restores where no historical events are emitted.
        let pending = rows(&inspection["pending"]);
        let paused = rows(&queue["paused"]);
        // A start may have survived a crash. Only a current local claim for
        // this exact durable attempt counts as active. A worker can finish
        // between a commit and projection, or calculate before a durable start.
        let pool = run.workers.snapshot(state.generation);
        let mut active = BTreeMap::<&str, usize>::new();
        let mut claims = Vec::new();
        let eligible = state.eligible_sequences();
        let mut ready = 0;
        for job in pending {
            let seq = job["sequence"].as_u64().unwrap();
            let stage = job["stage"].as_str().unwrap();
            if let Some(claim) = rows(&pool["claims"])
                .iter()
                .find(|c| c["sequence"] == seq && c["stage"] == stage)
            {
                *active.entry(stage).or_default() += 1;
                claims.push(json!({"stage":stage,"sequence":seq,"phase":claim["phase"]}));
            } else if eligible.contains(&seq) && instant(&job["due"]).is_some_and(|t| t <= self.now)
            {
                ready += 1;
            }
            let start = starts.get(&seq).copied().unwrap_or(&Value::Null);
            let mut row = job_row(
                &evidence,
                &self.generation,
                job,
                start,
                instant(&start["at"]),
            );
            projection::redact(&mut row, run);
            // Aliases can resolve or change while work is paused. This
            // updates the same attempt, without inventing a transition.
            let key = ("job".to_owned(), row["id"].as_str().unwrap().to_owned());
            if !changes.contains_key(&key)
                && let Some(old) = prior.get(&key)
                && old["customer_id"] != row["customer_id"]
            {
                self.event(
                    "job.attribution",
                    &row,
                    old,
                    None,
                    row["correlation_id"]
                        .as_str()
                        .map(|id| ("job_correlation", id)),
                    None,
                );
            }
            projection::put(next, row);
        }
        projection::put(
            next,
            json!({
                "type":"queue", "id":"queue", "event_sequence":high, "pending":pending.len() - claims.len(),
                "workers":{"capacity":pool["capacity"], "active":active, "claims":claims,
                    "held":pool["held"],"stopping":pool["stopping"]},
                "ready":ready, "active":claims.len(), "paused":paused, "exhausted":rows(&queue["exhausted"]).len(),
                "delay_seconds":queue["delay_seconds"], "revisions":queue["revisions"]
            }),
        );
    }
}
