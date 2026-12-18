use opentelemetry::{Context, propagation::TextMapPropagator, trace::TraceContextExt};
use opentelemetry_sdk::propagation::TraceContextPropagator;
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    io,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

/// Private metadata only. Never copy into a public trace, fingerprint or replay key.
#[derive(Clone, Serialize, Deserialize)]
pub struct Carrier {
    traceparent: String,
    pub(super) origin: Option<Stamp>,
    pub(super) enqueued: Stamp,
}

impl Carrier {
    /// Optional monitor join key for a pending job. Expose only this derived
    /// ID on private inspection, never the serialized carrier.
    pub fn trace_id(&self) -> Option<String> {
        trace_id(&self.context())
    }

    pub(super) fn new(cx: &Context, origin: Option<Stamp>, enqueued: Stamp) -> Option<Self> {
        let mut headers = HashMap::new();
        TraceContextPropagator::new().inject_context(cx, &mut headers);
        Some(Self {
            traceparent: headers.remove("traceparent")?,
            origin,
            enqueued,
        })
    }

    pub(super) fn context(&self) -> Context {
        // Accept only the fixed-size v00 field emitted here. Do not propagate
        // baggage, tracestate or other stored fields into the SDK.
        if self.traceparent.len() != 55 || !self.traceparent.starts_with("00-") {
            return Context::new();
        }
        let headers = HashMap::from([("traceparent".to_owned(), self.traceparent.clone())]);
        TraceContextPropagator::new().extract_with_context(&Context::new(), &headers)
    }
}

pub(super) fn trace_id(cx: &Context) -> Option<String> {
    let span = cx.span();
    let ctx = span.span_context();
    ctx.is_valid().then(|| ctx.trace_id().to_string())
}

/// SQLite reloads even within a process. Scope monotonic ticks to one capture
/// session, falling back to wall time only for a predecessor from another session.
#[derive(Clone)]
pub(super) struct Clock {
    session: u64,
    start: Instant,
}

#[derive(Clone, Copy, Serialize, Deserialize)]
pub(super) struct Stamp {
    session: u64,
    ticks_ns: u64,
    pub(super) unix_ms: u64,
}

pub(super) fn unix_ms(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl Clock {
    pub(super) fn new() -> io::Result<Self> {
        Ok(Self {
            session: getrandom::u64()
                .map_err(|_| io::Error::other("telemetry clock unavailable"))?,
            start: Instant::now(),
        })
    }

    pub(super) fn now(&self) -> Stamp {
        Stamp {
            session: self.session,
            ticks_ns: self.start.elapsed().as_nanos() as u64,
            unix_ms: unix_ms(SystemTime::now()),
        }
    }

    pub(super) fn elapsed(&self, stamp: Stamp) -> Option<f64> {
        let now = self.now();
        if stamp.session == now.session {
            Some(now.ticks_ns.checked_sub(stamp.ticks_ns)? as f64 / 1_000_000.)
        } else {
            Some(now.unix_ms.checked_sub(stamp.unix_ms)? as f64)
        }
    }
}
