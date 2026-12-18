use super::{Fixture, SyncConfig, put};
use crate::{
    http,
    runtime::{Active, Runtime, State},
};
use anyhow::{Context, Result};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::TimeDelta;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response,
    body::{Bytes, Incoming},
    server::conn::http1,
    service::service_fn,
};
use hyper_util::rt::{TokioIo, TokioTimer};
use serde::Deserialize;
use serde_json::json;
use std::{convert::Infallible, net::Ipv4Addr, sync::Arc, time::Duration};
use tokio::{net::TcpListener, time::timeout};

type Reply = Response<Full<Bytes>>;

struct Endpoint {
    active: Active,
    path: String,
    base: String,
}

// Bind before the offline policy is installed. Only an initialized provider
// and a process-local capability returned through the private socket can use it.
pub(crate) fn listen(active: Active) -> Result<String> {
    let socket = std::net::TcpListener::bind((Ipv4Addr::LOCALHOST, 0))?;
    socket.set_nonblocking(true)?;
    let listener = TcpListener::from_std(socket)?;
    let mut random = [0; 24];
    getrandom::fill(&mut random).map_err(|_| anyhow::anyhow!("Storage capability unavailable"))?;
    let path = format!("/{}", URL_SAFE_NO_PAD.encode(random));
    let base = format!("http://{}{path}", listener.local_addr()?);
    let endpoint = Arc::new(Endpoint {
        active,
        path,
        base: base.clone(),
    });
    tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let handler = endpoint.clone();
            tokio::spawn(async move {
                let service = service_fn(move |request| handler.clone().serve(request));
                let _ = http1::Builder::new()
                    .timer(TokioTimer::new())
                    .header_read_timeout(Duration::from_secs(5))
                    .serve_connection(TokioIo::new(stream), service)
                    .await;
            });
        }
    });
    Ok(base)
}

fn reply(status: u16, body: impl Into<Bytes>) -> Reply {
    Response::builder()
        .status(status)
        .body(Full::new(body.into()))
        .unwrap()
}

impl Endpoint {
    async fn serve(self: Arc<Self>, request: Request<Incoming>) -> Result<Reply, Infallible> {
        Ok(self
            .dispatch(request)
            .await
            .unwrap_or_else(|_| reply(500, "")))
    }

    async fn dispatch(&self, request: Request<Incoming>) -> Result<Reply> {
        let (parts, body) = request.into_parts();
        let Some((runtime, sync)) = self.active.get().and_then(|r| Some((r, r.s3()?))) else {
            return Ok(reply(403, ""));
        };
        let Some(path) = parts.uri.path().strip_prefix(&self.path) else {
            return Ok(reply(403, ""));
        };
        if !path.is_empty() && !path.starts_with('/') {
            return Ok(reply(403, ""));
        }
        let limit = if parts.method == Method::PUT {
            64 * 1024 * 1024
        } else {
            65536
        };
        let bytes =
            match timeout(Duration::from_secs(15), Limited::new(body, limit).collect()).await {
                Ok(Ok(bytes)) => bytes.to_bytes(),
                Ok(Err(_)) => return Ok(reply(413, "")),
                Err(_) => return Ok(reply(408, "")),
            };
        if parts.method == Method::POST && matches!(path, "" | "/") {
            let target = parts
                .headers
                .get("x-amz-target")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("");
            let Ok(command) = serde_json::from_slice::<QueueRequest>(&bytes) else {
                return Ok(reply(400, ""));
            };
            if command.queue_url != sync.queue_url(&self.base) {
                return Ok(reply(400, ""));
            }
            return runtime.transaction(|s| queue(s, sync, target, command));
        }
        let Some(path) = path.strip_prefix('/') else {
            return Ok(reply(400, ""));
        };
        let (bucket, raw) = path.split_once('/').unwrap_or((path, ""));
        let f = &sync.fixture;
        if bucket != f.bucket && bucket != f.dead_letter_bucket {
            return Ok(reply(404, ""));
        }
        if raw.is_empty() {
            return Ok(match (&parts.method, parts.uri.query()) {
                (&Method::HEAD, None) => Response::builder()
                    .header("x-amz-bucket-region", &f.region)
                    .body(Full::new(Bytes::new()))?,
                (&Method::GET, Some("notification" | "notification=")) => notification(f, bucket),
                _ => reply(400, ""),
            });
        }
        let Some(key) = http::decode(raw, false).filter(|k| k.len() <= 1024 && !k.contains('\0'))
        else {
            return Ok(reply(400, ""));
        };
        if parts
            .uri
            .query()
            .is_some_and(|q| !q.starts_with("x-id=") || q.contains('&'))
        {
            return Ok(reply(400, ""));
        }
        object(runtime, f, parts.method, bucket, &key, bytes)
    }
}

fn object(
    runtime: &Runtime,
    f: &Fixture,
    method: Method,
    bucket: &str,
    key: &str,
    bytes: Bytes,
) -> Result<Reply> {
    let path = format!("{bucket}/{key}");
    match method {
        Method::PUT => {
            // A successful source PUT promises a durable object version and
            // notification. Refuse overload before replacing even the old key.
            const MAX_NOTIFICATIONS: usize = 64;
            let version = runtime.transaction_if(|s| {
                if s.is_queued()
                    && bucket == f.bucket
                    && key.starts_with(&f.prefix)
                    && s.storage.messages.len() >= MAX_NOTIFICATIONS
                {
                    return Ok((None, false));
                }
                Ok((Some(put(s, f, bucket, key, &bytes)?), true))
            })?;
            let Some(version) = version else {
                return Ok(reply(503, ""));
            };
            Ok(Response::builder()
                .header("x-amz-version-id", version)
                .header("etag", format!("\"{}\"", crate::fixture::sha256(&bytes)))
                .body(Full::new(Bytes::new()))?)
        }
        Method::GET | Method::HEAD => runtime.read(|s| {
            let Some(contents) = s.storage.get(&path) else {
                return Ok(reply(404, ""));
            };
            Ok(Response::builder()
                .header("content-length", contents.len())
                .body(Full::new(if method == Method::GET {
                    Bytes::from(contents)
                } else {
                    Bytes::new()
                }))?)
        }),
        Method::DELETE => runtime.transaction(|s| {
            s.storage.delete(&path);
            Ok(reply(204, ""))
        }),
        _ => Ok(reply(405, "")),
    }
}

fn notification(f: &Fixture, bucket: &str) -> Reply {
    let mut xml = String::from(
        r#"<NotificationConfiguration xmlns="http://s3.amazonaws.com/doc/2006-03-01/">"#,
    );
    if bucket == f.bucket {
        xml.push_str(&format!("<QueueConfiguration><Id>orb-sync</Id><Queue>{}</Queue><Event>s3:ObjectCreated:*</Event>",f.queue_arn));
        if !f.prefix.is_empty() {
            let prefix = f
                .prefix
                .replace('&', "&amp;")
                .replace('<', "&lt;")
                .replace('>', "&gt;");
            xml.push_str(&format!("<Filter><S3Key><FilterRule><Name>prefix</Name><Value>{prefix}</Value></FilterRule></S3Key></Filter>"));
        }
        xml.push_str("</QueueConfiguration>");
    }
    xml.push_str("</NotificationConfiguration>");
    Response::builder()
        .header("content-type", "application/xml")
        .body(Full::new(Bytes::from(xml)))
        .unwrap()
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct QueueRequest {
    queue_url: String,
    max_number_of_messages: Option<u32>,
    visibility_timeout: Option<u32>,
    receipt_handle: Option<String>,
}

fn queue(
    state: &mut State,
    sync: &SyncConfig,
    target: &str,
    command: QueueRequest,
) -> Result<Reply> {
    let now = state.now();
    let result = match target {
        "AmazonSQS.GetQueueAttributes" => {
            let count = state
                .storage
                .messages
                .iter()
                .filter(|m| m.visible <= now)
                .count();
            json!({"Attributes":{"QueueArn":sync.fixture.queue_arn,"ApproximateNumberOfMessages":count.to_string(),
                "ApproximateNumberOfMessagesNotVisible":(state.storage.messages.len()-count).to_string()}})
        }
        "AmazonSQS.ReceiveMessage" => {
            let max = command.max_number_of_messages.unwrap_or(1);
            let seconds = command.visibility_timeout.unwrap_or(30);
            if !(1..=10).contains(&max) || seconds > 43200 {
                return Ok(reply(400, ""));
            }
            let mut messages = Vec::new();
            for index in 0..state.storage.messages.len() {
                if state.storage.messages[index].visible > now {
                    continue;
                }
                let receipt = state.allocate("receipt")?;
                let message = &mut state.storage.messages[index];
                message.visible = now
                    .checked_add_signed(TimeDelta::seconds(seconds.into()))
                    .context("Visibility overflow")?;
                message.receipt = Some(receipt);
                messages.push(json!({"MessageId":message.id,"Body":message.body,"ReceiptHandle":message.receipt}));
                if messages.len() == max as usize {
                    break;
                }
            }
            json!({"Messages":messages})
        }
        "AmazonSQS.DeleteMessage" => {
            let Some(handle) = command.receipt_handle else {
                return Ok(reply(400, ""));
            };
            let Some(index) = state
                .storage
                .messages
                .iter()
                .position(|m| m.receipt.as_ref() == Some(&handle))
            else {
                return Ok(reply(400, ""));
            };
            let message = state.storage.messages.remove(index);
            state.storage.release(&message.id);
            json!({})
        }
        _ => return Ok(reply(400, "")),
    };
    Ok(Response::builder()
        .header("content-type", "application/x-amz-json-1.0")
        .body(Full::new(Bytes::from(serde_json::to_vec(&result)?)))?)
}
