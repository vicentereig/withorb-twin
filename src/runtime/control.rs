use super::{
    Active, Run, Runtime, Scope, Settings,
    scheduler::{Adjustment, Operation, Outcome, Query},
};
use crate::{
    fixture::Startup,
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
    path::Path,
    sync::{Arc, Mutex},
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
        settings: Settings,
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
    Arrange {
        operation: Operation,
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
    storage_url: Option<String>,
    base: Startup,
    url: String,
    db: Arc<Mutex<Connection>>,
    active: Active,
}

impl Control {
    pub fn start(
        base: Startup,
        url: String,
        directory: Option<&Path>,
        database: Option<&Path>,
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
            storage_url: None,
            base,
            url,
            db: Arc::new(Mutex::new(db)),
            active: active.clone(),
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
            ensure!(runtime.run.scope == run.scope && runtime.run.fingerprint == run.fingerprint);
        } else {
            let runtime = Runtime::initialize(self.db.clone(), run)?;
            ensure!(self.active.set(runtime).is_ok());
        }
        let current = &self.active.get().context("Not initialized")?.run;
        let mut ready = json!({"baseUrl":self.url, "fingerprint":current.fingerprint, "fixture":current.fixture});
        if let Some(sync) = &current.s3 {
            ready["s3"] = sync.endpoints(
                self.storage_url
                    .as_deref()
                    .context("Private listener required")?,
            );
        }
        Ok(ready)
    }

    async fn dispatch(&self, req: Request, receivers: &mut Receivers) -> Result<Value> {
        if let Command::Initialize { revision, settings } = req.command {
            return self.initialize(req.scope, &revision, settings);
        }
        let runtime = self.active.get().context("Not initialized")?;
        ensure!(req.scope == runtime.run.scope);
        match req.command {
            Command::Initialize { .. } => unreachable!(),
            Command::Revoke { key } => runtime.revoke(&key)?,
            Command::Checkpoint { label } => runtime.checkpoint(&label)?,
            Command::Restore { label } => runtime.restore(&label)?,
            Command::Reset { revision } => runtime.reset(&revision)?,
            Command::Advance { to } => return runtime.drive(Some(&to), 100_000, receivers).await,
            Command::Drain { limit } => {
                let report = runtime.drive(None, limit, receivers).await?;
                if limit > 0 && report.get("error").is_none() {
                    runtime.costs.clear();
                }
                return Ok(report);
            }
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
                outcomes,
            } => {
                runtime.transaction(|s| {
                    s.arrange(operation, outcomes);
                    Ok(())
                })?;
            }
        }
        Ok(json!({"fingerprint":runtime.run.fingerprint}))
    }

    async fn serve(self, listener: UnixListener) {
        let mut receivers = Receivers::default();
        while let Ok((stream, _)) = listener.accept().await {
            let _ = self.exchange(stream, &mut receivers).await;
        }
    }

    async fn exchange(&self, mut stream: UnixStream, receivers: &mut Receivers) -> Result<()> {
        // Serialize commands, but bound client reads and writes independently
        // of the five-second deadline for each HTTP delivery.
        let mut line = Vec::new();
        let limit = Duration::from_secs(3);
        timeout(
            limit,
            BufReader::new((&mut stream).take(65536)).read_until(b'\n', &mut line),
        )
        .await??;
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
                timeout(limit, stream.write_all(b"{\"attached\":true}\n")).await??;
                return receivers.attach(url, stream).await;
            }
            Some(request) => self
                .dispatch(request, receivers)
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
