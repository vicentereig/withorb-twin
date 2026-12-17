//! Stateless Streamable HTTP on the same loopback listener as /v1.
//! Only tools/call enters the REST quota and replay pipeline.
mod tools;

use crate::{events, http, runtime::State};
use anyhow::Result;
use chrono::TimeDelta;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    Method, Request, Response,
    body::{Bytes, Incoming},
    header,
};
use serde_json::{Value, json};
use std::{convert::Infallible, sync::Arc, time::Duration};
use tokio::time::timeout;

const VERSION: &str = "2025-06-18";
const MAX_RESULT: usize = 1_000_000;
type Wire = Response<Full<Bytes>>;

pub struct Mcp {
    rest: Arc<http::App>,
    tools: tools::Tools,
}

/// Internal request extension. An HTTP client cannot set this with a header.
#[derive(Clone)]
pub(crate) struct Target(pub(crate) String);

impl Target {
    // Use the same SQLite snapshot, clock and implicit bounds as event search.
    pub(crate) fn invalid(&self, input: &http::Input, state: &State) -> Option<http::Reply> {
        if self.0 != "/events/search" {
            return None;
        }
        let body = input.body.as_ref()?;
        let (start, end) = events::bounds(
            body["timeframe_start"].as_str(),
            body["timeframe_end"].as_str(),
            state.now(),
        )?;
        (end - start > TimeDelta::days(30)).then(|| http::validation("timeframe (maximum 30 days)"))
    }
}

impl Mcp {
    pub fn new(rest: http::App) -> Result<Self> {
        Ok(Self {
            rest: Arc::new(rest),
            tools: tools::load()?,
        })
    }

    pub async fn serve(self: Arc<Self>, request: Request<Incoming>) -> Result<Wire, Infallible> {
        if request.uri().path() != "/mcp" {
            return self.rest.clone().serve(request).await;
        }
        Ok(self
            .dispatch(request)
            .await
            .unwrap_or_else(|_| http::failure().wire().unwrap()))
    }

    async fn dispatch(&self, request: Request<Incoming>) -> Result<Wire> {
        let (parts, body) = request.into_parts();
        let headers = &parts.headers;
        // Local headless clients only. Reject browser origins.
        if headers.contains_key(header::ORIGIN) {
            return Ok(empty(403));
        }
        if parts.method != Method::POST {
            let mut reply = empty(405);
            reply
                .headers_mut()
                .insert(header::ALLOW, header::HeaderValue::from_static("POST"));
            return Ok(reply);
        }
        if self.rest.authenticate(headers)?.is_none() {
            return http::unauthorized().wire();
        }
        if !headers
            .get(header::CONTENT_TYPE)
            .and_then(|h| h.to_str().ok())
            .is_some_and(|s| {
                s.split(';')
                    .next()
                    .unwrap()
                    .trim()
                    .eq_ignore_ascii_case("application/json")
            })
        {
            return Ok(empty(415));
        }
        if headers
            .get("mcp-protocol-version")
            .is_some_and(|v| v != VERSION && v != "2025-03-26")
        {
            return Ok(empty(400));
        }
        let bytes = match timeout(
            Duration::from_secs(10),
            Limited::new(body, 8 * 1024 * 1024).collect(),
        )
        .await
        {
            Err(_) => return Ok(empty(408)),
            Ok(Err(_)) => return Ok(empty(413)),
            Ok(Ok(bytes)) => bytes.to_bytes(),
        };
        let Ok(msg) = crate::json::from_slice(&bytes) else {
            return Ok(error(Value::Null, -32700, "Parse error"));
        };
        if !valid(&msg) {
            return Ok(error(Value::Null, -32600, "Invalid request"));
        }
        let Some(id) = msg.get("id") else {
            return Ok(empty(202));
        };
        let params = &msg["params"];
        let result = match msg["method"].as_str().unwrap() {
            "initialize" => {
                let version = if params["protocolVersion"] == "2025-03-26" {
                    "2025-03-26"
                } else {
                    VERSION
                };
                json!({"protocolVersion":version,"capabilities":{"tools":{"listChanged":false}},
                    "serverInfo":{"name":"orb-twin","version":env!("CARGO_PKG_VERSION")}})
            }
            "ping" => json!({}),
            "tools/list" if params.get("cursor").is_none() => {
                json!({"tools":self.tools.values().map(|t| &t.description).collect::<Vec<_>>()})
            }
            "tools/list" => return Ok(error(id.clone(), -32602, "Invalid cursor")),
            "tools/call" => {
                let tool = params["name"]
                    .as_str()
                    .and_then(|name| self.tools.get(name));
                let args = params
                    .get("arguments")
                    .cloned()
                    .unwrap_or_else(|| json!({}));
                let (Some(tool), Value::Object(args)) = (tool, args) else {
                    return Ok(error(id.clone(), -32602, "Invalid tool or arguments"));
                };
                let Ok(mut request) = tool.request(args) else {
                    return Ok(error(id.clone(), -32602, "Invalid arguments"));
                };
                request.headers_mut().insert(
                    header::AUTHORIZATION,
                    headers[header::AUTHORIZATION].clone(),
                );
                let reply = self
                    .rest
                    .dispatch(request)
                    .await
                    .unwrap_or_else(|_| http::failure());
                if reply.status == 401 {
                    return reply.wire();
                }
                tool_result(reply)?
            }
            _ => return Ok(error(id.clone(), -32601, "Method not found")),
        };
        Ok(response(json!({"jsonrpc":"2.0","id":id,"result":result})))
    }
}

fn valid(msg: &Value) -> bool {
    msg["jsonrpc"] == "2.0"
        && msg["method"].is_string()
        && msg.get("result").is_none()
        && msg.get("error").is_none()
        && msg.get("params").is_none_or(Value::is_object)
        && msg
            .get("id")
            .is_none_or(|id| id.is_string() || id.is_i64() || id.is_u64())
}

fn tool_result(reply: http::Reply) -> Result<Value> {
    #[derive(serde::Serialize)]
    struct Payload {
        status: u16,
        body: Value,
    }
    let text = serde_json::to_string(&Payload {
        status: reply.status,
        body: reply.body,
    })?;
    let result = json!({"isError":!(200..300).contains(&reply.status),"content":[{"type":"text","text":text}]});
    if serde_json::to_vec(&result)?.len() > MAX_RESULT {
        return Ok(json!({"isError":true,"content":[{"type":"text","text":
            "Result exceeds 1 MB. Retry with a smaller limit or narrower filter."}]}));
    }
    Ok(result)
}

fn empty(status: u16) -> Wire {
    Response::builder()
        .status(status)
        .body(Full::new(Bytes::new()))
        .unwrap()
}
fn response(body: Value) -> Wire {
    Response::builder()
        .status(200)
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap()
}
fn error(id: Value, code: i32, message: &str) -> Wire {
    response(json!({"jsonrpc":"2.0","id":id,"error":{"code":code,"message":message}}))
}
