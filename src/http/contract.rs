//! Compile the shared operation inventory once. All references resolve within the verified
//! OpenAPI snapshot, with no network or file resolver in the validator.
use super::{Input, Reply, validation};
use anyhow::{Context, Result};
use jsonschema::Validator;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;

pub(super) struct Contract {
    pub id: String,
    parameters: Vec<Value>,
    required: bool,
    responses: Vec<u16>,
    validators: Arc<Validator>,
}

pub(super) fn compile(mut api: Value) -> Result<BTreeMap<(String, String), Contract>> {
    // All operations share one component graph, including the error variants.
    // The documented HTTP status and error guide override the contradictory enum.
    api["components"]["schemas"]["FeatureNotAvailableError"]["properties"]["status"]["enum"] =
        json!([404]);
    let schemas = &mut api["components"]["schemas"];
    // The deprecated invoice discount reference is an empty schema in the
    // snapshot. Restrict its non-null branch so null matches only once.
    schemas["DEPRECATED_InvoiceLevelDiscount"]["type"] = json!("object");
    // Both usage branches accept [] and ungrouped records allow extra
    // properties. Disambiguate oneOf without weakening field validation.
    schemas["UngroupedSubscriptionUsageRecord"]["not"] = json!({"required":["metric_group"]});
    schemas["GroupedSubscriptionUsage"]["properties"]["data"]["minItems"] = json!(1);
    // Both subscription actions document customer-local input when the
    // offset is omitted. Keep every other date-time format check intact.
    for (schema, field) in [
        ("SubscriptionPlanChange", "change_date"),
        ("CancelSubscriptionParams", "cancellation_date"),
    ] {
        let alternatives = schemas[schema]["properties"][field]["oneOf"]
            .as_array_mut()
            .context("Missing subscription date union")?;
        alternatives.push(json!({"type":"string","format":"date"}));
        alternatives.push(
            json!({"type":"string","pattern":r"^\d{4}-\d{2}-\d{2}T\d{2}:\d{2}:\d{2}(\.\d{1,9})?$"}),
        );
    }
    // IngestEvent allows {}. Only the search result must round-trip it.
    let mut event = schemas["Event"].clone();
    event["properties"]["properties"]["minProperties"] = json!(0);
    schemas["Events"]["properties"]["data"]["items"] = event;
    // The pinned response options guide explicitly permits a null price.
    let price = &mut schemas["PerPriceCost"]["properties"]["price"];
    *price = json!({"oneOf":[price.take(),{"type":"null"}]});
    // Private preview described in the usage dashboard, absent from OpenAPI.
    api["paths"][crate::costs::GROUPED]["post"] = crate::costs::preview_contract();
    let mut root = json!({"properties":{},"additionalProperties":false});
    root["components"] = api["components"].take();
    let mut operations = vec![];
    for (path, methods) in api["paths"].as_object().context("Missing paths")? {
        for (method, op) in methods.as_object().context("Missing methods")? {
            let id = op["operationId"].as_str().context("Missing operation ID")?;
            let parameters = op["parameters"].as_array().cloned().unwrap_or_default();
            let properties = &mut root["properties"];
            for (i, p) in parameters.iter().enumerate() {
                properties[format!("{id}-p{i}")] = p["schema"].clone();
            }
            if let Some(body) = op.get("requestBody") {
                properties[format!("{id}-body")] =
                    body["content"]["application/json"]["schema"].clone();
            }
            let mut responses = vec![];
            for (code, response) in op["responses"].as_object().context("Missing responses")? {
                let code = code.parse::<u16>()?;
                responses.push(code);
                if code != 204 {
                    properties[format!("{id}-{code}")] =
                        response["content"]["application/json"]["schema"].clone();
                }
            }
            operations.push((
                (method.to_uppercase(), path.clone()),
                id.to_owned(),
                parameters,
                responses,
                op["requestBody"]["required"] == true,
            ));
        }
    }
    let validators = Arc::new(
        jsonschema::options()
            .should_validate_formats(true)
            .build(&root)?,
    );
    Ok(operations
        .into_iter()
        .map(|(key, id, parameters, responses, required)| {
            (
                key,
                Contract {
                    id,
                    parameters,
                    responses,
                    required,
                    validators: validators.clone(),
                },
            )
        })
        .collect())
}

impl Contract {
    pub fn invalid(&self, input: &mut Input) -> Option<Reply> {
        for (i, p) in self.parameters.iter().enumerate() {
            let name = p["name"].as_str().unwrap();
            let values = if p["in"] == "path" {
                input.params.get(name).map(std::slice::from_ref)
            } else {
                input.query.get(name).map(Vec::as_slice)
            };
            let Some(values) = values else {
                if p["required"] == true {
                    return Some(validation(name));
                }
                continue;
            };
            let schema = &p["schema"];
            let kind = schema["type"]
                .as_str()
                .or_else(|| schema["oneOf"][0]["type"].as_str());
            let value = match (kind, values) {
                (Some("array"), _) => json!(values),
                (Some("integer"), [v]) => json!(v.parse::<i64>().ok()),
                (Some("boolean"), [v]) => match v.parse::<bool>() {
                    Ok(value) => json!(value),
                    Err(_) => return Some(validation(name)),
                },
                (_, [v]) => json!(v),
                _ => return Some(validation(name)),
            };
            if !self
                .validators
                .is_valid(&json!({format!("{}-p{i}",self.id):value}))
            {
                return Some(validation(name));
            }
        }
        let Some(body) = &input.body else {
            return self.required.then(|| validation("body"));
        };
        if self.id == "bulk-set-license-state" {
            let request = json!({format!("{}-body",self.id):body});
            for error in self.validators.iter_errors(&request) {
                let path = error.instance_path().to_string();
                let Some(index) = path
                    .strip_prefix("/bulk-set-license-state-body/operations/")
                    .and_then(|s| s.split('/').next()?.parse::<usize>().ok())
                else {
                    return Some(validation("body"));
                };
                input.invalid_operations.insert(index);
            }
            return None;
        }
        self.invalid_body(body)
    }

    pub(super) fn invalid_body(&self, body: &Value) -> Option<Reply> {
        let request = json!({format!("{}-body",self.id):body});
        if self.id == "ingest" {
            let errors = self
                .validators
                .iter_errors(&request)
                .map(|error| error.instance_path().to_string());
            return crate::events::schema_errors(body, errors);
        }
        self.validators.validate(&request).err().map(|e| {
            let path = e.instance_path().to_string();
            let field = path.split('/').nth(2).unwrap_or("");
            if !field.is_empty()
                && field
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'_')
            {
                validation(&format!("body.{field}"))
            } else {
                validation("body")
            }
        })
    }

    pub fn accepts(&self, reply: &Reply) -> bool {
        if !self.responses.contains(&reply.status) {
            return false;
        }
        if reply.status == 204 {
            return reply.body.is_null();
        }
        // The deletion guide specifies a tombstone missing from the snapshot.
        if matches!(
            self.id.as_str(),
            "fetch-customer" | "fetch-customer-external-id"
        ) && reply.status == 200
            && reply.body["deleted"] == true
        {
            return reply.body["id"].is_string() && reply.body.as_object().unwrap().len() == 2;
        }
        self.validators
            .is_valid(&json!({format!("{}-{}",self.id,reply.status):reply.body}))
    }
}

pub(crate) fn decode(s: &str, form: bool) -> Option<String> {
    for (i, _) in s.match_indices('%') {
        if !s
            .as_bytes()
            .get(i + 1..i + 3)?
            .iter()
            .all(u8::is_ascii_hexdigit)
        {
            return None;
        }
    }
    let raw = if form {
        s.replace('+', " ")
    } else {
        s.to_owned()
    };
    Some(
        percent_encoding::percent_decode_str(&raw)
            .decode_utf8()
            .ok()?
            .into_owned(),
    )
}

pub(super) fn query(raw: Option<&str>) -> Option<BTreeMap<String, Vec<String>>> {
    let mut result = BTreeMap::<String, Vec<String>>::new();
    for pair in raw.unwrap_or_default().split('&').filter(|p| !p.is_empty()) {
        let (key, value) = pair.split_once('=').unwrap_or((pair, ""));
        result
            .entry(decode(key, true)?)
            .or_default()
            .push(decode(value, true)?);
    }
    Some(result)
}

pub(super) fn parameters(template: &str, path: &str) -> Option<BTreeMap<String, String>> {
    let mut params = BTreeMap::new();
    for (t, p) in template.split('/').zip(path.split('/')) {
        if let Some(name) = t.strip_prefix('{').and_then(|v| v.strip_suffix('}')) {
            params.insert(name.into(), decode(p, false)?);
        }
    }
    Some(params)
}
