mod contract;
mod page;
mod policy;
pub(crate) use contract::decode;
pub(crate) use policy::charge_file;

use crate::{
    fixture::{Fixture, sha256},
    runtime::{Active, Runtime, State},
};
use anyhow::{Context, Result, ensure};
use contract::Contract;
use http_body_util::{BodyExt, Full, Limited};
use hyper::{
    HeaderMap, Method, Request, Response,
    body::{Bytes, Incoming},
    header,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, convert::Infallible, sync::Arc, time::Duration};

pub struct Input<'a> {
    pub method: &'a Method,
    pub path: &'a str,
    pub operation: &'a str,
    pub params: BTreeMap<String, String>,
    pub query: BTreeMap<String, Vec<String>>,
    pub headers: &'a HeaderMap,
    pub body: Option<Value>,
    // Bulk license requests report schema and domain failures in a single pass.
    pub(crate) invalid_operations: std::collections::BTreeSet<usize>,
    pub fixture: &'a Fixture,
    pub flags: &'a BTreeMap<String, bool>,
    pub providers: &'a BTreeMap<String, Value>,
    pub grace_seconds: &'a BTreeMap<String, u32>,
    /// Opaque audit identity, independent of the authorization and replay headers.
    pub(crate) api_key_id: String,
    pub(crate) cost_cache: &'a crate::costs::Cache,
    scope: &'a str,
}

impl Input<'_> {
    pub fn param(&self, name: &str) -> Option<&str> {
        self.query.get(name)?.first().map(String::as_str)
    }

    fn sorted_pairs(&self) -> Vec<(&str, &str)> {
        let mut pairs: Vec<_> = self
            .query
            .iter()
            .flat_map(|(k, vs)| vs.iter().map(|v| (k.as_str(), v.as_str())))
            .collect();
        pairs.sort();
        pairs
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Reply {
    pub status: u16,
    #[serde(deserialize_with = "crate::json::value")]
    pub body: Value,
    headers: BTreeMap<String, String>,
}

impl Reply {
    pub fn header(mut self, name: &str, value: &str) -> Self {
        self.headers.insert(name.to_ascii_lowercase(), value.into());
        self
    }

    pub(crate) fn wire(&self) -> Result<Response<Full<Bytes>>> {
        let mut builder = Response::builder().status(self.status);
        for (k, v) in &self.headers {
            builder = builder.header(k, v);
        }
        let bytes = if self.status == 204 {
            Bytes::new()
        } else {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Bytes::from(serde_json::to_vec(&self.body)?)
        };
        Ok(builder.body(Full::new(bytes))?)
    }
}

pub fn json(status: u16, body: Value) -> Reply {
    Reply {
        status,
        body,
        headers: BTreeMap::new(),
    }
}

pub fn problem(status: u16, suffix: &str, title: &str) -> Reply {
    let kind = if status == 403 {
        "about:blank".into()
    } else {
        format!("https://docs.withorb.com/reference/error-responses#{status}-{suffix}")
    };
    json(
        status,
        json!({"status":status,"type":kind,"title":title,"detail":title}),
    )
}

pub fn validation(field: &str) -> Reply {
    let mut reply = problem(400, "request-validation-errors", "Invalid request");
    reply.body["validation_errors"] = json!([format!("Invalid or missing {field}")]);
    reply
}
pub(crate) fn unauthorized() -> Reply {
    problem(401, "authentication-error", "Invalid bearer credentials")
}
pub(crate) fn failure() -> Reply {
    problem(500, "internal-server-error", "Twin handler failed").header("transient-error", "true")
}

pub type Handler = fn(&Input, &mut State) -> Result<Reply>;

struct Route {
    method: Method,
    template: String,
    handler: Handler,
    contract: Option<Contract>,
}

impl Route {
    fn specificity(&self) -> impl Iterator<Item = bool> + '_ {
        self.template.split('/').map(|part| part.starts_with('{'))
    }

    fn matches(&self, method: &Method, path: &str) -> bool {
        if self.method != method {
            return false;
        }
        let mut parts = path.split('/');
        for part in self.template.split('/') {
            let Some(actual) = parts.next() else {
                return false;
            };
            if part != actual && (!part.starts_with('{') || actual.is_empty()) {
                return false;
            }
        }
        parts.next().is_none()
    }
}

pub struct Routes {
    api: BTreeMap<(String, String), Contract>,
    entries: Vec<Route>,
}

/// File delivery bypasses HTTP authentication and replay. Validate the same
/// pinned request body before entering the ordinary event transaction.
pub(crate) struct FileIngest(Contract);

impl FileIngest {
    pub(crate) fn load() -> Result<Self> {
        Ok(Self(
            Routes::load()?
                .api
                .remove(&("POST".into(), "/ingest".into()))
                .context("Missing ingestion contract")?,
        ))
    }

    pub(crate) fn accept(
        &self,
        runtime: &Runtime,
        state: &mut State,
        version: &str,
        rows: &[Value],
    ) -> Result<Reply> {
        if let Some(error) = self.0.invalid_body(&json!({"events":rows})) {
            return Ok(error);
        }
        let grace = runtime
            .grace_seconds()
            .get("reports")
            .copied()
            .unwrap_or(43200);
        crate::events::batch(
            state,
            rows,
            chrono::TimeDelta::seconds(grace.into()),
            crate::events::Source::S3(version),
        )
    }
}

impl Routes {
    pub fn load() -> Result<Self> {
        let api = serde_json::from_slice(&std::fs::read("sources/orb-openapi.json")?)?;
        Ok(Self {
            api: contract::compile(api)?,
            entries: vec![],
        })
    }

    pub fn add(&mut self, method: Method, path: &str, handler: Handler) -> Result<()> {
        self.insert(method, path, handler, false)
    }

    /// Only for the offline bootstrap extension probe in a temporary build.
    #[doc(hidden)]
    pub fn local_get(&mut self, path: &str, handler: Handler) -> Result<()> {
        ensure!(path == "/probe");
        self.insert(Method::GET, path, handler, true)
    }

    fn insert(&mut self, method: Method, path: &str, handler: Handler, probe: bool) -> Result<()> {
        ensure!(
            !self
                .entries
                .iter()
                .any(|r| r.method == method && r.template == path),
            "Duplicate route {method} /v1{path}"
        );
        let contract = if probe {
            None
        } else {
            Some(
                self.api
                    .remove(&(method.to_string(), path.to_owned()))
                    .with_context(|| format!("Unpinned operation {method} {path}"))?,
            )
        };
        self.entries.push(Route {
            method,
            template: path.into(),
            handler,
            contract,
        });
        // Prefer a literal at the first differing segment, even on equal parameter counts.
        self.entries
            .sort_by(|a, b| a.specificity().cmp(b.specificity()));
        Ok(())
    }
}

pub struct App {
    pub routes: Routes,
    pub active: Active,
}

fn single<'a>(headers: &'a HeaderMap, name: &str) -> Result<Option<&'a str>> {
    let mut values = headers.get_all(name).iter();
    let value = values.next().map(|v| v.to_str()).transpose()?;
    ensure!(values.next().is_none());
    Ok(value)
}

impl App {
    pub async fn serve(
        self: Arc<Self>,
        request: Request<Incoming>,
    ) -> Result<Response<Full<Bytes>>, Infallible> {
        if request.uri().path() == "/monitor" || request.uri().path().starts_with("/monitor/") {
            return Ok(crate::runtime::live::serve(self.active.clone(), request).await);
        }
        let reply = self.dispatch(request).await.and_then(|r| r.wire());
        Ok(reply.unwrap_or_else(|_| failure().wire().unwrap()))
    }

    pub(crate) fn authenticate(&self, headers: &HeaderMap) -> Result<Option<(&Runtime, String)>> {
        let Some(runtime) = self.active.get() else {
            return Ok(None);
        };
        let Some(hash) = single(headers, "authorization")
            .ok()
            .flatten()
            .and_then(|v| runtime.authenticate(v))
        else {
            return Ok(None);
        };
        if runtime.read(|s| Ok(policy::revoked(s, &hash)))? {
            return Ok(None);
        }
        Ok(Some((runtime, hash)))
    }

    pub(crate) async fn dispatch<B>(&self, request: Request<B>) -> Result<Reply>
    where
        B: hyper::body::Body<Data = Bytes>,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let headers = request.headers();
        let Some((runtime, hash)) = self.authenticate(headers)? else {
            return Ok(unauthorized());
        };
        let method = request.method();
        let path = request.uri().path().strip_prefix("/v1").unwrap_or("");
        let Some(route) = self.routes.entries.iter().find(|r| r.matches(method, path)) else {
            return Ok(problem(404, "url-not-found", "Unknown twin route"));
        };
        if route.template == crate::costs::GROUPED
            && runtime.flags().get("grouped_costs") != Some(&true)
        {
            return Ok(problem(404, "url-not-found", "Unknown twin route"));
        }
        if !policy::allowed(runtime, &hash, &route.template, method) {
            return Ok(problem(403, "", "Insufficient permissions"));
        }
        // A placeholder such as an invoice ID equal to "summary" must
        // never dispatch a different operation on behalf of a tool.
        if let Some(target) = request.extensions().get::<crate::mcp::Target>()
            && target.0 != route.template
        {
            return Ok(validation("path"));
        }
        let mut observation = (method != Method::GET).then(|| {
            json!({
                "type":"request","source":"http","method":method.as_str(),"path":route.template
            })
        });
        let reply = async {
            let method = request.method();
            let headers = request.headers();
            let key = if matches!(*method, Method::POST | Method::PATCH) {
                match single(headers, "idempotency-key") {
                    Ok(None) => None,
                    Ok(Some(v)) if (1..=64).contains(&v.len()) => Some(v.to_owned()),
                    _ => return Ok(validation("Idempotency-Key")),
                }
            } else {
                None
            };
            let dry = match single(headers, "dry-run") {
                Ok(None) => false,
                Ok(Some(v)) if v.eq_ignore_ascii_case("false") => false,
                Ok(Some(v)) if v.eq_ignore_ascii_case("true") => {
                    method != Method::GET
                        && !matches!(
                            route.template.as_str(),
                            "/ingest" | "/events/{event_id}" | "/events/{event_id}/deprecate"
                        )
                }
                _ => return Ok(validation("Dry-Run")),
            };
            if dry && headers.contains_key("idempotency-key") {
                return Ok(validation("Dry-Run with Idempotency-Key"));
            }
            let slot = key
                .as_ref()
                .map(|k| format!("http.{}", sha256(k.as_bytes())));
            let _reservation = if let Some(slot) = &slot {
                let Some(guard) = runtime.reserve(slot)? else {
                    return Ok(policy::conflict().header("idempotency-key", key.as_ref().unwrap()));
                };
                Some(guard)
            } else {
                None
            };

            let result = route
                .perform(
                    runtime,
                    &hash,
                    request,
                    dry,
                    slot.as_deref(),
                    &mut observation,
                )
                .await;
            let reply = result.unwrap_or_else(|_| failure());
            Ok::<_, anyhow::Error>(match key {
                Some(key) if reply.status != 401 => reply.header("idempotency-key", &key),
                _ => reply,
            })
        }
        .await?;
        if let Some(mut request) = observation {
            request["status"] = json!(reply.status);
            runtime.observe_request(request);
        }
        Ok(reply)
    }
}

impl Route {
    async fn perform<B>(
        &self,
        runtime: &Runtime,
        hash: &str,
        request: Request<B>,
        dry: bool,
        slot: Option<&str>,
        observation: &mut Option<Value>,
    ) -> Result<Reply>
    where
        B: hyper::body::Body<Data = Bytes>,
        B::Error: Into<Box<dyn std::error::Error + Send + Sync>>,
    {
        let (mut parts, body) = request.into_parts();
        let path = &parts.uri.path()[3..];
        let Some(params) = contract::parameters(&self.template, path) else {
            return Ok(validation("path"));
        };
        let Some(query) = contract::query(parts.uri.query()) else {
            return Ok(validation("query"));
        };
        let read = Limited::new(body, 8 * 1024 * 1024).collect();
        let bytes = match tokio::time::timeout(Duration::from_secs(10), read).await {
            Ok(Ok(bytes)) => bytes.to_bytes(),
            Ok(Err(_)) => {
                return Ok(problem(
                    413,
                    "request-too-large",
                    "Cannot read request body",
                ));
            }
            Err(_) => return Ok(problem(408, "request-timeout", "Request timed out")),
        };
        let body = if bytes.is_empty() {
            None
        } else {
            let Ok(Some(content)) = single(&parts.headers, "content-type") else {
                return Ok(validation("Content-Type"));
            };
            if !content
                .split(';')
                .next()
                .unwrap()
                .trim()
                .eq_ignore_ascii_case("application/json")
            {
                return Ok(validation("Content-Type"));
            }
            let Ok(value) = crate::json::from_slice(&bytes) else {
                return Ok(validation("body"));
            };
            Some(value)
        };
        parts.headers.remove(header::AUTHORIZATION);
        parts.headers.remove("idempotency-key");
        // Domain-separate the public ID from the private revocation digest.
        // Identical fixtures retain their IDs across restarts and replay runs.
        let fixture = runtime.fixture();
        let actor = sha256(&serde_json::to_vec(&(
            "api-key-actor",
            &fixture["account"],
            &fixture["mode"],
            hash,
        ))?);
        let mut input = Input {
            invalid_operations: Default::default(),
            method: &parts.method,
            path,
            params,
            query,
            headers: &parts.headers,
            body,
            operation: self.contract.as_ref().map_or("probe", |c| &c.id),
            fixture,
            cost_cache: &runtime.costs,
            api_key_id: format!("key_{actor}"),
            flags: runtime.flags(),
            providers: runtime.providers(),
            grace_seconds: runtime.grace_seconds(),
            scope: runtime.scope_key(),
        };
        let digest = slot.map(|_| policy::fingerprint(&input)).transpose()?;
        if let Some(reply) = policy::admit(runtime, &input, hash)? {
            return Ok(reply);
        }
        let mut request = observation.clone();
        let count = input
            .body
            .as_ref()
            .and_then(|b| b["events"].as_array())
            .map_or(0, Vec::len);
        if let Some(request) = request.as_mut() {
            let body = input.body.as_ref().unwrap_or(&Value::Null);
            let owner = if count == 1 { &body["events"][0] } else { body };
            for field in [
                "customer_id",
                "external_customer_id",
                "invoice_id",
                "subscription_id",
                "event_id",
            ] {
                request[field] = json!(
                    input
                        .params
                        .get(field)
                        .map(String::as_str)
                        .or(owner[field].as_str())
                );
            }
            if self.template == "/ingest" {
                request["event_id"] = json!(owner["idempotency_key"].as_str());
                // A duplicate-only batch has no new usage or job to establish
                // ownership in the monitor. Preserve a unanimous reference,
                // without attributing mixed batches to their first row.
                if let Some(rows) = body["events"].as_array()
                    && rows.len() > 1
                    && rows.iter().all(|row| {
                        row["customer_id"] == rows[0]["customer_id"]
                            && row["external_customer_id"] == rows[0]["external_customer_id"]
                    })
                {
                    for field in ["customer_id", "external_customer_id"] {
                        request[field] = json!(rows[0][field].as_str());
                    }
                }
            }
        }
        let search = (self.template == "/events/search")
            .then(|| crate::runtime::live::Search::from_request(input.body.as_ref()?))
            .flatten();
        let prior = std::cell::Cell::new(0);
        let reply = runtime.transaction_observed(
            |state| {
                prior.set(crate::events::sequence(state));
                // A revocation may have committed while an upload was in progress.
                if policy::revoked(state, hash) {
                    return Ok((unauthorized(), false));
                }
                if let Some(target) = parts.extensions.get::<crate::mcp::Target>()
                    && let Some(error) = target.invalid(&input, state)
                {
                    return Ok((error, false));
                }
                if let (Some(key), Some(digest)) = (slot, &digest)
                    && let Some(reply) = policy::replay(state, key, digest)?
                {
                    return Ok((reply, false));
                }
                if let Some(invalid) = self.contract.as_ref().and_then(|c| c.invalid(&mut input)) {
                    return Ok((invalid, false));
                }
                let usage = crate::events::version(state);
                let mut reply = (self.handler)(&input, state)?;
                ensure!(
                    self.contract.as_ref().is_none_or(|c| c.accepts(&reply)),
                    "Response outside contract"
                );
                if !(200..300).contains(&reply.status) {
                    return Ok((reply, false));
                }
                if parts.method != Method::GET
                    && !dry
                    && self.template != crate::costs::GROUPED
                    && !(state.is_queued() && self.template == "/ingest")
                {
                    if state.is_queued() && crate::events::version(state) != usage {
                        state.publish_correction(runtime)?;
                    }
                    crate::ledger::reconcile(state, runtime)?;
                    crate::invoices::reconcile(state, runtime)?;
                }
                if dry {
                    reply = reply.header("orb-dry-run", "true");
                }
                reply.wire()?; // Do not commit if response headers cannot be encoded.
                if let (Some(key), Some(digest)) = (slot, digest) {
                    policy::remember(state, key, digest, &reply)?;
                }
                Ok((reply, !dry && parts.method != Method::GET))
            },
            |reply, state| {
                let mut request = request?;
                request["status"] = json!(reply.status);
                request["replayed"] = json!(reply.headers.contains_key("idempotent-replayed"));
                request["dry_run"] = json!(dry);
                if reply.status == 200
                    && let Some(search) = search
                {
                    search.observe(&mut request, &reply.body);
                }
                // HTTP replay returns the cached reply without checking any
                // ingestion rows. Only an executed batch can report duplicates.
                if self.template == "/ingest" && reply.status == 200 && request["replayed"] != true
                {
                    let added = crate::events::sequence(state).saturating_sub(prior.get());
                    request["accepted"] = json!(added);
                    request["duplicates"] = json!((count as u64).saturating_sub(added));
                }
                if reply.status >= 300 {
                    // A rejected payload has no validated entity identity.
                    request.as_object_mut()?.retain(|k, _| !k.ends_with("_id"));
                } else if reply.status == 201 && !dry {
                    let owner = match self.template.as_str() {
                        "/subscriptions" => Some("subscription_id"),
                        "/invoices" => Some("invoice_id"),
                        "/customers" => Some("customer_id"),
                        _ => None,
                    };
                    if let Some(field) = owner {
                        request[field] = json!(reply.body["id"].as_str());
                    }
                }
                if let Some(slot) = slot {
                    // Used only to derive a generation-local correlation.
                    request["slot"] = json!(slot);
                }
                Some(request)
            },
        )?;
        *observation = None;
        Ok(reply)
    }
}
