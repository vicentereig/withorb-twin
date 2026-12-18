use crate::runtime::State;
use anyhow::{Context, Result, ensure};
use chrono::SecondsFormat;
use jsonschema::Validator;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::OnceLock,
};

pub(super) struct Catalog {
    pub types: BTreeSet<String>,
    paired: BTreeSet<String>,
    fields: BTreeMap<String, BTreeSet<String>>,
    validator: Validator,
}

pub(super) fn catalog() -> Result<&'static Catalog> {
    static CATALOG: OnceLock<Catalog> = OnceLock::new();
    if let Some(catalog) = CATALOG.get() {
        return Ok(catalog);
    }
    let mut api: Value = serde_json::from_slice(&std::fs::read("sources/orb-openapi.json")?)?;
    let mut root = json!({"properties":{}, "additionalProperties":false});
    let mut types = BTreeSet::new();
    let mut paired = BTreeSet::new();
    for (name, hook) in api["webhooks"].as_object().context("Webhook inventory")? {
        root["properties"][name] =
            hook["post"]["requestBody"]["content"]["application/json"]["schema"].clone();
        if let Some(wire) = name.strip_suffix(".standard") {
            paired.insert(wire.to_string());
        } else {
            types.insert(name.clone());
        }
    }
    ensure!(paired.is_subset(&types));
    let mut fields = BTreeMap::new();
    for name in [
        "InvoiceSummary",
        "SubscriptionSummary",
        "CustomerMinified",
        "PlanMinified",
    ] {
        let keys = api["components"]["schemas"][name]["properties"]
            .as_object()
            .context("Missing summary schema")?
            .keys()
            .cloned()
            .collect();
        fields.insert(name.to_owned(), keys);
    }
    // Match HTTP validation. The empty deprecated schema also matches null,
    // making the pinned nullable oneOf ambiguous on invoices without discounts.
    api["components"]["schemas"]["DEPRECATED_InvoiceLevelDiscount"]["type"] = json!("object");
    root["components"] = api["components"].take();
    let validator = jsonschema::options()
        .should_validate_formats(true)
        .build(&root)?;
    let _ = CATALOG.set(Catalog {
        types,
        paired,
        fields,
        validator,
    });
    Ok(CATALOG.get().unwrap())
}

impl Catalog {
    fn project(&self, value: &mut Value, schema: &str) {
        if let Some(object) = value.as_object_mut() {
            object.retain(|name, _| self.fields[schema].contains(name));
        }
    }

    fn standard(&self, wire: &str, body: &mut Value) {
        if !self.paired.contains(wire) {
            return;
        }
        if wire.starts_with("subscription.") {
            let resource = &mut body["subscription"];
            self.project(resource, "SubscriptionSummary");
            self.project(&mut resource["customer"], "CustomerMinified");
            self.project(&mut resource["plan"], "PlanMinified");
        } else {
            // Sales-order sync messages also carry an invoice.
            self.project(&mut body["invoice"], "InvoiceSummary");
        }
    }
}

/// Publish once in the business transaction. Supply event-specific fields,
/// including properties and the expanded resource, without envelope fields.
pub fn publish(state: &mut State, correlation: &str, wire: &str, fields: Value) -> Result<String> {
    enqueue(state, correlation, wire, fields, json!({}))
}

impl State {
    // Inline snapshots predate queued outbox metadata. Only read the frozen,
    // validated rendering. Ignore custom fixture names and arbitrary properties.
    pub(crate) fn signed_metadata(&self, id: &str, bodies: &Value) -> Option<(Value, Value)> {
        let fields: Value = serde_json::from_str(bodies["expanded"].as_str()?).ok()?;
        let wire = fields["type"].as_str()?;
        if fields["id"] != id
            || fields["payload_style"] != "expanded"
            || !catalog().ok()?.types.contains(wire)
        {
            return None;
        }
        let resource = match wire.split_once('.')?.0 {
            "customer" => &fields["customer"]["id"],
            "invoice" | "sales_order" => &fields["invoice"]["customer"]["id"],
            "subscription" => &fields["subscription"]["customer"]["id"],
            "backfill" => &fields["backfill"]["customer_id"],
            _ => &Value::Null,
        };
        let owner = resource
            .as_str()
            .filter(|id| crate::customers::resolve(self, Some(id), None).is_some());
        Some((json!(wire), json!(owner)))
    }
}

/// Preserve the original domain intent. Registered destinations share its
/// outbox slot and event ID, with each rendering frozen at commit.
pub(crate) fn publish_intent(
    state: &mut State,
    correlation: &str,
    payload: &Value,
) -> Result<Option<String>> {
    let Some(wire) = payload["type"].as_str() else {
        return Ok(None);
    };
    if wire == "invoice.issued" && state.webhooks.selected("invoice.issued_summary") {
        publish(
            state,
            correlation,
            "invoice.issued_summary",
            json!({"properties":payload["properties"],"invoice":payload["invoice"]}),
        )?;
    }
    if !state.webhooks.selected(wire) {
        return Ok(None);
    }
    let mut fields = payload.clone();
    fields.as_object_mut().context("event")?.remove("type");
    enqueue(state, correlation, wire, fields, payload.clone()).map(Some)
}
fn enqueue(
    state: &mut State,
    correlation: &str,
    wire: &str,
    mut fields: Value,
    mut bodies: Value,
) -> Result<String> {
    let catalog = catalog()?;
    let extra = state.webhooks.extra.contains(wire);
    ensure!(
        extra || catalog.types.contains(wire),
        "Unknown webhook type"
    );
    ensure!(fields["properties"].is_object());
    for name in ["id", "type", "created_at", "payload_style"] {
        ensure!(fields.get(name).is_none());
    }
    if wire == "invoice.issued_summary" {
        catalog.project(&mut fields["invoice"], "InvoiceSummary");
    }
    let id = state.allocate("evt")?;
    fields["type"] = json!(wire);
    fields["id"] = json!(id);
    fields["created_at"] = json!(state.now().to_rfc3339_opts(SecondsFormat::Secs, true));
    for style in ["expanded", "standard"] {
        let mut key = wire.to_string();
        fields["payload_style"] = json!(style);
        if style == "standard" && catalog.paired.contains(wire) {
            catalog.standard(wire, &mut fields);
            key.push_str(".standard");
        }
        if !extra {
            ensure!(
                catalog.validator.is_valid(&json!({key:fields})),
                "Invalid webhook payload"
            );
        }
        bodies[style] = Value::String(serde_json::to_string(&fields)?);
    }
    let targets = state
        .webhooks
        .endpoints
        .values()
        .map(|endpoint| &endpoint.public)
        .filter(|e| e.enabled && e.enabled_event_types.iter().any(|name| name == wire))
        .map(|e| (e.id.clone(), e.payload_style.clone()))
        .collect();
    // Freeze only catalog types and verified local IDs for queued inspection.
    // Fixture event names and identifiers in arbitrary properties are untrusted.
    let event_type = (state.is_queued() && !extra).then_some(wire);
    let customer_id = event_type.and_then(|_| {
        [
            "/customer/id",
            "/invoice/customer/id",
            "/subscription/customer/id",
            "/backfill/customer_id",
        ]
        .into_iter()
        .find_map(|path| fields.pointer(path)?.as_str())
        .filter(|id| crate::customers::resolve(state, Some(id), None).is_some())
    });
    state.queue_webhooks(&id, correlation, bodies, targets, event_type, customer_id)?;
    Ok(id)
}
