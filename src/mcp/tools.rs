//! Infer the allowlist from the verified guide. No arbitrary REST route,
//! header, base URL or credential can be supplied as a tool argument.
use anyhow::{Context, Result, ensure};
use http_body_util::Full;
use hyper::{Request, body::Bytes};
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, utf8_percent_encode};
use serde_json::{Map, Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(super) type Tools = BTreeMap<String, Tool>;

pub(super) struct Tool {
    pub description: Value,
    method: String,
    path: String,
    query: BTreeMap<String, String>,
    body: bool,
    required: bool,
}

pub(super) fn load() -> Result<Tools> {
    let guide = std::fs::read_to_string("sources/llms-full.txt")?;
    let reference = guide
        .split_once("# Orb MCP server\n")
        .and_then(|(_, s)| s.split_once("## Tool reference\n"))
        .and_then(|(_, s)| s.split_once("## Good to know\n"))
        .context("Missing MCP reference")?
        .0;
    let names: BTreeSet<_> = reference.split('`').skip(1).step_by(2).collect();
    ensure!(names.len() == 114);
    let api: Value = serde_json::from_slice(&std::fs::read("sources/orb-openapi.json")?)?;
    let mut tools = Tools::new();
    for (path, methods) in api["paths"].as_object().context("Missing paths")? {
        for (method, op) in methods.as_object().context("Missing methods")? {
            let name = op["operationId"]
                .as_str()
                .context("Missing operation ID")?
                .replace('-', "_");
            if names.contains(name.as_str()) {
                ensure!(!matches!(
                    path.as_str(),
                    "/ingest" | "/events/{event_id}" | "/events/{event_id}/deprecate"
                ));
                let tool = Tool::new(&api, &name, &method.to_uppercase(), path, op)?;
                ensure!(tools.insert(name, tool).is_none());
            }
        }
    }
    ensure!(tools.len() == names.len());
    Ok(tools)
}

// Discovery describes top-level arguments. Nested component constraints and
// discriminated unions remain authoritative in the shared REST validator.
fn hint(api: &Value, schema: &Value) -> Value {
    let mut shape = Map::new();
    let schema = schema["$ref"]
        .as_str()
        .and_then(|r| api.pointer(r.strip_prefix('#')?))
        .unwrap_or(schema);
    for field in [
        "title",
        "type",
        "enum",
        "format",
        "minimum",
        "maximum",
        "minLength",
        "maxLength",
        "minItems",
        "maxItems",
    ] {
        if let Some(value) = schema.get(field) {
            shape.insert(field.into(), value.clone());
        }
    }
    if let Some(items) = schema.get("items") {
        shape.insert("items".into(), hint(api, items));
    }
    if let Some(options) = schema["oneOf"].as_array() {
        shape.insert(
            "anyOf".into(),
            Value::Array(options.iter().map(|v| hint(api, v)).collect()),
        );
    }
    Value::Object(shape)
}

impl Tool {
    fn new(api: &Value, name: &str, method: &str, path: &str, op: &Value) -> Result<Self> {
        let mut properties = Map::new();
        let mut required = vec![];
        let mut query = BTreeMap::new();
        for p in op["parameters"].as_array().into_iter().flatten() {
            let wire = p["name"].as_str().context("Missing name")?;
            let arg = wire
                .replace("[]", "_array")
                .replace('[', "_")
                .replace(']', "");
            if p["in"] == "query" {
                query.insert(arg.clone(), wire.to_owned());
            } else {
                ensure!(p["in"] == "path");
            }
            if p["required"] == true {
                required.push(json!(arg));
            }
            ensure!(properties.insert(arg, hint(api, &p["schema"])).is_none());
        }
        if method == "POST" {
            properties.insert(
                "idempotency_key".into(),
                json!({"type":"string","minLength":1,"maxLength":64}),
            );
        }
        let body = op.get("requestBody");
        let body_required = op["requestBody"]["required"] == true;
        if let Some(body) = body {
            let resolve = |schema: &Value| -> Result<&Value> {
                let ptr = schema["$ref"]
                    .as_str()
                    .and_then(|r| r.strip_prefix('#'))
                    .context("Missing component")?;
                api.pointer(ptr).context("Unknown component")
            };
            let root = resolve(&body["content"]["application/json"]["schema"])?;
            let variants = match root["oneOf"].as_array() {
                Some(options) => options.iter().map(resolve).collect::<Result<Vec<_>>>()?,
                None => vec![root],
            };
            let mut fields = Map::new();
            for variant in variants {
                for (field, schema) in variant["properties"]
                    .as_object()
                    .context("Expected body object")?
                {
                    ensure!(!properties.contains_key(field));
                    let shape = hint(api, schema);
                    let entry = fields.entry(field).or_insert_with(|| shape.clone());
                    if *entry != shape {
                        *entry = json!({});
                    }
                }
            }
            properties.extend(fields);
            if body_required {
                required.extend(root["required"].as_array().into_iter().flatten().cloned());
            }
        }
        let description = json!({
            "name":name, "description":format!("Inferred from {method} /v1{path}"),
            "inputSchema":{"type":"object","properties":properties,"required":required,"additionalProperties":false}
        });
        Ok(Self {
            description,
            method: method.into(),
            path: path.into(),
            query,
            body: body.is_some(),
            required: body_required,
        })
    }

    pub(super) fn request(&self, mut args: Map<String, Value>) -> Result<Request<Full<Bytes>>> {
        let schema = &self.description["inputSchema"]["properties"];
        ensure!(args.keys().all(|arg| schema.get(arg).is_some()));
        let mut uri = String::from("/v1");
        for part in self.path.split('/').skip(1) {
            uri.push('/');
            if let Some(key) = part.strip_prefix('{').and_then(|p| p.strip_suffix('}')) {
                let value = args.remove(key).context("Missing path argument")?;
                let text = value
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .context("Invalid path")?;
                uri.push_str(&encode(text));
            } else {
                uri.push_str(part);
            }
        }
        let mut sep = '?';
        for (arg, wire) in &self.query {
            let Some(value) = args.remove(arg) else {
                continue;
            };
            if value.is_null() {
                continue;
            }
            // Keep the singular and [] forms distinct when both are declared.
            let (wire, values) = match &value {
                Value::Array(v) => {
                    let wire = if wire.ends_with("[]") {
                        wire
                    } else {
                        self.query
                            .get(&format!("{arg}_array"))
                            .context("Unexpected array")?
                    };
                    ensure!(!v.is_empty());
                    (wire, v.as_slice())
                }
                _ => {
                    ensure!(!wire.ends_with("[]"));
                    (wire, std::slice::from_ref(&value))
                }
            };
            for v in values {
                ensure!(v.is_string() || v.is_boolean() || v.is_number());
                let text = v
                    .as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string());
                uri.push(sep);
                sep = '&';
                uri.push_str(&format!("{}={}", encode(wire), encode(&text)));
            }
        }
        let mut builder = Request::builder()
            .method(self.method.as_str())
            .uri(uri)
            .extension(super::Target(self.path.clone()));
        if self.method == "POST"
            && let Some(v) = args.remove("idempotency_key")
        {
            let key = v.as_str().context("Invalid idempotency key")?;
            ensure!(key.trim() == key && key.is_ascii());
            builder = builder.header("idempotency-key", key);
        }
        let bytes = if self.body && (self.required || !args.is_empty()) {
            builder = builder.header("content-type", "application/json");
            Bytes::from(serde_json::to_vec(&args)?)
        } else {
            ensure!(args.is_empty());
            Bytes::new()
        };
        Ok(builder.body(Full::new(bytes))?)
    }
}

fn encode(text: &str) -> String {
    const ESCAPE: &AsciiSet = &NON_ALPHANUMERIC
        .remove(b'-')
        .remove(b'.')
        .remove(b'_')
        .remove(b'~');
    utf8_percent_encode(text, ESCAPE).to_string()
}
