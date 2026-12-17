use super::*;
use crate::webhooks::Receivers;

#[derive(Clone, Serialize, Deserialize)]
pub struct Delivery {
    event_id: String,
    endpoint_id: String,
    style: String,
    attempt: usize,
}

impl Delivery {
    pub(super) fn trace(&self, trace: &mut Value) {
        trace["kind"] = json!("webhook");
        trace["event_id"] = json!(self.event_id);
        trace["endpoint_id"] = json!(self.endpoint_id);
        trace["attempt"] = json!(self.attempt + 1);
    }
}

pub(super) struct Send {
    job: Job,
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
    ) -> Result<()> {
        self.outbox.push(Event {
            id: id.into(),
            correlation: correlation.into(),
            at: self.now,
            payload,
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
        self.jobs
            .retain(|job| !matches!(&job.kind, JobKind::Webhook(d) if d.endpoint_id == id));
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
            url: url.into(),
            secret: secret.into(),
            body: body.into(),
        })
    }

    fn complete(&mut self, job: Job, status: Option<u16>) -> Result<()> {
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
            at: job.due,
            number: d.attempt + 1,
            outcome,
            endpoint_id: Some(d.endpoint_id.clone()),
            status,
        });
        // Disable/delete can remove the job during I/O. Keep the dispatch
        // history, but never retry or sample a canceled job, even after enable.
        if let Some(index) = self.jobs.iter().position(|pending| pending.id == job.id) {
            self.jobs.swap_remove(index);
            if self.webhooks.record(&d.endpoint_id, self.now, status) {
                self.cancel_webhooks(&d.endpoint_id);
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
        to: Option<&str>,
        limit: u32,
        receivers: &mut Receivers,
    ) -> Result<Value> {
        let target = to.map(instant).transpose()?;
        let mut count = 0;
        let mut completed = None;
        loop {
            let next = self.transaction(|state| {
                if let Some((job, status)) = completed.take() {
                    state.complete(job, status)?;
                }
                state.drive(self, target, limit, &mut count)
            })?;
            match next {
                Progress::Done(report) => return Ok(report),
                Progress::Post(send) => {
                    let status = receivers
                        .post(&send.url, &send.secret, send.job.due, send.body)
                        .await;
                    completed = Some((send.job, status));
                }
            }
        }
    }
}
