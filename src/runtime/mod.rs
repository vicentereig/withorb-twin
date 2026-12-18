//! Small synthetic runs fit in a single versioned SQLite row. A checkpoint
//! copies that row, so new domains cannot accidentally omit part of a restore.
mod capture;
mod control;
pub(crate) mod live;
mod reservation;
mod scheduler;

use crate::fixture::{Fixture, Startup, sha256};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
pub use control::Control;
use rusqlite::{Connection, TransactionBehavior, params};
pub use scheduler::{Cause, JobKind, Outcome, Stage, StageEvent, StageInput, State, Transition};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock},
};

pub type Instant = DateTime<Utc>;
pub type Active = Arc<OnceLock<Runtime>>;

fn instant(input: &str) -> Result<Instant> {
    let time = DateTime::parse_from_rfc3339(input)?;
    ensure!(input.ends_with('Z') && time.timestamp_subsec_nanos() < 1_000_000_000);
    Ok(time.to_utc())
}

fn valid_name(s: &str) -> bool {
    (1..=64).contains(&s.len())
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Access {
    None,
    Read,
    Write,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Permissions {
    admin: bool,
    resources: BTreeMap<String, Access>,
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    execution: scheduler::Execution,
    seed: Option<String>,
    clock: Option<String>,
    timezone: Option<String>,
    keys: Option<Vec<String>>,
    permissions: BTreeMap<String, Permissions>,
    grace_seconds: BTreeMap<String, u32>,
    flags: BTreeMap<String, bool>,
    providers: BTreeMap<String, Value>,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Scope {
    run: String,
    account: String,
    mode: String,
}

impl Scope {
    fn key(&self) -> Result<String> {
        ensure!(valid_name(&self.run) && valid_name(&self.account));
        ensure!(matches!(self.mode.as_str(), "test" | "live"));
        Ok(serde_json::to_string(&(
            &self.run,
            &self.account,
            &self.mode,
        ))?)
    }
}

struct Run {
    workers: scheduler::Workers,
    s3: Option<crate::s3::SyncConfig>,
    scope: Scope,
    key: String,
    fingerprint: String,
    fixture: Fixture,
    settings: Settings,
    credentials: Vec<String>,
    anchor: Instant,
}

impl Run {
    fn new(base: &Startup, scope: Scope, mut settings: Settings) -> Result<Self> {
        let key = scope.key()?;
        settings.execution.validate()?;
        crate::providers::validate(&settings.providers)?;
        let mut fixture = base.fixture.clone();
        fixture.insert("account".into(), scope.account.clone());
        fixture.insert("mode".into(), scope.mode.clone());
        for (field, value) in [
            ("idSeed", settings.seed.take()),
            ("timezone", settings.timezone.take()),
            ("clock", settings.clock.take()),
        ] {
            if let Some(value) = value {
                fixture.insert(field.into(), value);
            }
        }
        let anchor = instant(&fixture["clock"])?;
        ensure!(valid_name(&fixture["idSeed"]) && jiff_tzdb::get(&fixture["timezone"]).is_some());
        let keys = settings
            .keys
            .take()
            .unwrap_or_else(|| vec!["twin-synthetic-test".into()]);
        ensure!(!keys.is_empty() && keys.iter().all(|k| valid_name(k) && k.starts_with("twin-")));
        let credentials: Vec<_> = keys.iter().map(|k| sha256(k.as_bytes())).collect();

        ensure!(settings.permissions.keys().all(|k| keys.contains(k)));
        settings.permissions = std::mem::take(&mut settings.permissions)
            .into_iter()
            .map(|(key, policy)| (sha256(key.as_bytes()), policy))
            .collect();

        // Preserve the bootstrap digest for an unmodified fixture. Run IDs and
        // ephemeral transport addresses are deliberately outside the digest.
        let mut identity = serde_json::to_value(&fixture)?;
        if settings.execution.queued() {
            identity["execution"] = serde_json::to_value(&settings.execution)?;
        }
        if keys != ["twin-synthetic-test"] {
            identity["keyHashes"] = json!(credentials);
        }
        if !settings.permissions.is_empty() {
            identity["permissions"] = json!(settings.permissions);
        }
        if !settings.grace_seconds.is_empty()
            || !settings.flags.is_empty()
            || !settings.providers.is_empty()
        {
            identity["settings"] =
                json!([settings.grace_seconds, settings.flags, settings.providers]);
        }
        let fingerprint = sha256(&serde_json::to_vec(&identity)?);
        Ok(Self {
            workers: scheduler::Workers::new(&settings.execution),
            s3: settings
                .providers
                .get("s3")
                .map(crate::s3::SyncConfig::load)
                .transpose()?,
            scope,
            key,
            fingerprint,
            fixture,
            settings,
            credentials,
            anchor,
        })
    }
}

#[derive(Clone)]
pub struct Runtime {
    capture: capture::Capture,
    pub(crate) costs: Arc<crate::costs::Cache>,
    live: Arc<live::Hub>,
    db: Arc<Mutex<Connection>>,
    run: Arc<Run>,
    reservations: Arc<reservation::Reservations>,
}

impl Runtime {
    fn initialize(
        db: Arc<Mutex<Connection>>,
        run: Run,
        sdk: crate::telemetry::Telemetry,
    ) -> Result<Self> {
        let run = Arc::new(run);
        let runtime = Self {
            capture: capture::Capture::new(sdk),
            live: Arc::new(live::Hub::new(run.clone())?),
            costs: Arc::default(),
            reservations: Arc::default(),
            db,
            run,
        };
        runtime.write_observed(|tx, batch| {
            let run = &runtime.run;
            tx.execute(
                "INSERT INTO twin_v1(scope, label, fingerprint, state) VALUES (?1, '', ?2, ?3)
                 ON CONFLICT(scope, label) DO NOTHING",
                params![
                    run.key,
                    run.fingerprint,
                    serde_json::to_vec(&State::new(run))?
                ],
            )?;
            let initial = runtime.load(tx, "")?;
            initial.sample_queue(&runtime.capture);
            batch.replace(&initial, serde_json::to_vec(&initial)?);
            Ok(())
        })?;
        Ok(runtime)
    }

    pub async fn shutdown(&self) {
        self.run.workers.stop();
        let _idle = self.run.workers.driver.lock().await;
        let sdk = self.capture.sdk();
        let _ =
            tokio::task::spawn_blocking(move || sdk.flush(std::time::Duration::from_millis(500)))
                .await;
    }

    pub fn fixture(&self) -> &Fixture {
        &self.run.fixture
    }
    pub fn grace_seconds(&self) -> &BTreeMap<String, u32> {
        &self.run.settings.grace_seconds
    }
    pub fn flags(&self) -> &BTreeMap<String, bool> {
        &self.run.settings.flags
    }
    pub fn providers(&self) -> &BTreeMap<String, Value> {
        &self.run.settings.providers
    }

    pub(crate) fn s3(&self) -> Option<&crate::s3::SyncConfig> {
        self.run.s3.as_ref()
    }

    pub(crate) fn scope_key(&self) -> &str {
        &self.run.key
    }

    pub(crate) fn authenticate(&self, header: &str) -> Option<String> {
        let (scheme, key) = header.split_once(' ')?;
        let hash = sha256(key.as_bytes());
        (scheme.eq_ignore_ascii_case("bearer") && self.run.credentials.contains(&hash))
            .then_some(hash)
    }

    pub(crate) fn admin(&self, state: &State, key: &str) -> bool {
        let hash = sha256(key.as_bytes());
        self.run.credentials.contains(&hash)
            && !state
                .resources
                .contains_key(&format!("http.revoked.{hash}"))
            && self
                .run
                .settings
                .permissions
                .get(&hash)
                .is_none_or(|policy| policy.admin)
    }

    pub(crate) fn permitted(&self, hash: &str, resource: &str, write: bool) -> bool {
        let Some(policy) = self.run.settings.permissions.get(hash) else {
            return true;
        };
        if policy.admin || resource == "ping" {
            return true;
        }
        if write && resource == "billing_entities" {
            return false;
        }
        match policy.resources.get(resource) {
            Some(Access::Write) => true,
            Some(Access::Read) => !write,
            _ => false,
        }
    }

    fn revoke(&self, key: &str) -> Result<()> {
        let hash = sha256(key.as_bytes());
        ensure!(self.run.credentials.contains(&hash));
        self.transaction(|s| {
            s.resources
                .insert(format!("http.revoked.{hash}"), Value::Bool(true));
            s.journal.revoked.insert(hash);
            Ok(())
        })
    }

    fn write<T>(&self, f: impl FnOnce(&mut rusqlite::Transaction<'_>) -> Result<T>) -> Result<T> {
        self.write_observed(|tx, _| f(tx))
    }

    fn write_observed<T>(
        &self,
        f: impl FnOnce(&mut rusqlite::Transaction<'_>, &mut live::Batch) -> Result<T>,
    ) -> Result<T> {
        let mut batch = live::Batch::default();
        let mut db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("Store unavailable"))?;
        let mut tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = f(&mut tx, &mut batch).and_then(|value| {
            tx.commit()?;
            Ok(value)
        });
        // A successful outer transaction can still discard a dry run, replay
        // or failed adjustment savepoint. Only a published snapshot counts.
        self.capture.settle(result.is_ok() && batch.bytes.is_some());
        let result = result?;
        self.live.publish(batch);
        Ok(result)
    }

    fn snapshot_bytes(&self, db: &Connection, label: &str) -> Result<Vec<u8>> {
        let bytes: Vec<u8> = db
            .query_row(
                "SELECT state FROM twin_v1 WHERE scope=?1 AND label=?2 AND fingerprint=?3",
                params![self.run.key, label, self.run.fingerprint],
                |r| r.get(0),
            )
            .context("Unknown checkpoint or incompatible fixture")?;
        Ok(bytes)
    }

    fn load(&self, db: &Connection, label: &str) -> Result<State> {
        let mut state: State = serde_json::from_slice(&self.snapshot_bytes(db, label)?)?;
        state.attach_capture(&self.capture);
        Ok(state)
    }

    fn save(&self, db: &Connection, state: &State) -> Result<Vec<u8>> {
        let bytes = serde_json::to_vec(state)?;
        ensure!(
            db.execute(
                "UPDATE twin_v1 SET state=?1 WHERE scope=?2 AND label='' AND fingerprint=?3",
                params![&bytes, self.run.key, self.run.fingerprint],
            )? == 1
        );
        state.sample_queue(&self.capture);
        Ok(bytes)
    }

    /// Synchronous transaction. Errors discard every state change, including IDs.
    /// Handlers must keep network I/O and other external effects outside this call.
    pub fn transaction<T>(&self, f: impl FnOnce(&mut State) -> Result<T>) -> Result<T> {
        self.transaction_if(|s| Ok((f(s)?, true)))
    }

    // Returning false discards the working snapshot, including queued effects and IDs.
    pub(crate) fn transaction_if<T>(
        &self,
        f: impl FnOnce(&mut State) -> Result<(T, bool)>,
    ) -> Result<T> {
        self.transaction_observed(f, |_, _| None)
    }

    pub(crate) fn observe_request(&self, request: Value) {
        let mut batch = live::Batch::default();
        batch.request(request);
        self.live.publish(batch);
    }

    pub(crate) fn transaction_observed<T>(
        &self,
        f: impl FnOnce(&mut State) -> Result<(T, bool)>,
        observation: impl FnOnce(&T, &State) -> Option<Value>,
    ) -> Result<T> {
        self.write_observed(|tx, batch| {
            let mut state = self.load(tx, "")?;
            let (result, commit) =
                crate::payments::tax::with_funding_settings(&mut state, self.providers(), f)?;
            if commit {
                batch.bytes = Some(self.save(tx, &state)?);
                batch.journal = std::mem::take(&mut state.journal);
            }
            if let Some(request) = observation(&result, &state) {
                batch.request(request);
            }
            Ok(result)
        })
    }

    pub fn read<T>(&self, f: impl FnOnce(&State) -> Result<T>) -> Result<T> {
        let db = self
            .db
            .lock()
            .map_err(|_| anyhow::anyhow!("Store unavailable"))?;
        f(&self.load(&db, "")?)
    }

    fn checkpoint(&self, label: &str) -> Result<()> {
        ensure!(valid_name(label));
        self.write(|tx| {
            ensure!(
                tx.execute(
                    "INSERT INTO twin_v1 SELECT scope, ?1, fingerprint, state FROM twin_v1
                 WHERE scope=?2 AND label='' AND fingerprint=?3",
                    params![label, self.run.key, self.run.fingerprint],
                )? == 1
            );
            Ok(())
        })
    }

    // Derive the fence from the live row under the SQLite writer. A checkpoint
    // can contain the same job IDs and a generation older than any active I/O.
    fn replace(&self, tx: &Connection, batch: &mut live::Batch, mut state: State) -> Result<()> {
        state.generation = self
            .load(tx, "")?
            .generation
            .checked_add(1)
            .context("Generation overflow")?;
        self.costs.clear();
        batch.replace(&state, self.save(tx, &state)?);
        Ok(())
    }

    fn restore(&self, label: &str) -> Result<()> {
        ensure!(valid_name(label));
        self.write_observed(|tx, batch| self.replace(tx, batch, self.load(tx, label)?))
    }

    fn reset(&self, revision: &str) -> Result<()> {
        ensure!(revision == self.run.fixture["revision"]);
        self.write_observed(|tx, batch| {
            tx.execute(
                "DELETE FROM twin_v1 WHERE scope=?1 AND label<>''",
                [&self.run.key],
            )?;
            self.replace(tx, batch, State::new(&self.run))
        })
    }
}
