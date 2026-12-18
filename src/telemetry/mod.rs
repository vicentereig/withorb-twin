//! Opt-in, process-local OpenTelemetry. No global providers, collector or HTTP propagation.
//!
//! Keep one default (disabled) handle or create a [Telemetry::local] handle after
//! installing the offline policy. The destination must be a new private file.
//! Inspect its JSONL with `jq -c 'select(.type == "span")' capture.jsonl`.
//! Metric records are cumulative SDK points, grouped by name and labels. Times
//! ending in `unix_ms` are real UTC. Virtual waits and delays are span fields only.
//! Call [Telemetry::flush] outside billing before inspecting the final records.
//! Capture is best effort. Check [Telemetry::dropped] for saturation or IO loss.

mod carrier;
mod export;

pub use carrier::Carrier;
use carrier::Clock;
use export::Output;
use opentelemetry::{
    Context, KeyValue,
    metrics::{Counter, Gauge, Histogram, MeterProvider},
    trace::{Link, Status, TraceContextExt, Tracer, TracerProvider},
};
use opentelemetry_sdk::{
    Resource,
    metrics::{PeriodicReader, SdkMeterProvider},
    trace::{Sampler, SdkTracer, SdkTracerProvider},
};
use std::{
    collections::BTreeMap,
    fs::OpenOptions,
    io::{self, Write},
    os::unix::fs::OpenOptionsExt,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Bound both durable batch fan-in and the work per emitted span.
pub const MAX_LINKS: usize = 16;
pub const CAPTURE_BYTES: usize = 16 * 1024 * 1024;
pub const QUEUE_CAPACITY: usize = 512;

/// Only scheduler vocabulary and timing enter the adapter. Never pass a request,
/// job payload, correlation, customer identifier or free-form diagnostic.
#[derive(Clone, Copy)]
pub struct Attempt<'a> {
    pub stage: &'a str,
    pub cause: &'a str,
    pub attempt: usize,
    pub virtual_wait_ms: u64,
    pub virtual_lateness_ms: u64,
    pub delay_seconds: u32,
}

#[derive(Clone, Copy)]
pub enum Failure {
    Rejection,
    Timeout,
    Transaction,
}

pub enum Outcome {
    Success,
    Retry(Failure),
    Exhausted(Failure),
    Canceled,
}

// Keep the closed vocabulary here so neither a new job kind nor an untrusted
// field from inspection can silently introduce a new series.
fn stage_name(value: &str) -> &'static str {
    const STAGES: &[&str] = &[
        "s3",
        "metering",
        "rating",
        "ledger",
        "invoice",
        "alert",
        "webhook",
        "backfill",
        "subscription_change_expiry",
        "migration",
        "customer_cleanup",
        "provider",
        "accounting_sweep",
        "follow_up",
        "deliver",
    ];
    STAGES
        .iter()
        .copied()
        .find(|s| *s == value)
        .unwrap_or("unknown")
}

fn source(value: &str) -> &'static str {
    match value {
        "http" => "http",
        "s3" => "s3",
        "scheduler" => "scheduler",
        "fixture" => "fixture",
        _ => "unknown",
    }
}

#[derive(Clone, Default)]
pub struct Telemetry(Option<Arc<Capture>>);

// None denotes a drained stage. Omit a stage if its oldest job predates capture.
type Oldest = Arc<Mutex<BTreeMap<&'static str, Option<carrier::Stamp>>>>;

struct Capture {
    output: Output,
    clock: Clock,
    tracer: SdkTracer,
    meters: SdkMeterProvider,
    accepted: Counter<u64>,
    duplicates: Counter<u64>,
    retries: Counter<u64>,
    failures: Counter<u64>,
    processing: Histogram<f64>,
    wait: Histogram<f64>,
    lag: Histogram<f64>,
    depth: Gauge<u64>,
    oldest: Oldest,
    active: Gauge<u64>,
}

impl Telemetry {
    pub fn local(path: impl AsRef<Path>) -> io::Result<Self> {
        let file = OpenOptions::new()
            .create_new(true)
            .write(true)
            .mode(0o600)
            .open(path)?;
        Self::writer(file, CAPTURE_BYTES)
    }

    /// The writer runs on a dedicated thread. A smaller byte budget is useful
    /// for tests. On exhaustion or write failure no further lines are written.
    pub fn writer(writer: impl Write + Send + 'static, byte_limit: usize) -> io::Result<Self> {
        let clock = Clock::new()?;
        let output = Output::start(writer, byte_limit.min(CAPTURE_BYTES))?;
        let resource = Resource::builder_empty().build();
        let tracer = SdkTracerProvider::builder()
            .with_resource(resource.clone())
            .with_sampler(Sampler::AlwaysOn)
            .with_max_links_per_span(MAX_LINKS as u32)
            .with_max_events_per_span(2)
            .with_max_attributes_per_event(4)
            .with_max_attributes_per_span(16)
            .with_span_processor(output.clone())
            .build()
            .tracer("orb-twin");
        let reader = PeriodicReader::builder(output.clone())
            .with_interval(Duration::from_secs(5))
            .build();
        let meters = SdkMeterProvider::builder()
            .with_resource(resource)
            .with_reader(reader)
            .build();
        let meter = meters.meter("orb-twin");
        let histogram = |name| meter.f64_histogram(name).with_unit("ms").build();
        // A paused queue keeps aging even without writes. Copy at most one
        // timestamp per stage and never hold this lock while calling the SDK.
        let oldest = Oldest::default();
        let stamps = oldest.clone();
        let timer = clock.clone();
        let _age = meter
            .f64_observable_gauge("orb.queue.oldest")
            .with_unit("ms")
            .with_callback(move |observer| {
                let Ok(snapshot) = stamps.lock().map(|map| map.clone()) else {
                    return;
                };
                for (stage, stamp) in snapshot {
                    if let Some(ms) = stamp.map_or(Some(0.), |t| timer.elapsed(t)) {
                        observer.observe(ms, &[KeyValue::new("stage", stage)]);
                    }
                }
            })
            .build();
        Ok(Self(Some(Arc::new(Capture {
            clock,
            output,
            tracer,
            meters,
            accepted: meter.u64_counter("orb.rows.accepted").build(),
            duplicates: meter.u64_counter("orb.rows.duplicate").build(),
            retries: meter.u64_counter("orb.retries").build(),
            failures: meter.u64_counter("orb.failures.terminal").build(),
            processing: histogram("orb.processing"),
            wait: histogram("orb.queue.wait"),
            lag: histogram("orb.notification.lag"),
            depth: meter.u64_gauge("orb.queue.depth").build(),
            oldest,
            active: meter.u64_gauge("orb.workers.active").build(),
        }))))
    }

    pub fn enabled(&self) -> bool {
        self.0.is_some()
    }

    pub fn dropped(&self) -> u64 {
        self.0.as_ref().map_or(0, |c| c.output.dropped())
    }

    /// For shutdown and offline inspection only. The sink never runs on this
    /// thread. A successful barrier does not imply that no records were lost.
    pub fn flush(&self, timeout: Duration) -> bool {
        let Some(c) = &self.0 else { return true };
        let start = Instant::now();
        c.meters.force_flush().is_ok() && c.output.barrier(timeout.saturating_sub(start.elapsed()))
    }

    /// Sample process totals for one stage, including zero on drain.
    pub fn queue(&self, stage: &str, depth: u64, oldest: Option<&Carrier>, active: u64) {
        let Some(c) = &self.0 else { return };
        let stage = stage_name(stage);
        let labels = [KeyValue::new("stage", stage)];
        c.depth.record(depth, &labels);
        c.active.record(active, &labels);
        if let Ok(mut stamps) = c.oldest.lock() {
            if depth == 0 {
                stamps.insert(stage, None);
            } else if let Some(parent) = oldest {
                stamps.insert(stage, Some(parent.enqueued));
            } else {
                stamps.remove(stage);
            }
        }
    }

    pub(crate) fn active(&self, stage: &str, count: u64) {
        if let Some(c) = &self.0 {
            c.active
                .record(count, &[KeyValue::new("stage", stage_name(stage))]);
        }
    }

    pub(crate) fn producer(&self, cause: &str) -> Operation {
        Operation(
            self.0
                .as_ref()
                .map(|c| c.begin("enqueue", source(cause), &[], None)),
        )
    }

    pub fn accept(&self, cause: &str) -> Operation {
        self.accept_after(cause, None)
    }

    pub(crate) fn accept_after(&self, cause: &str, parent: Option<Carrier>) -> Operation {
        Operation(self.0.as_ref().map(|c| {
            let origin = c.clock.now();
            c.begin("accept", source(cause), parent.as_slice(), Some(origin))
        }))
    }

    /// Supply zero or one private carrier for normal work, several for fan-in.
    /// A batch is an independent root linked to its causes. The oldest included
    /// cause supplies the queue wait and the earliest origin supplies lag.
    pub fn attempt(&self, job: Attempt<'_>, causes: &[Carrier]) -> Operation {
        Operation(self.0.as_ref().map(|c| {
            let causes = &causes[..causes.len().min(MAX_LINKS)];
            let origin = causes
                .iter()
                .filter_map(|p| p.origin)
                .min_by_key(|t| t.unix_ms);
            // Stop the wait timer before starting the processing span.
            let wait = causes
                .iter()
                .min_by_key(|p| p.enqueued.unix_ms)
                .map(|p| c.clock.elapsed(p.enqueued));
            let mut work = c.begin(stage_name(job.stage), source(job.cause), causes, origin);
            let span = work.cx.span();
            span.set_attributes([
                KeyValue::new("attempt", job.attempt as i64),
                KeyValue::new("virtual_wait_ms", job.virtual_wait_ms as i64),
                KeyValue::new("virtual_lateness_ms", job.virtual_lateness_ms as i64),
                KeyValue::new("delay_seconds", i64::from(job.delay_seconds)),
            ]);
            if let Some(wait) = wait {
                if let Some(ms) = wait {
                    work.wait_ms = Some(ms);
                    span.add_event("queue.wait", vec![KeyValue::new("elapsed_ms", ms)]);
                } else {
                    span.add_event("clock.skew", vec![]);
                }
            }
            work
        }))
    }
}

struct Work {
    capture: Arc<Capture>,
    wait_ms: Option<f64>,
    cx: Context,
    labels: [KeyValue; 2],
    stage: &'static str,
    started: Instant,
    origin: Option<carrier::Stamp>,
}

impl Capture {
    fn begin(
        self: &Arc<Self>,
        stage: &'static str,
        cause: &'static str,
        causes: &[Carrier],
        origin: Option<carrier::Stamp>,
    ) -> Work {
        let started = Instant::now();
        let labels = [
            KeyValue::new("stage", stage),
            KeyValue::new("source", cause),
        ];
        let mut builder = self
            .tracer
            .span_builder(stage)
            .with_attributes(labels.clone());
        let parent = match causes {
            [] => Context::new(),
            [one] => one.context(),
            many => {
                let links = many
                    .iter()
                    .map(|p| p.context().span().span_context().clone())
                    .filter(|ctx| ctx.is_valid())
                    .map(Link::with_context)
                    .collect();
                builder = builder.with_links(links);
                Context::new()
            }
        };
        let span = builder.start_with_context(&self.tracer, &parent);
        Work {
            capture: self.clone(),
            wait_ms: None,
            cx: parent.with_span(span),
            labels,
            stage,
            started,
            origin,
        }
    }
}

/// Explicit context is safe to carry across awaits. No task-local or thread-local
/// parent can leak into an unrelated request.
#[must_use]
pub struct Operation(Option<Work>);

impl Operation {
    /// Keep the scheduled job's parent and real enqueue time. Extra inputs
    /// to a cumulative projection do not change this revision's lag origin.
    pub(crate) fn link(&mut self, other: &Carrier, staged: bool) {
        let Some(work) = &mut self.0 else { return };
        let context = other.context();
        let span = context.span();
        if span.span_context().is_valid() {
            work.cx.span().add_link(span.span_context().clone(), vec![]);
            // The close timer was scheduled before the first staged upload.
            if staged && work.origin.is_none() {
                work.origin = other.origin;
            }
        }
    }

    /// The current trace for private stage events. At fan-in this is the new
    /// root trace, distinct from all linked input traces.
    pub fn trace_id(&self) -> Option<String> {
        carrier::trace_id(&self.0.as_ref()?.cx)
    }

    /// Store the result only on the private job, in the same commit as enqueue.
    /// Call again for each successor, including a retry of the same job.
    pub fn enqueue(&self) -> Option<Carrier> {
        let work = self.0.as_ref()?;
        Carrier::new(&work.cx, work.origin, work.capture.clock.now())
    }

    /// Report committed rows once, excluding request replays.
    pub fn rows(&self, accepted: u64, duplicates: u64) {
        let Some(work) = &self.0 else { return };
        work.capture.accepted.add(accepted, &work.labels);
        work.capture.duplicates.add(duplicates, &work.labels);
        work.cx.span().set_attributes([
            KeyValue::new("accepted", accepted as i64),
            KeyValue::new("duplicate", duplicates as i64),
        ]);
    }

    /// Finish after commit. A canceled or stale attempt has no economic result.
    pub fn finish(self, result: Outcome) {
        let Some(work) = self.0 else { return };
        let c = work.capture;
        let span = work.cx.span();
        let elapsed = work.started.elapsed().as_secs_f64() * 1_000.;
        if let Some(ms) = work.wait_ms {
            c.wait.record(ms, &work.labels);
        }
        c.processing.record(elapsed, &work.labels);
        span.set_attribute(KeyValue::new("processing_ms", elapsed));
        let outcome = match result {
            Outcome::Success => {
                if work.stage == "webhook"
                    && let Some(origin) = work.origin
                {
                    if let Some(ms) = c.clock.elapsed(origin) {
                        c.lag.record(ms, &work.labels);
                        span.set_attribute(KeyValue::new("notification_lag_ms", ms));
                    } else {
                        span.add_event("clock.skew", vec![]);
                    }
                }
                span.set_status(Status::Ok);
                "success"
            }
            Outcome::Canceled => "canceled",
            Outcome::Retry(reason) | Outcome::Exhausted(reason) => {
                let event = if matches!(result, Outcome::Retry(_)) {
                    c.retries.add(1, &work.labels);
                    "retry"
                } else {
                    c.failures.add(1, &work.labels);
                    "exhausted"
                };
                let reason = match reason {
                    Failure::Rejection => "rejection",
                    Failure::Timeout => "timeout",
                    Failure::Transaction => "transaction",
                };
                span.add_event(event, vec![KeyValue::new("reason", reason)]);
                span.set_status(Status::error(reason));
                event
            }
        };
        span.set_attribute(KeyValue::new("outcome", outcome));
        span.end();
    }
}
