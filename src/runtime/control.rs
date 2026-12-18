use super::{
    Active, Run, Runtime, Scope, Settings,
    scheduler::{Adjustment, Drive, Operation, Outcome, Query, Stage},
};
use crate::{
    fixture::Startup,
    telemetry::Telemetry,
    webhooks::{self, Receivers},
};
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    fs::{DirBuilder, OpenOptions},
    os::unix::fs::{DirBuilderExt, OpenOptionsExt},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, OnceLock},
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::{UnixListener, UnixStream},
    time::timeout,
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    scope: Scope,
    command: Command,
}

#[derive(Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Initialize {
        revision: String,
        #[serde(default)]
        settings: Box<Settings>,
    },
    Revoke {
        key: String,
    },
    Checkpoint {
        label: String,
    },
    Restore {
        label: String,
    },
    Advance {
        to: String,
    },
    Drain {
        limit: u32,
    },
    Step,
    TelemetryFlush,
    Workers,
    Hold {
        stage: Stage,
    },
    Release,
    Delay {
        stage: Stage,
        seconds: u32,
    },
    Pause {
        stage: Stage,
    },
    Resume {
        stage: Stage,
    },
    Arrange {
        operation: Operation,
        stage: Option<Stage>,
        outcomes: VecDeque<Outcome>,
    },
    Inspect {
        #[serde(default)]
        query: Query,
    },
    Reset {
        revision: String,
    },
    Provider {
        action: crate::providers::Action,
    },
    Payment {
        action: crate::payments::Action,
    },
    Reporting {
        action: Box<crate::reporting::Action>,
    },
    LicenseAlert {
        subscription_id: String,
        license_type_id: String,
        currency: String,
        percentages: Vec<u8>,
    },
    WebhookType {
        name: String,
    },
    Webhook {
        event_type: String,
        fields: Value,
    },
    WebhookReceiver {
        url: String,
    },
    Adjust {
        request: Adjustment,
    },
}

pub struct Control {
    capture: Box<dyn Fn() -> Telemetry + Send + Sync>,
    sdk: OnceLock<Telemetry>,
    storage_url: Option<String>,
    base: Startup,
    url: String,
    db: Arc<Mutex<Connection>>,
    active: Active,
    receivers: Arc<tokio::sync::Mutex<Receivers>>,
    inline: tokio::sync::Mutex<()>,
}

impl Control {
    pub fn start(
        base: Startup,
        url: String,
        directory: Option<&Path>,
        database: Option<&Path>,
    ) -> Result<Active> {
        Self::start_with_capture(base, url, directory, database, None)
    }

    pub fn start_with_capture(
        base: Startup,
        url: String,
        directory: Option<&Path>,
        database: Option<&Path>,
        capture: Option<PathBuf>,
    ) -> Result<Active> {
        Self::start_with_exporter(base, url, directory, database, move || {
            capture
                .as_ref()
                .and_then(|path| Telemetry::local(path).ok())
                .unwrap_or_default()
        })
    }

    /// Delay SDK creation until queued initialization under the offline policy.
    /// Embedded services can supply an isolated local writer here.
    pub fn start_with_exporter(
        base: Startup,
        url: String,
        directory: Option<&Path>,
        database: Option<&Path>,
        capture: impl Fn() -> Telemetry + Send + Sync + 'static,
    ) -> Result<Active> {
        ensure!(
            directory.is_some() || database.is_none(),
            "Persistence requires private controls"
        );
        let db = if let Some(path) = database {
            ensure!(
                path != Path::new(":memory:") && !path.as_os_str().is_empty(),
                "Expected a database file"
            );
            OpenOptions::new()
                .create(true)
                .append(true)
                .mode(0o600)
                .open(path)?;
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?
        } else {
            Connection::open_in_memory()?
        };
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS twin_v1 (
            scope TEXT NOT NULL, label TEXT NOT NULL, fingerprint TEXT NOT NULL,
            state BLOB NOT NULL, PRIMARY KEY(scope,label)
        ) STRICT;",
        )?;
        let active = Active::default();
        let mut control = Self {
            capture: Box::new(capture),
            sdk: OnceLock::new(),
            storage_url: None,
            base,
            url,
            db: Arc::new(Mutex::new(db)),
            active: active.clone(),
            receivers: Default::default(),
            inline: Default::default(),
        };
        if let Some(dir) = directory {
            // Refuse existing paths, including symlinks. Controls stay on Unix.
            DirBuilder::new().mode(0o700).create(dir)?;
            let listener = UnixListener::bind(dir.join("control.sock"))?;
            control.storage_url = Some(crate::s3::listen(active.clone())?);
            tokio::spawn(control.serve(listener));
        } else {
            let fixture = &control.base.fixture;
            let scope = Scope {
                run: "default".into(),
                account: fixture["account"].clone(),
                mode: fixture["mode"].clone(),
            };
            control.initialize(scope, &fixture["revision"], Settings::default())?;
        }
        Ok(active)
    }

    fn initialize(&self, scope: Scope, revision: &str, settings: Settings) -> Result<Value> {
        ensure!(revision == self.base.fixture["revision"]);
        let run = Run::new(&self.base, scope, settings)?;
        if let Some(runtime) = self.active.get() {
            let prior = &runtime.run.settings.execution;
            ensure!(
                runtime.run.scope == run.scope
                    && runtime.run.fingerprint == run.fingerprint
                    && prior.workers.unwrap_or(1) == run.settings.execution.workers.unwrap_or(1)
                    && prior.auto_tick_ms == run.settings.execution.auto_tick_ms
            );
        } else {
            // Only private queued initialization uses capture. The binary
            // installs the offline policy before polling the control task.
            let sdk = if run.settings.execution.queued() {
                self.sdk.get_or_init(&self.capture).clone()
            } else {
                Telemetry::default()
            };
            let runtime = Runtime::initialize(self.db.clone(), run, sdk)?;
            if let Some(ms) = runtime.run.settings.execution.auto_tick_ms {
                // A second process can inspect or replace the scope, but it
                // cannot add another clock's elapsed time to this one.
                let guard = runtime
                    .reserve("scheduler.clock")?
                    .context("Clock already in use")?;
                let rt = runtime.clone();
                let receivers = self.receivers.clone();
                tokio::spawn(async move {
                    let _driver = guard;
                    let _ = Self::automatic(rt, receivers, Duration::from_millis(ms)).await;
                });
            }
            ensure!(self.active.set(runtime).is_ok());
        }
        let current = &self.active.get().context("Not initialized")?.run;
        let mut ready = json!({"baseUrl":self.url, "fingerprint":current.fingerprint, "fixture":current.fixture});
        if current.settings.execution.queued() {
            let options = &current.settings.execution;
            ready["execution"] = serde_json::to_value(options)?;
            if let Some(workers) = options.workers {
                ready["execution"]["workers"] = json!(workers);
            }
            if let Some(ms) = options.auto_tick_ms {
                ready["execution"]["auto_tick_ms"] = json!(ms);
            }
        }
        if let Some(sync) = &current.s3 {
            ready["s3"] = sync.endpoints(
                self.storage_url
                    .as_deref()
                    .context("Private listener required")?,
            );
        }
        Ok(ready)
    }

    async fn automatic(
        rt: Runtime,
        receivers: Arc<tokio::sync::Mutex<Receivers>>,
        period: Duration,
    ) -> Result<()> {
        let mut anchor = None;
        let mut timer = tokio::time::interval(period);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        while !rt.run.workers.stopped() {
            timer.tick().await;
            if anchor.is_none() {
                let Ok((generation, now)) = rt.read(|s| Ok((s.generation, s.now()))) else {
                    continue;
                };
                anchor = Some((generation, now, tokio::time::Instant::now()));
            }
            let (generation, start, wall) = anchor.unwrap();
            let elapsed = chrono::TimeDelta::from_std(wall.elapsed())?;
            let target = start
                .checked_add_signed(elapsed)
                .context("Clock overflow")?;
            let mut attached = receivers.lock().await;
            if rt
                .drive(Drive::Automatic(target, generation), &mut attached)
                .await
                .is_ok()
            {
                rt.costs.clear();
            } else {
                // A restore/reset invalidates both the dispatch and its wall anchor.
                anchor = None;
            }
        }
        Ok(())
    }

    async fn drive(&self, runtime: &Runtime, command: Drive<'_>) -> Result<Value> {
        let mut receivers = self.receivers.try_lock()?;
        runtime.drive(command, &mut receivers).await
    }

    async fn dispatch(&self, req: Request) -> Result<Value> {
        if let Command::Initialize { revision, settings } = req.command {
            return self.initialize(req.scope, &revision, *settings);
        }
        let runtime = self.active.get().context("Not initialized")?;
        ensure!(req.scope == runtime.run.scope && !runtime.run.workers.stopped());
        match req.command {
            Command::Initialize { .. } => unreachable!(),
            Command::Workers => {
                ensure!(runtime.run.settings.execution.queued());
                return runtime.read(|s| Ok(runtime.run.workers.snapshot(s.generation)));
            }
            Command::Hold { stage } => runtime.hold(Some(stage))?,
            Command::Release => runtime.hold(None)?,
            Command::Revoke { key } => runtime.revoke(&key)?,
            Command::Checkpoint { label } => runtime.checkpoint(&label)?,
            Command::Restore { label } => runtime.restore(&label)?,
            Command::Reset { revision } => runtime.reset(&revision)?,
            Command::TelemetryFlush => {
                let sdk = runtime.capture.sdk();
                return Ok(tokio::task::spawn_blocking(move || {
                    let flushed = sdk.enabled() && sdk.flush(Duration::from_millis(500));
                    json!({"enabled":sdk.enabled(),"flushed":flushed,"dropped":sdk.dropped()})
                })
                .await?);
            }
            Command::Advance { to } => {
                return self.drive(runtime, Drive::Advance(&to)).await;
            }
            Command::Drain { limit } => {
                let report = self.drive(runtime, Drive::Drain(limit)).await?;
                if limit > 0 && report.get("error").is_none() {
                    runtime.costs.clear();
                }
                return Ok(report);
            }
            Command::Step => {
                let report = self.drive(runtime, Drive::Step).await?;
                if report["count"] == 1 {
                    runtime.costs.clear();
                }
                return Ok(report);
            }
            Command::Delay { stage, seconds } => {
                runtime.transaction(|s| s.delay(stage, seconds))?
            }
            Command::Pause { stage } => runtime.transaction(|s| s.pause(stage, true))?,
            Command::Resume { stage } => runtime.transaction(|s| s.pause(stage, false))?,
            Command::Provider { action } => {
                return runtime.transaction(|s| action.apply(s, runtime));
            }
            Command::Payment { action } => {
                return runtime.transaction(|s| action.apply(s, runtime));
            }
            Command::Reporting { action } => return action.run(runtime),
            Command::LicenseAlert {
                subscription_id,
                license_type_id,
                currency,
                percentages,
            } => {
                return runtime.transaction(|s| {
                    let id = crate::alerts::seed_license(
                        s,
                        &subscription_id,
                        &license_type_id,
                        &currency,
                        &percentages,
                    )?;
                    crate::alerts::reconcile(s, runtime.providers(), runtime.grace_seconds())?;
                    Ok(json!({"id":id}))
                });
            }
            Command::WebhookType { name } => {
                return runtime.transaction(|s| s.webhooks.add_type(name));
            }
            Command::Webhook { event_type, fields } => {
                return runtime.transaction(|s| {
                    let correlation = s.allocate("producer")?;
                    let id = webhooks::publish(s, &correlation, &event_type, fields)?;
                    Ok(json!({"event_id":id, "correlation":correlation}))
                });
            }
            Command::WebhookReceiver { .. } => anyhow::bail!("Invalid receiver"),
            Command::Adjust { request } => return runtime.adjust(request),
            Command::Inspect { query } => return runtime.read(|s| s.inspect(query)),
            Command::Arrange {
                operation,
                stage,
                outcomes,
            } => {
                runtime.transaction(|s| s.arrange(operation, stage, outcomes))?;
            }
        }
        Ok(json!({"fingerprint":runtime.run.fingerprint}))
    }

    async fn serve(self, listener: UnixListener) {
        let control = Arc::new(self);
        let slots = Arc::new(tokio::sync::Semaphore::new(16));
        while let Ok(permit) = slots.clone().acquire_owned().await {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let control = control.clone();
            tokio::spawn(async move {
                let _permit = permit;
                let _ = control.exchange(stream).await;
            });
        }
    }

    async fn exchange(&self, mut stream: UnixStream) -> Result<()> {
        // Keep pause, inspection and release available during a stalled drive.
        // Bound client reads and writes independently
        // of the five-second deadline for each HTTP delivery.
        let mut line = Vec::new();
        let limit = Duration::from_secs(3);
        timeout(
            limit,
            BufReader::new((&mut stream).take(65536)).read_until(b'\n', &mut line),
        )
        .await??;
        let _serial = if self
            .active
            .get()
            .is_some_and(|rt| !rt.run.settings.execution.queued())
        {
            Some(self.inline.lock().await)
        } else {
            None
        };
        let reply = match line
            .strip_suffix(b"\n")
            .and_then(|b| serde_json::from_slice::<Request>(b).ok())
        {
            Some(Request {
                scope,
                command: Command::WebhookReceiver { url },
            }) if self.active.get().is_some_and(|r| r.run.scope == scope)
                && webhooks::valid_url(&url) =>
            {
                let mut receivers = self.receivers.lock().await;
                timeout(limit, stream.write_all(b"{\"attached\":true}\n")).await??;
                return receivers.attach(url, stream).await;
            }
            Some(request) => self
                .dispatch(request)
                .await
                .unwrap_or_else(|_| json!({"error":"control_rejected"})),
            None => json!({"error":"invalid_command"}),
        };
        let mut bytes = serde_json::to_vec(&reply)?;
        bytes.push(b'\n');
        timeout(limit, stream.write_all(&bytes)).await??;
        Ok(())
    }
}
