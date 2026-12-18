use super::Head;
use crate::runtime::{Active, Scope, sha256};
use anyhow::Result;
use async_tungstenite::{
    WebSocketStream,
    tokio::TokioAdapter,
    tungstenite::{
        Message,
        handshake::server::create_response_with_body,
        protocol::{Role, WebSocketConfig},
    },
};
use base64::{Engine, engine::general_purpose::STANDARD};
use futures_util::StreamExt;
use http_body_util::Full;
use hyper::{
    Method, Request, Response,
    body::{Bytes, Incoming},
    header,
    upgrade::Upgraded,
};
use hyper_util::rt::TokioIo;
use serde::Deserialize;
use serde_json::json;
use std::{io::Write, time::Duration};
use tokio::{sync::Semaphore, time::timeout};

type Wire = Response<Full<Bytes>>;
type Socket = WebSocketStream<TokioAdapter<TokioIo<Upgraded>>>;
const LIMIT: Duration = Duration::from_secs(5);
const MAX_FRAME: usize = 8 * 1024 * 1024;
static CLIENTS: Semaphore = Semaphore::const_new(16);

fn empty(status: u16) -> Wire {
    Response::builder()
        .status(status)
        .body(Full::default())
        .unwrap()
}

// The observer sends a local key. Serve only the assets built with this
// executable, even when a run directory contains another monitor/ tree.
fn asset(path: &str) -> Wire {
    const JS: &str = "text/javascript; charset=utf-8";
    const CSS: &str = "text/css; charset=utf-8";
    let (mime, body) = match path {
        "" | "index.html" => (
            "text/html; charset=utf-8",
            include_str!("monitor/index.html"),
        ),
        "app.js" => (JS, include_str!("monitor/app.js")),
        "billing.js" => (JS, include_str!("monitor/billing.js")),
        "instrument.js" => (JS, include_str!("monitor/instrument.js")),
        "saved.js" => (JS, include_str!("monitor/saved.js")),
        "stream.js" => (JS, include_str!("monitor/stream.js")),
        "ui.js" => (JS, include_str!("monitor/ui.js")),
        "monitor.css" => (CSS, include_str!("monitor/monitor.css")),
        "base.css" => (CSS, include_str!("monitor/base.css")),
        "tokens.css" => (CSS, include_str!("monitor/tokens.css")),
        "usage.json" => ("application/json", include_str!("monitor/usage.json")),
        _ => return empty(404),
    };
    Response::builder()
        .header(header::CONTENT_TYPE, mime)
        .header("X-Content-Type-Options", "nosniff")
        .header("Content-Security-Policy", "default-src 'self'; img-src 'self' data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'")
        .header(header::CACHE_CONTROL, "no-store")
        .body(Full::new(Bytes::from_static(body.as_bytes())))
        .unwrap()
}

pub(crate) async fn serve(active: Active, mut request: Request<Incoming>) -> Wire {
    if request.method() != Method::GET {
        return empty(405);
    }
    let headers = request.headers();
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return empty(400);
    };
    let name = host.split_once(':').map_or(host, |(h, _)| h);
    if !matches!(name, "127.0.0.1" | "localhost")
        || headers.get_all(header::HOST).iter().count() != 1
        || headers
            .get_all(header::ORIGIN)
            .iter()
            .any(|v| v.as_bytes() != format!("http://{host}").as_bytes())
    {
        return empty(403);
    }
    let path = request.uri().path();
    if path == "/monitor" {
        return Response::builder()
            .status(308)
            .header(header::LOCATION, "/monitor/")
            .body(Full::default())
            .unwrap();
    }
    if path != "/monitor/live" {
        return asset(path.strip_prefix("/monitor/").unwrap_or("/"));
    }
    if request.uri().query().is_some()
        || !headers
            .get("sec-websocket-key")
            .is_some_and(|k| STANDARD.decode(k.as_bytes()).is_ok_and(|v| v.len() == 16))
    {
        return empty(400);
    }
    let Ok(response) = create_response_with_body(&request, Full::default) else {
        return empty(400);
    };
    let Ok(permit) = CLIENTS.try_acquire() else {
        return empty(503);
    };
    let upgrade = hyper::upgrade::on(&mut request);
    tokio::spawn(async move {
        let _permit = permit;
        let Ok(Ok(stream)) = timeout(LIMIT, upgrade).await else {
            return;
        };
        let config = WebSocketConfig::default()
            .read_buffer_size(4096)
            .write_buffer_size(0)
            .max_write_buffer_size(MAX_FRAME + 128)
            .max_message_size(Some(4096))
            .max_frame_size(Some(4096));
        let mut socket = WebSocketStream::from_raw_socket(
            TokioAdapter::new(TokioIo::new(stream)),
            Role::Server,
            Some(config),
        )
        .await;
        let _ = session(&active, &mut socket).await;
        let _ = timeout(LIMIT, socket.close(None)).await;
    });
    response
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Subscribe {
    #[serde(rename = "type")]
    kind: String,
    key: String,
    scope: Option<Scope>,
    cursor: Option<Cursor>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Cursor {
    generation: String,
    sequence: u64,
}

async fn send(socket: &mut Socket, text: String) -> Result<()> {
    timeout(LIMIT, socket.send(Message::text(text))).await??;
    Ok(())
}

async fn error(socket: &mut Socket, reason: &str) -> Result<()> {
    send(socket, json!({"type":"error","reason":reason}).to_string()).await
}

impl Head {
    fn snapshot(&self) -> Result<String> {
        // Bound each snapshot independently, even if a fixture outgrows the
        // monitor. Reuse the already encoded events and serialize each entity
        // once, without cloning an entire materialized view per connection.
        let mut bytes = serde_json::to_vec(&self.envelope("snapshot"))?;
        bytes.pop(); // continue the envelope object
        bytes.extend_from_slice(br#","entities":["#);
        for (i, entity) in self.entities.values().enumerate() {
            if i > 0 {
                bytes.push(b',');
            }
            serde_json::to_writer(&mut bytes, entity)?;
            anyhow::ensure!(bytes.len() <= MAX_FRAME);
        }
        bytes.extend_from_slice(br#"],"activity":["#);
        for (i, event) in self
            .events
            .iter()
            .skip(self.events.len().saturating_sub(256))
            .enumerate()
        {
            if i > 0 {
                bytes.push(b',');
            }
            anyhow::ensure!(bytes.len() + event.len() + 2 <= MAX_FRAME);
            bytes.write_all(event.as_bytes())?;
        }
        bytes.extend_from_slice(b"]}");
        anyhow::ensure!(bytes.len() <= MAX_FRAME);
        Ok(String::from_utf8(bytes)?)
    }
}

async fn session(active: &Active, socket: &mut Socket) -> Result<()> {
    let Some(Ok(Message::Text(text))) = timeout(LIMIT, socket.next()).await? else {
        return error(socket, "invalid").await;
    };
    let Ok(Subscribe {
        kind,
        key,
        scope,
        mut cursor,
    }) = serde_json::from_str(&text)
    else {
        return error(socket, "invalid").await;
    };
    if kind != "subscribe" {
        return error(socket, "invalid").await;
    }
    let Some(runtime) = active.get() else {
        return error(socket, "uninitialized").await;
    };
    let hub = &runtime.live;
    let hash = sha256(key.as_bytes());
    let mut heads = hub.head.clone();
    // Capture a commit watermark while authenticating. The retained watch
    // value is a single immutable snapshot plus the exact ring ending there.
    let authorized = runtime.read(|state| {
        Ok(runtime
            .admin(state, &key)
            .then(|| hub.inbox.lock().unwrap().serial))
    })?;
    let Some(watermark) = authorized else {
        return error(socket, "unauthorized").await;
    };
    if scope.is_some_and(|s| s != runtime.run.scope) {
        return error(socket, "scope").await;
    }
    let mut resume = cursor.is_some();
    loop {
        let current = heads.borrow_and_update().clone();
        if let Some(head) = current.filter(|h| h.serial >= watermark) {
            if hub.inbox.lock().unwrap().revoked.contains(&hash) {
                return error(socket, "unauthorized").await;
            }
            if let Some(last) = &cursor {
                let start = head.sequence - head.events.len() as u64;
                let generation = last.generation != head.generation;
                if generation || !(start..=head.sequence).contains(&last.sequence) {
                    let mut frame = head.envelope("resnapshot_required");
                    frame["reason"] = json!(if generation { "generation" } else { "expired" });
                    return send(socket, frame.to_string()).await;
                }
                for event in head.events.iter().skip((last.sequence - start) as usize) {
                    if hub.inbox.lock().unwrap().revoked.contains(&hash) {
                        return error(socket, "unauthorized").await;
                    }
                    send(socket, (**event).clone()).await?;
                }
                if resume {
                    send(socket, head.envelope("resumed").to_string()).await?;
                    resume = false;
                }
            } else {
                let initial = head.clone();
                let Ok(text) = tokio::task::spawn_blocking(move || initial.snapshot()).await?
                else {
                    return error(socket, "unavailable").await;
                };
                if hub.inbox.lock().unwrap().revoked.contains(&hash) {
                    return error(socket, "unauthorized").await;
                }
                send(socket, text).await?;
            }
            cursor = Some(Cursor {
                generation: head.generation.clone(),
                sequence: head.sequence,
            });
        }
        tokio::select! {
            result = heads.changed() => if result.is_err() { return error(socket,"unavailable").await },
            message = socket.next() => match message {
                Some(Ok(Message::Ping(_) | Message::Pong(_))) => (),
                Some(Ok(Message::Text(_) | Message::Binary(_))) => return error(socket,"invalid").await,
                _ => return Ok(()),
            }
        }
    }
}
