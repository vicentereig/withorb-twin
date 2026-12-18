use super::*;
use crate::webhooks::Receivers;

#[derive(Clone, Serialize, Deserialize)]
pub struct Delivery {
    event_id: String,
    endpoint_id: String,
    style: String,
    pub(super) attempt: usize,
}

impl Delivery {
    pub(super) fn trace(&self, trace: &mut Value) {
        trace["event_id"] = json!(self.event_id);
        trace["endpoint_id"] = json!(self.endpoint_id);
        trace["attempt"] = json!(self.attempt + 1);
    }
}

pub(super) struct Send {
    pub(super) job: Job,
    at: Instant,
    url: String,
    secret: String,
    body: String,
}

impl State {
    pub(crate) fn queue_webhooks(
        &mut self,
        id: &str,
        correlation: &str,
        payload: Value,
        targets: Vec<(String, String)>,
        event_type: Option<&str>,
        customer_id: Option<&str>,
    ) -> Result<()> {
        self.outbox.push(Event {
            id: id.into(),
            correlation: correlation.into(),
            at: self.now,
            payload,
            event_type: event_type.map(str::to_owned),
            customer_id: customer_id.map(str::to_owned),
        });
        for (endpoint_id, style) in targets {
            self.schedule(
                self.now,
                0,
                correlation,
                None,
                JobKind::Webhook(Delivery {
                    endpoint_id,
                    event_id: id.into(),
                    style,
                    attempt: 0,
                }),
            )?;
        }
        Ok(())
    }

    pub(crate) fn cancel_webhooks(&mut self, id: &str) {
        self.cancel(|job| matches!(&job.kind, JobKind::Webhook(d) if d.endpoint_id == id));
    }

    pub(super) fn prepare(&self, job: &Job, delivery: &Delivery) -> Result<Send> {
        let (url, secret) = self
            .webhooks
            .target(&delivery.endpoint_id)
            .context("Inactive endpoint")?;
        let event = self
            .outbox
            .iter()
            .find(|e| e.id == delivery.event_id)
            .context("Missing intent")?;
        let body = event.payload[&delivery.style]
            .as_str()
            .context("Missing rendering")?;
        Ok(Send {
            job: job.clone(),
            at: self.now,
            url: url.into(),
            secret: secret.into(),
            body: body.into(),
        })
    }

    pub(super) fn complete(&mut self, job: Job, at: Instant, status: Option<u16>) -> Result<()> {
        self.begin_ack();
        let JobKind::Webhook(d) = &job.kind else {
            anyhow::bail!("Unexpected job")
        };
        let outcome = match status {
            Some(200..=299) => Outcome::Success,
            Some(_) => Outcome::Rejection,
            None => Outcome::Timeout,
        };
        self.attempts.push(Attempt {
            event_id: d.event_id.clone(),
            correlation: job.correlation.clone(),
            at,
            number: d.attempt + 1,
            outcome,
            endpoint_id: Some(d.endpoint_id.clone()),
            status,
        });
        // Disable/delete can remove the job during I/O. Keep the dispatch
        // history, but never retry or sample a canceled job, even after enable.
        if let Some(index) = self
            .jobs
            .iter()
            .position(|pending| pending.id == job.id && pending.sequence == job.sequence)
        {
            self.jobs.swap_remove(index);
            if self.webhooks.record(&d.endpoint_id, self.now, status) {
                self.cancel_webhooks(&d.endpoint_id);
                if self.is_queued() {
                    self.retry(&job, outcome, &[])?;
                }
            } else if self.is_queued() {
                return self.finish(job, outcome);
            } else if !matches!(outcome, Outcome::Success)
                && let Some(delay) = RETRIES.get(d.attempt)
            {
                self.schedule(
                    self.after(*delay)?,
                    job.priority,
                    &job.correlation,
                    Some(job.id.clone()),
                    JobKind::Webhook(Delivery {
                        attempt: d.attempt + 1,
                        ..d.clone()
                    }),
                )?;
            }
        }
        self.executed.push(job);
        Ok(())
    }
}

impl Runtime {
    // Commit the clock and leave the job pending before I/O. A crash before
    // recording the ack may redeliver the same event, never the business change.
    pub(in crate::runtime) async fn drive(
        &self,
        command: Drive<'_>,
        receivers: &mut Receivers,
    ) -> Result<Value> {
        let _local = self.run.workers.driver.try_lock()?;
        ensure!(!self.run.workers.stopped());
        let (target, limit, step) = match command {
            Drive::Automatic(to, _) => (Some(to), 100_000, false),
            Drive::Advance(to) => (Some(instant(to)?), 100_000, false),
            Drive::Drain(limit) => (None, limit, false),
            Drive::Step => (None, 1, true),
        };
        // The lock spans external I/O, but never holds a SQLite transaction.
        // Other processes can still replace the scope and invalidate this drive.
        let _driver =
            if self.run.settings.execution.queued() && !matches!(command, Drive::Automatic(..)) {
                Some(
                    self.reserve("scheduler.clock")?
                        .context("Clock already in use")?,
                )
            } else {
                None
            };
        let mut drive = workers::Driver::new(target, limit, step);
        if let Drive::Automatic(_, generation) = command {
            drive.generation = Some(generation);
        }
        let mut count = 0;
        let mut completed = None;
        loop {
            let next = if self.run.settings.execution.queued() {
                let rt = self.clone();
                let (d, progress) = tokio::task::spawn_blocking(move || {
                    let progress = drive.turn(&rt, completed);
                    (drive, progress)
                })
                .await?;
                completed = None;
                drive = d;
                progress?
            } else {
                self.transaction(|state| {
                    if let Some((job, at, status)) = completed.take() {
                        state.complete(job, at, status)?;
                    }
                    state.drive(self, target, limit, step, &mut count)
                })?
            };
            match next {
                Progress::Done(report) => return Ok(report),
                Progress::Continue => continue,
                Progress::Post(send) => {
                    let status = receivers
                        .post(&send.url, &send.secret, send.at, send.body)
                        .await;
                    completed = Some((send.job, send.at, status));
                }
            }
        }
    }
}
