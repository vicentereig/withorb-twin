//! Management operations and private, scope-local webhook state.
mod payload;
mod transport;

pub use payload::publish;
pub(crate) use payload::publish_intent;
pub(crate) use transport::Receivers;
pub use transport::verify;

use crate::{
    http::{self, Input, Reply, Routes},
    runtime::{Instant, State},
};
use anyhow::{Result, ensure};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use chrono::TimeDelta;
use hyper::{Method, Uri};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

#[derive(Default, Deserialize, Serialize)]
pub(crate) struct Registry {
    endpoints: BTreeMap<String, Endpoint>,
    extra: BTreeSet<String>,
}

#[derive(Deserialize, Serialize)]
struct Endpoint {
    public: Details,
    secret: String,
    samples: VecDeque<(Instant, bool)>,
    minimum_attempts: usize,
}

#[derive(Clone, Deserialize, Serialize)]
struct Details {
    id: String,
    created_at: Instant,
    url: String,
    enabled: bool,
    enabled_event_types: Vec<String>,
    payload_style: String,
}

impl Registry {
    pub(crate) fn selected(&self, wire: &str) -> bool {
        self.endpoints.values().any(|e| {
            e.public.enabled && e.public.enabled_event_types.iter().any(|name| name == wire)
        })
    }
    pub(crate) fn add_type(&mut self, name: String) -> Result<Value> {
        ensure!(name.starts_with("fixture.") && name.len() > 8 && name.len() <= 128);
        ensure!(
            name.bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
        );
        ensure!(self.extra.insert(name));
        Ok(json!({"added":true}))
    }

    pub(crate) fn target(&self, id: &str) -> Option<(&str, &str)> {
        let endpoint = self.endpoints.get(id)?;
        endpoint
            .public
            .enabled
            .then_some((&endpoint.public.url, &endpoint.secret))
    }

    // Local policy: per-attempt sliding window (now - 7d, now], including
    // all non-5xx outcomes in the denominator. A re-enable starts a new sample.
    pub(crate) fn record(&mut self, id: &str, now: Instant, status: Option<u16>) -> bool {
        let Some(endpoint) = self.endpoints.get_mut(id) else {
            return false;
        };
        let samples = &mut endpoint.samples;
        while samples
            .front()
            .is_some_and(|(t, _)| now - *t >= TimeDelta::days(7))
        {
            samples.pop_front();
        }
        samples.push_back((now, matches!(status, Some(500..=599))));
        if samples.len() >= endpoint.minimum_attempts
            && samples.iter().filter(|(_, bad)| *bad).count() * 100 > samples.len() * 99
        {
            endpoint.public.enabled = false;
            return true;
        }
        false
    }
}

pub fn register(routes: &mut Routes) -> Result<()> {
    const BASE: &str = "/webhook_endpoints";
    const ONE: &str = "/webhook_endpoints/{webhook_endpoint_id}";
    routes.add(Method::GET, BASE, |input, state| {
        input.page(state.webhooks.endpoints.values().map(|e| json!(e.public)))
    })?;
    routes.add(Method::POST, BASE, save)?;
    routes.add(Method::PUT, ONE, save)?;
    routes.add(Method::GET, ONE, manage)?;
    routes.add(Method::DELETE, ONE, manage)?;
    routes.add(Method::POST, &format!("{ONE}/enable"), manage)?;
    routes.add(Method::POST, &format!("{ONE}/disable"), manage)
}

fn missing() -> Reply {
    http::problem(404, "resource-not-found", "Unknown webhook endpoint")
}

fn manage(input: &Input, state: &mut State) -> Result<Reply> {
    let id = &input.params["webhook_endpoint_id"];
    let Some(endpoint) = state.webhooks.endpoints.get_mut(id) else {
        return Ok(missing());
    };
    match input.operation {
        "delete-webhook-endpoint" => {
            state.webhooks.endpoints.remove(id);
            state.cancel_webhooks(id);
            Ok(http::json(204, Value::Null))
        }
        "disable-webhook-endpoint" => {
            endpoint.public.enabled = false;
            let response = json!(endpoint.public);
            state.cancel_webhooks(id);
            Ok(http::json(200, response))
        }
        _ => {
            if input.operation == "enable-webhook-endpoint" && !endpoint.public.enabled {
                endpoint.samples.clear();
                endpoint.public.enabled = true;
            }
            Ok(http::json(200, json!(endpoint.public)))
        }
    }
}

// URLs are opaque logical destinations. No host lookup or outbound connect.
pub(crate) fn valid_url(url: &str) -> bool {
    let Ok(uri) = url.parse::<Uri>() else {
        return false;
    };
    uri.scheme_str() == Some("https")
        && !url.contains(['#', '\\'])
        && uri.authority().is_some_and(|a| {
            !a.host().is_empty()
                && !a.as_str().contains('@')
                && (a.as_str() == a.host() || a.port_u16().is_some_and(|p| p > 0))
        })
}

fn save(input: &Input, state: &mut State) -> Result<Reply> {
    let body = input.body.as_ref().unwrap();
    let existing = match input.params.get("webhook_endpoint_id") {
        Some(id) => match state.webhooks.endpoints.get(id) {
            Some(e) => Some(&e.public),
            None => return Ok(missing()),
        },
        None => None,
    };
    let url = match body.get("url") {
        Some(Value::String(url)) if valid_url(url) => url.clone(),
        None if existing.is_some() => existing.unwrap().url.clone(),
        _ => return Ok(http::validation("body.url")),
    };
    let settings = input.providers.get("webhooks").unwrap_or(&Value::Null);
    let default = settings["default_style"].as_str().unwrap_or("standard");
    ensure!(matches!(default, "standard" | "expanded"));
    let style = match body.get("payload_style") {
        None => existing.map_or(default, |e| e.payload_style.as_str()),
        Some(value) => value.as_str().unwrap_or(default),
    }
    .to_owned();
    let mut catalog = payload::catalog()?.types.clone();
    catalog.extend(state.webhooks.extra.iter().cloned());
    let selection = match body.get("enabled_event_types") {
        None if existing.is_some() => existing.unwrap().enabled_event_types.clone(),
        Some(Value::Array(types)) => {
            let mut seen = BTreeSet::new();
            let mut selected = Vec::new();
            for entry in types {
                let name = entry.as_str().unwrap();
                if !catalog.contains(name) || !seen.insert(name) {
                    return Ok(http::validation("body.enabled_event_types"));
                }
                selected.push(name.to_owned());
            }
            selected
        }
        _ => catalog.into_iter().collect(),
    };
    if let Some(id) = input.params.get("webhook_endpoint_id") {
        let details = &mut state.webhooks.endpoints.get_mut(id).unwrap().public;
        details.url = url;
        details.payload_style = style;
        details.enabled_event_types = selection;
        return Ok(http::json(200, json!(details)));
    }
    if state.webhooks.endpoints.len() >= 20 {
        return Ok(http::problem(
            400,
            "constraint-violation",
            "Webhook endpoint limit reached",
        ));
    }
    let id = state.allocate("we")?;
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| anyhow::anyhow!("Secret generation failed"))?;
    let secret = URL_SAFE_NO_PAD.encode(bytes);
    let public = Details {
        id: id.clone(),
        created_at: state.now(),
        url,
        enabled: true,
        enabled_event_types: selection,
        payload_style: style,
    };
    let mut created = json!(public);
    created["secret"] = json!(secret);
    let minimum_attempts = settings["minimum_attempts"].as_u64().unwrap_or(100).max(1) as usize;
    state.webhooks.endpoints.insert(
        id,
        Endpoint {
            public,
            secret,
            minimum_attempts,
            samples: VecDeque::new(),
        },
    );
    Ok(http::json(201, created))
}
