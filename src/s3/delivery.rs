use super::{Fixture, Message, SyncConfig, parse::Row, put};
use crate::{
    events, http,
    runtime::{Instant, JobKind, Outcome, Runtime, State},
};
use anyhow::{Context, Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
use chrono::TimeDelta;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};

pub(crate) struct Parsed(Result<Vec<Row>>);

pub(crate) fn parse_file(runtime: &Runtime, state: &State, id: &str) -> Result<Option<Parsed>> {
    let Some(message) = state.storage.messages.iter().find(|m| m.id == id) else {
        return Ok(None);
    };
    if message.finished || message.visible > state.now() {
        return Ok(None);
    }
    let f = &runtime.s3().context("Missing storage fixture")?.fixture;
    Ok(Some(message.parse(state, f)?))
}

impl Message {
    fn key(&self, f: &Fixture) -> Result<String> {
        let body = crate::json::from_slice(self.body.as_bytes())?;
        let record = &body["Records"][0];
        let object = &record["s3"]["object"];
        ensure!(
            record["eventSource"] == "aws:s3"
                && record["eventName"] == "ObjectCreated:Put"
                && record["awsRegion"] == f.region
                && record["s3"]["bucket"]["name"] == f.bucket
                && object["versionId"] == self.id
        );
        let key = http::decode(object["key"].as_str().context("Missing key")?, true)
            .context("Invalid key")?;
        ensure!(key.starts_with(&f.prefix));
        Ok(key)
    }

    fn failure(
        &self,
        state: &mut State,
        f: &Fixture,
        key: &str,
        offset: Option<usize>,
        reason: &str,
    ) -> Result<()> {
        // Keep the original marker name for file failures and the first row.
        let path = match offset {
            None | Some(0) => format!("{}.json", self.id),
            Some(i) => format!("{}.{i}.json", self.id),
        };
        let record = json!({
            "message_id":self.id, "bucket":f.bucket, "key":key,
            "reason":reason, "offset":offset.unwrap_or(0), "row":offset.map(|i|i+1),
        });
        put(
            state,
            f,
            &f.dead_letter_bucket,
            &path,
            &serde_json::to_vec(&record)?,
        )?;
        Ok(())
    }

    fn parse(&self, state: &State, f: &Fixture) -> Result<Parsed> {
        let key = self.key(f)?;
        let bytes = STANDARD.decode(
            state
                .storage
                .versions
                .get(&self.id)
                .context("Missing object")?,
        )?;
        Ok(Parsed(f.parse(&key, &bytes)))
    }

    // Commit the cursor with all effects of each admitted chunk. A quota
    // pause retains the exact object version and resumes at its first unseen row.
    fn process(
        &mut self,
        runtime: &Runtime,
        state: &mut State,
        sync: &SyncConfig,
        parsed: Option<Parsed>,
    ) -> Result<Option<Instant>> {
        let f = &sync.fixture;
        let key = self.key(f)?;
        let parsed = match parsed {
            Some(data) => data,
            None => self.parse(state, f)?,
        };
        let Ok(rows) = parsed.0 else {
            state.journal.file(400, 0, 0);
            self.failure(state, f, &key, None, "parse")?;
            return Ok(None);
        };
        let mut rows = rows.into_iter().enumerate().skip(self.offset);
        while rows.len() > 0 {
            let chunk = rows.len().min(events::MAX_BATCH);
            // Reserve enough room for the entire chunk, including a possible
            // retry by key. Leave its quota and cursor untouched while full.
            if !state.can_meter(chunk) {
                self.waiting_for = Some(chunk);
                return Ok(Some(state.now()));
            }
            self.waiting_for = None;
            let count = http::charge_file(state, runtime, chunk);
            if count == 0 {
                let now = state.now();
                let seconds = 60 - now.timestamp().rem_euclid(60);
                let next = now
                    .checked_add_signed(TimeDelta::seconds(seconds))
                    .context("Minute overflow")?
                    - TimeDelta::nanoseconds(now.timestamp_subsec_nanos().into());
                return Ok(Some(next));
            }
            let failed = sync.ingest_rows(runtime, state, &self.id, rows.by_ref().take(count))?;
            if !failed.is_empty() {
                state.journal.file(400, 0, 0);
            }
            for (offset, reason) in failed {
                self.failure(state, f, &key, Some(offset), reason)?;
            }
            self.offset += count;
        }
        Ok(None)
    }
}

impl SyncConfig {
    fn ingest_rows(
        &self,
        runtime: &Runtime,
        state: &mut State,
        version: &str,
        rows: impl Iterator<Item = (usize, Row)>,
    ) -> Result<BTreeMap<usize, &'static str>> {
        let mut failures = BTreeMap::new();
        let mut offsets = Vec::new();
        let mut batch = Vec::new();
        for (i, row) in rows {
            match row {
                Ok(value) => {
                    batch.push(value);
                    offsets.push(i);
                }
                Err(reason) => {
                    failures.insert(i, reason);
                }
            }
        }
        let accept = |state: &mut State, batch: &[Value]| -> Result<bool> {
            let before = events::sequence(state);
            let status = self.ingest.accept(runtime, state, version, batch)?.status;
            let added = (events::sequence(state) - before) as usize;
            if status == 200 {
                state.journal.file(status, added, batch.len() - added);
            }
            ensure!(
                matches!(status, 200 | 400),
                "Unexpected file ingestion status"
            );
            Ok(status == 200)
        };
        if batch.is_empty() || accept(state, &batch)? {
            return Ok(failures);
        }

        // HTTP validation is atomic. Retry a rejected chunk by key, in first
        // appearance order, without charging again. Keep conflicting bodies
        // together so a rejected key cannot silently turn into first-wins.
        let mut by_key = BTreeMap::new();
        let mut groups: Vec<(Vec<usize>, Vec<Value>)> = Vec::new();
        for (i, row) in offsets.into_iter().zip(batch) {
            let Some(key) = row["idempotency_key"].as_str() else {
                failures.insert(i, "validation");
                continue;
            };
            let index = *by_key.entry(key.to_owned()).or_insert_with(|| {
                groups.push(Default::default());
                groups.len() - 1
            });
            groups[index].0.push(i);
            groups[index].1.push(row);
        }
        for (indices, rows) in groups {
            if !accept(state, &rows)? {
                failures.extend(indices.into_iter().map(|i| (i, "validation")));
            }
        }
        Ok(failures)
    }
}

fn failure(script: &mut VecDeque<Outcome>) -> Option<Outcome> {
    script
        .pop_front()
        .filter(|o| !matches!(o, Outcome::Success))
}

pub(crate) fn deliver(
    runtime: &Runtime,
    state: &mut State,
    id: &str,
    parent: Option<String>,
    parsed: Option<Parsed>,
) -> Result<()> {
    let sync = runtime.s3().context("Missing storage fixture")?;
    let Some(index) = state.storage.messages.iter().position(|m| m.id == id) else {
        // Already acknowledged by a separate queue consumer.
        return Ok(());
    };
    let mut message = state.storage.messages.remove(index);
    let now = state.now();
    let retry = || {
        now.checked_add_signed(TimeDelta::seconds(5))
            .context("Retry overflow")
    };
    let due = if message.visible > now {
        message.visible
    } else {
        message.receipt = None;
        if !message.finished
            && let Some(reason) = failure(&mut state.storage.read_outcomes)
        {
            state.observe_file_retry(reason);
            retry()?
        } else if !message.finished
            && let Some(next) = message.process(runtime, state, sync, parsed)?
        {
            next
        } else if let Some(reason) = failure(&mut state.storage.ack_outcomes) {
            state.observe_file_retry(reason);
            // The same notification will become visible again. Its terminal
            // cursor prevents reclassifying accepted rows after grace expires.
            // New notifications still deduplicate through ordinary event keys.
            message.finished = true;
            retry()?
        } else {
            state.storage.release(id);
            return Ok(());
        }
    };
    message.visible = due;
    state.schedule(due, 0, id, parent, JobKind::S3)?;
    state.storage.messages.insert(index, message);
    Ok(())
}
