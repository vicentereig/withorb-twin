//! Offline ObjectCreated integration. The private control socket provisions a
//! loopback transport. Both protocols and the worker share the SQLite snapshot.
mod delivery;
mod parse;
mod wire;

use crate::{
    http,
    runtime::{Instant, JobKind, Outcome, State},
};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::STANDARD};
pub(crate) use delivery::{Parsed, deliver, parse_file};
use percent_encoding::{NON_ALPHANUMERIC, utf8_percent_encode};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
pub(crate) use wire::listen;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fixture {
    bucket: String,
    dead_letter_bucket: String,
    region: String,
    queue_arn: String,
    source_access: BTreeSet<String>,
    dead_letter_access: BTreeSet<String>,
    #[serde(default)]
    prefix: String,
    #[serde(default)]
    mapping: BTreeMap<String, String>,
    #[serde(default)]
    csv_types: BTreeMap<String, parse::CsvType>,
}

pub(crate) struct SyncConfig {
    fixture: Fixture,
    ingest: http::FileIngest,
}

fn name(s: &str) -> bool {
    (3..=63).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !s.starts_with('-')
        && !s.ends_with('-')
}

impl SyncConfig {
    pub(crate) fn load(value: &Value) -> Result<Self> {
        let f: Fixture = serde_json::from_value(value.clone())?;
        ensure!(name(&f.bucket) && name(&f.dead_letter_bucket) && f.bucket != f.dead_letter_bucket);
        ensure!(name(&f.region));
        let arn: Vec<_> = f.queue_arn.split(':').collect();
        ensure!(
            matches!(arn.as_slice(), ["arn","aws","sqs", region, account, queue]
            if *region == f.region && account.len() == 12 && account.bytes().all(|b| b.is_ascii_digit()) && name(queue))
        );
        for permission in ["s3:ListBucket", "s3:GetObject", "s3:GetObjectAcl"] {
            ensure!(
                f.source_access.contains(permission) && f.dead_letter_access.contains(permission)
            );
        }
        for permission in ["s3:PutObject", "s3:PutObjectAcl"] {
            ensure!(f.dead_letter_access.contains(permission));
        }
        ensure!(
            f.prefix.len() <= 1024
                && !f.prefix.contains('*')
                && !f.prefix.chars().any(char::is_control)
        );
        let mut targets = BTreeSet::new();
        for (source, target) in &f.mapping {
            ensure!(!source.is_empty() && parse::recognized(target) && targets.insert(target));
        }
        ensure!(f.csv_types.keys().all(|n| !n.is_empty()));
        Ok(Self {
            fixture: f,
            ingest: http::FileIngest::load()?,
        })
    }

    fn queue_url(&self, base: &str) -> String {
        let arn: Vec<_> = self.fixture.queue_arn.split(':').collect();
        format!("{base}/{}/{}", arn[4], arn[5])
    }

    pub(crate) fn endpoints(&self, base: &str) -> Value {
        json!({"endpoint":base, "queueUrl":self.queue_url(base)})
    }
}

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Storage {
    // Current version by bucket/key. Pending notifications retain their
    // specific object versions even when two PUTs race before a drain.
    current: BTreeMap<String, String>,
    versions: BTreeMap<String, String>,
    messages: Vec<Message>,
    #[serde(default)]
    pub(crate) read_outcomes: VecDeque<Outcome>,
    #[serde(default)]
    pub(crate) ack_outcomes: VecDeque<Outcome>,
}

#[derive(Deserialize, Serialize)]
struct Message {
    id: String,
    body: String,
    visible: Instant,
    receipt: Option<String>,
    offset: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    waiting_for: Option<usize>,
    #[serde(default)]
    finished: bool,
}

impl Storage {
    pub(crate) fn waiting_for(&self, id: &str) -> usize {
        self.messages
            .iter()
            .find(|m| m.id == id)
            .and_then(|m| m.waiting_for)
            .unwrap_or_default()
    }

    fn release(&mut self, version: &str) {
        if !self.messages.iter().any(|m| m.id == version)
            && !self.current.values().any(|v| v == version)
        {
            self.versions.remove(version);
        }
    }

    fn delete(&mut self, path: &str) {
        if let Some(version) = self.current.remove(path) {
            self.release(&version);
        }
    }

    fn get(&self, path: &str) -> Option<Vec<u8>> {
        let id = self.current.get(path)?;
        STANDARD.decode(self.versions.get(id)?).ok()
    }
}

fn put(state: &mut State, f: &Fixture, bucket: &str, key: &str, bytes: &[u8]) -> Result<String> {
    let path = format!("{bucket}/{key}");
    let id = state.allocate("object")?;
    state.storage.delete(&path);
    state.storage.current.insert(path, id.clone());
    state
        .storage
        .versions
        .insert(id.clone(), STANDARD.encode(bytes));
    if bucket == f.bucket && key.starts_with(&f.prefix) {
        let now = state.now();
        let encoded = utf8_percent_encode(key, NON_ALPHANUMERIC)
            .to_string()
            .replace("%20", "+");
        let body = json!({"Records":[{
            "eventVersion":"2.1","eventSource":"aws:s3","awsRegion":f.region,
            "eventTime":now,"eventName":"ObjectCreated:Put",
            "s3":{"s3SchemaVersion":"1.0","configurationId":"orb-sync",
                "bucket":{"name":bucket,"arn":format!("arn:aws:s3:::{bucket}")},
                "object":{"key":encoded,"size":bytes.len(),"versionId":id}}
        }]});
        state.storage.messages.push(Message {
            id: id.clone(),
            body: body.to_string(),
            visible: now,
            receipt: None,
            offset: 0,
            waiting_for: None,
            finished: false,
        });
        state.schedule(now, 0, &id, None, JobKind::S3)?;
    }
    Ok(id)
}
