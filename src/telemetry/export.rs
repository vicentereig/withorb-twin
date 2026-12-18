//! One queue shared by both signals. SDK callbacks can only try_send, never
//! serialize spans, touch the destination or wait for the writer to shut down.
use super::{QUEUE_CAPACITY, carrier::unix_ms};
use opentelemetry::{Context, KeyValue};
use opentelemetry_sdk::{
    error::OTelSdkResult,
    metrics::{
        Temporality,
        data::{AggregatedMetrics, MetricData, ResourceMetrics},
        exporter::PushMetricExporter,
    },
    trace::{Span, SpanData, SpanProcessor},
};
use serde_json::{Value, json};
use std::{
    io::{self, Write},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, SyncSender},
    },
    thread,
    time::{Duration, SystemTime},
};

#[derive(Clone, Debug)]
pub(super) struct Output {
    tx: SyncSender<Record>,
    lost: Arc<AtomicU64>,
}

enum Record {
    Span(Box<SpanData>),
    Metric(Value),
    Barrier(SyncSender<bool>),
}

impl Output {
    pub(super) fn start(
        mut sink: impl Write + Send + 'static,
        mut remaining: usize,
    ) -> io::Result<Self> {
        let (tx, rx) = mpsc::sync_channel(QUEUE_CAPACITY);
        let lost = Arc::new(AtomicU64::default());
        let dropped = lost.clone();
        thread::Builder::new()
            .name("orb-capture".into())
            .spawn(move || {
                // Stop after the first failed write. A partial line must never be
                // joined to a later record. Drain until the last sender disappears.
                let mut failed = false;
                for record in rx {
                    if let Record::Barrier(reply) = record {
                        failed = failed || sink.flush().is_err();
                        let _ = reply.try_send(!failed);
                        continue;
                    }
                    if !failed {
                        let value = match record {
                            Record::Span(span) => span_json(&span),
                            Record::Metric(value) => value,
                            Record::Barrier(_) => unreachable!(),
                        };
                        let mut line = value.to_string().into_bytes();
                        line.push(b'\n');
                        if line.len() <= remaining && sink.write_all(&line).is_ok() {
                            remaining -= line.len();
                            continue;
                        }
                        failed = true;
                    }
                    dropped.fetch_add(1, Ordering::Relaxed);
                }
            })?;
        Ok(Self { tx, lost })
    }

    fn send(&self, record: Record) {
        if self.tx.try_send(record).is_err() {
            self.lost.fetch_add(1, Ordering::Relaxed);
        }
    }

    pub(super) fn dropped(&self) -> u64 {
        self.lost.load(Ordering::Relaxed)
    }

    pub(super) fn barrier(&self, timeout: Duration) -> bool {
        let (reply, result) = mpsc::sync_channel(1);
        self.tx.try_send(Record::Barrier(reply)).is_ok()
            && result.recv_timeout(timeout).unwrap_or(false)
    }
}

impl SpanProcessor for Output {
    fn on_start(&self, _: &mut Span, _: &Context) {}

    fn on_end(&self, span: SpanData) {
        // The SDK ends spans on drop, including operations discarded by a
        // rollback. Only explicit finish() after commit sets an outcome.
        if span
            .attributes
            .iter()
            .any(|kv| kv.key.as_str() == "outcome")
        {
            self.send(Record::Span(Box::new(span)));
        }
    }

    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }
    fn shutdown_with_timeout(&self, _: Duration) -> OTelSdkResult {
        Ok(())
    }
}

// The providers and contexts are private. Project only adapter-defined fields,
// never SDK resources, status messages, trace state or exemplars.
fn attributes<'a>(attrs: impl IntoIterator<Item = &'a KeyValue>) -> Value {
    let mut map = serde_json::Map::new();
    for kv in attrs {
        let name = kv.key.as_str();
        let value = match (name, &kv.value) {
            ("stage" | "source" | "outcome" | "reason", opentelemetry::Value::String(v)) => {
                json!(v.as_str())
            }
            (
                "attempt"
                | "accepted"
                | "duplicate"
                | "virtual_wait_ms"
                | "virtual_lateness_ms"
                | "delay_seconds",
                opentelemetry::Value::I64(v),
            ) => json!(v),
            (
                "elapsed_ms" | "processing_ms" | "notification_lag_ms",
                opentelemetry::Value::F64(v),
            ) => json!(v),
            _ => continue,
        };
        map.insert(name.into(), value);
    }
    Value::Object(map)
}

fn span_json(span: &SpanData) -> Value {
    let events: Vec<_> = span
        .events
        .iter()
        .map(|event| {
            json!({
                "name":event.name, "unix_ms":unix_ms(event.timestamp),
                "attributes":attributes(&event.attributes),
            })
        })
        .collect();
    let links: Vec<_> = span
        .links
        .iter()
        .map(|link| {
            json!({
                "trace_id":link.span_context.trace_id().to_string(),
                "span_id":link.span_context.span_id().to_string(),
            })
        })
        .collect();
    json!({
        "type":"span", "name":span.name,
        "trace_id":span.span_context.trace_id().to_string(),
        "span_id":span.span_context.span_id().to_string(),
        "parent_span_id":(span.parent_span_id != opentelemetry::trace::SpanId::INVALID)
            .then(|| span.parent_span_id.to_string()),
        "start_unix_ms":unix_ms(span.start_time), "end_unix_ms":unix_ms(span.end_time),
        "attributes":attributes(&span.attributes), "events":events, "links":links,
    })
}

impl PushMetricExporter for Output {
    async fn export(&self, metrics: &ResourceMetrics) -> OTelSdkResult {
        let now = unix_ms(SystemTime::now());
        for metric in metrics.scope_metrics().flat_map(|scope| scope.metrics()) {
            let emit = |kind: &str, labels: Value, value: Value| {
                self.send(Record::Metric(json!({
                    "type":"metric", "name":metric.name(), "unit":metric.unit(),
                    "unix_ms":now, "kind":kind, "labels":labels, "value":value,
                })));
            };
            match metric.data() {
                AggregatedMetrics::U64(MetricData::Sum(sum)) => {
                    for p in sum.data_points() {
                        emit("sum", attributes(p.attributes()), json!(p.value()));
                    }
                }
                AggregatedMetrics::U64(MetricData::Gauge(gauge)) => {
                    for p in gauge.data_points() {
                        emit("gauge", attributes(p.attributes()), json!(p.value()));
                    }
                }
                AggregatedMetrics::F64(MetricData::Gauge(gauge)) => {
                    for p in gauge.data_points() {
                        emit("gauge", attributes(p.attributes()), json!(p.value()));
                    }
                }
                AggregatedMetrics::F64(MetricData::Histogram(histogram)) => {
                    for p in histogram.data_points() {
                        emit(
                            "histogram",
                            attributes(p.attributes()),
                            json!({
                                "count":p.count(), "sum":p.sum(), "min":p.min(), "max":p.max(),
                                "bounds":p.bounds().collect::<Vec<_>>(),
                                "bucket_counts":p.bucket_counts().collect::<Vec<_>>(),
                            }),
                        );
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    fn force_flush(&self) -> OTelSdkResult {
        Ok(())
    }
    fn shutdown_with_timeout(&self, _: Duration) -> OTelSdkResult {
        Ok(())
    }
    fn temporality(&self) -> Temporality {
        Temporality::Cumulative
    }
}
