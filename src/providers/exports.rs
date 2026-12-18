//! Append-only logical JSONL files. Only committed manifests are visible
//! to a warehouse consumer. Every transfer including failures is retained.
use super::*;
use crate::subscriptions::fixture::{money, number};
use rust_decimal::Decimal;
use std::collections::BTreeSet;

const PREFIX: &str = "providers.export.";
const EDITS: &str = "providers.invoice_edits";
pub type Snapshot = BTreeMap<String, BTreeMap<String, Value>>;

// Neither draft recalculation nor a metadata-only PUT has a timestamp on the
// public invoice. Observe these changes at reconciliation, never at transfer.
pub(super) fn observe_edits(state: &mut State) -> Result<()> {
    let mut edits = json!({});
    for (key, doc) in &state.resources {
        let Some(id) = key.strip_prefix("customer.invoice.") else {
            continue;
        };
        let fields = json!([
            doc["metadata"],
            doc["invoice_date"],
            doc["memo"],
            doc["total"],
            doc["billing_entity_id"],
            doc["invoice_number"]
        ]);
        let digest = crate::fixture::sha256(&serde_json::to_vec(&fields)?);
        let prior = state.resources.get(EDITS).map(|edits| &edits[id]);
        edits[id] = match prior {
            Some(old) if old["digest"] == digest => old.clone(),
            _ => json!({"digest":digest,"at":state.now()}),
        };
    }
    if edits != json!({}) {
        state.resources.insert(EDITS.into(), edits);
    } else {
        state.resources.remove(EDITS);
    }
    Ok(())
}

fn line_tax(line: &Value) -> Result<Decimal> {
    let mut total = Decimal::ZERO;
    for tax in line["tax_amounts"].as_array().into_iter().flatten() {
        total = total
            .checked_add(number(&tax["amount"])?)
            .context("Line tax overflow")?;
    }
    Ok(total)
}

fn metadata(state: &State, doc: &Value, id: &str, sync_at: Option<Instant>) -> Result<Value> {
    let issued = doc["issued_at"].is_string();
    let context = state
        .resources
        .get(&format!("providers.invoice_context.{id}"))
        .unwrap_or(&Value::Null);
    let plan = if issued {
        context["plan_id"].clone()
    } else {
        service::plan_ids(state, doc)?.0
    };
    // HTTP total includes tax. Subtract the recorded, rounded line taxes,
    // preserving invoice-level rounding, discounts and prepaid deductions.
    let mut total = number(&doc["total"])?;
    if issued {
        for line in doc["line_items"].as_array().into_iter().flatten() {
            total = total
                .checked_sub(line_tax(line)?)
                .context("Invoice tax overflow")?;
        }
    }
    let mut updated: Instant = field(doc, "created_at")?.parse()?;
    if let Some(at) = state
        .resources
        .get(EDITS)
        .and_then(|v| v[id]["at"].as_str())
    {
        updated = updated.max(at.parse()?);
    }
    for key in [
        "updated_at",
        "issued_at",
        "voided_at",
        "paid_at",
        "issue_failed_at",
        "sync_failed_at",
        "payment_started_at",
        "payment_failed_at",
    ] {
        if let Some(at) = doc[key].as_str() {
            updated = updated.max(at.parse()?);
        }
    }
    for summary in doc["credit_notes"].as_array().into_iter().flatten() {
        if let Some(note) = state
            .resources
            .get(&format!("terms.credit_note.{}", field(summary, "id")?))
        {
            for key in ["created_at", "voided_at"] {
                if let Some(at) = note[key].as_str() {
                    updated = updated.max(at.parse()?);
                }
            }
        }
    }
    let subscription = &doc["subscription"]["id"];
    Ok(json!({
        "id":id,"invoice_number":doc["invoice_number"],"customer_id":doc["customer"]["id"],
        "created_at":doc["created_at"],"updated_at":sync_at.map_or(updated, |at| updated.max(at)),
        "currency":doc["currency"],"status":doc["status"],"deleted_at":null,
        "billing_entity_id":doc["billing_entity_id"],"billing_entity_version_id":context["billing_entity_version_id"],
        "invoice_type":if subscription.is_string() {"subscription"} else {"one_off"},
        "invoice_date":doc["invoice_date"],"due_date":doc["due_date"],"memo":doc["memo"],
        "subscription_id":subscription,"plan_id":plan,
        "issued_at":doc["issued_at"],"voided_at":doc["voided_at"],"paid_at":doc["paid_at"],
        "total":money(total),"total_with_tax":issued.then_some(&doc["total"]),
        "amount_due":issued.then_some(&doc["amount_due"]),"metadata":doc["metadata"]
    }))
}

// Billed lines are immutable apart from voids. A payment, note or later
// metadata edit must not cause these rows to be rewritten.
fn billed_line(doc: &Value, metadata: &Value, line: &Value, settings: &Value) -> Result<Value> {
    let id = field(line, "id")?;
    let price = &line["price"];
    let currency = price["currency"]
        .as_str()
        .unwrap_or(field(doc, "currency")?);
    let interval = id
        .strip_prefix(field(doc, "id")?)
        .and_then(|s| s.strip_prefix('_'));
    let billing = interval
        .and_then(|key| settings["line_billing"].get(key))
        .unwrap_or(&Value::Null);
    let rate = [
        &price["conversion_rate"],
        &price["conversion_rate_config"]["unit_config"]["unit_amount"],
        &billing["conversion_rate"],
    ]
    .into_iter()
    .find(|rate| !rate.is_null())
    .map_or_else(
        || "1".to_owned(),
        |v| v.as_str().map_or_else(|| v.to_string(), str::to_owned),
    );
    let amount = billing.get("amount").unwrap_or_else(|| {
        // Manual lines have neither conversions nor previous partials.
        // Older recurring snapshots only retained the posted amount.
        if interval.is_none() && !line["adjusted_subtotal"].is_null() {
            &line["adjusted_subtotal"]
        } else {
            &line["amount"]
        }
    });
    let subs = line["sub_line_items"]
        .as_array()
        .filter(|rows| rows.len() <= 500);
    let updated = if doc["voided_at"].is_null() {
        &doc["issued_at"]
    } else {
        &doc["voided_at"]
    };
    Ok(json!({
        "id":id,"created_at":doc["issued_at"],"updated_at":updated,"voided_at":doc["voided_at"],
        "customer_id":metadata["customer_id"],"subscription_id":metadata["subscription_id"],
        "pricing_currency":currency,"invoicing_currency":(doc["currency"] != currency).then_some(&doc["currency"]),
        "item_id":price["item"]["id"],"invoice_id":doc["id"],"invoice_line_item_id":id,
        "price_id":price["id"],"billable_metric_id":price["billable_metric"]["id"],
        "plan_id":metadata["plan_id"],"block_id":settings["block_id"],"invoice_date":doc["invoice_date"],
        "timeframe_start":line["start_date"],"timeframe_end":line["end_date"],
        "quantity":line["quantity"],"subtotal":line["subtotal"],"adjusted_subtotal":line["adjusted_subtotal"],
        "amount":amount,"rounded_amount":line["amount"],"tax_amount":money(line_tax(line)?),
        "credits_applied":line["credits_applied"],"license_allocation_applied":billing["license_allocation_applied"],
        "license_allocation_overage":billing["license_allocation_overage"],
        "conversion_rate":rate,
        "adjustments":line["adjustments"],"sub_line_items":subs,
        "is_partial_invoice":doc["invoice_source"] == "partial",
        "partially_invoiced_amount":line["partially_invoiced_amount"]
    }))
}

fn payment(snapshot: &mut Snapshot, doc: &Value, mut row: Value, applied: &Value) -> Result<()> {
    let id = field(&row, "id")?.to_owned();
    row["invoice_id"] = doc["id"].clone();
    row["customer_id"] = doc["customer"]["id"].clone();
    row["currency"] = doc["currency"].clone();
    row["deleted_at"] = Value::Null;
    row["attempted_at"] = row["created_at"].clone();
    if row["status"] == "success" {
        row["amount_captured"] = row["amount"].clone();
        snapshot
            .entry("payment_application".into())
            .or_default()
            .insert(
                id.clone(),
                json!({
                    "id":id,"invoice_id":doc["id"],"payment_attempt_id":id,
                    "created_at":applied,"updated_at":applied,"deleted_at":null,
                    "payment_received_at":row["settled_at"],"applied_at":applied,
                    "currency":doc["currency"],"amount":row["amount"]
                }),
            );
    } else {
        row["amount_captured"] = Value::Null;
        row["settled_at"] = Value::Null;
    }
    snapshot
        .entry("payment_attempt".into())
        .or_default()
        .insert(id, row);
    Ok(())
}

fn payments(
    state: &State,
    snapshot: &mut Snapshot,
    doc: &Value,
    id: &str,
    charges: &BTreeMap<&str, &Work>,
) -> Result<()> {
    let application = state.resources.get(&format!("payments.application.{id}"));
    // The API is newest first. Only subsequent automatic attempts are retries.
    let mut automatic = false;
    for attempt in doc["payment_attempts"]
        .as_array()
        .into_iter()
        .flatten()
        .rev()
    {
        let attempt_id = field(attempt, "id")?;
        let tx = field(attempt, "payment_provider_id")
            .ok()
            .and_then(|t| state.resources.get(&format!("payments.transaction.{t}")))
            .unwrap_or(&Value::Null);
        let action = if tx["automatic"] == false {
            if attempt["payment_provider"] == "stripe" {
                "stripe_user_payment"
            } else {
                "manual_action"
            }
        } else if automatic {
            "dunning"
        } else {
            automatic = true;
            "auto_collection"
        };
        let success = attempt["succeeded"] == true;
        let app = application.filter(|app| app["payment_attempt_id"] == attempt_id);
        let method = charges
            .get(attempt_id)
            .and_then(|job| job.request["payment_method_type"].as_str())
            .filter(|t| matches!(*t, "card" | "us_bank_account" | "link" | "amazon_pay"));
        let mut row = attempt.clone();
        row["updated_at"] = tx
            .get("completed")
            .unwrap_or(&attempt["created_at"])
            .clone();
        row["provider"] = attempt["payment_provider"].clone();
        row["initiating_action"] = json!(action);
        row["status"] = tx
            .get("status")
            .cloned()
            .unwrap_or_else(|| json!(if success { "success" } else { "failed" }));
        row["settled_at"] = app
            .map_or(&doc["payment_received_at"], |a| &a["received"])
            .clone();
        row["reference_id"] = attempt["payment_provider_id"].clone();
        row["payment_method_type"] = json!(method);
        row["description"] = Value::Null;
        row["error_details"] = tx["error_details"].clone();
        payment(
            snapshot,
            doc,
            row,
            app.map_or(&doc["paid_at"], |a| &a["applied"]),
        )?;
    }
    if let Some(receipt) = sync::manual_receipt(state, doc, id)? {
        let row = json!({"id":receipt.id,"created_at":receipt.applied,"updated_at":receipt.applied,
            "provider":"orb","initiating_action":"manual_action","status":"success",
            "amount":receipt.amount,"reference_id":receipt.reference,"description":receipt.notes,
            "payment_method_type":null,"error_details":null,"settled_at":receipt.received});
        payment(snapshot, doc, row, receipt.applied)?;
    }
    Ok(())
}

pub fn invoices(state: &State) -> Result<Snapshot> {
    let mut snapshot = Snapshot::new();
    let queue = Queue::load(state)?;
    let mut charges = BTreeMap::new();
    let mut syncs = BTreeMap::new();
    for job in queue.jobs.values() {
        match job.kind {
            Kind::Charge => {
                charges.insert(job.resource.as_str(), job);
            }
            Kind::ExternalInvoice => {
                if let Some(last) = job.attempts.last() {
                    syncs.insert(job.resource.as_str(), last.at);
                }
            }
            _ => {}
        }
    }
    for (key, doc) in &state.resources {
        if !key.starts_with("customer.invoice.") {
            continue;
        }
        let id = field(doc, "id")?;
        let header = metadata(state, doc, id, syncs.get(id).copied())?;
        if !doc["issued_at"].is_null() {
            let settings = state
                .resources
                .get(&format!("ledger.purchase.{id}"))
                .or_else(|| state.resources.get(&format!("invoice.settings.{id}")))
                .unwrap_or(&Value::Null);
            for line in doc["line_items"].as_array().into_iter().flatten() {
                let row = billed_line(doc, &header, line, settings)?;
                snapshot
                    .entry("invoice_line_item_billing".into())
                    .or_default()
                    .insert(field(line, "id")?.into(), row);
            }
        }
        snapshot
            .entry("invoice_metadata".into())
            .or_default()
            .insert(id.into(), header);
        payments(state, &mut snapshot, doc, id, &charges)?;
    }
    Ok(snapshot)
}

/// Private OrbInvoice snapshot for the Salesforce fixture. Use current
/// subscription eligibility but keep the plan captured at issuance.
pub fn salesforce_invoices(state: &State) -> Result<Snapshot> {
    let mut snapshot = Snapshot::new();
    let headers = invoices(state)?
        .remove("invoice_metadata")
        .unwrap_or_default();
    for (id, header) in headers {
        let Some(sid) = header["subscription_id"].as_str() else {
            continue;
        };
        if header["issued_at"].is_null()
            || !header["voided_at"].is_null()
            || !crate::subscriptions::load(state, sid)?.is_some_and(|s| s.active(state.now()))
        {
            continue;
        }
        // The CRM schema calls for a Number. Parse the finalized invoice
        // decimal directly, without passing through a binary float.
        let total: serde_json::Number = field(&header, "total_with_tax")?.parse()?;
        let mut row = json!({"total":total});
        for key in [
            "id",
            "created_at",
            "customer_id",
            "currency",
            "deleted_at",
            "due_date",
            "invoice_number",
            "invoice_type",
            "issued_at",
            "memo",
            "paid_at",
            "plan_id",
            "status",
            "subscription_id",
            "updated_at",
            "voided_at",
        ] {
            row[key] = header[key].clone();
        }
        snapshot
            .entry("OrbInvoice".into())
            .or_default()
            .insert(id, row);
    }
    Ok(snapshot)
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Row {
    pub model: String,
    pub version: usize,
    pub updated_at: Instant,
    pub data: Value,
}

#[derive(Serialize, Deserialize)]
pub struct Manifest {
    pub key: String,
    pub parts: Vec<String>,
    pub rows: usize,
}

#[derive(Serialize, Deserialize)]
pub struct Transfer {
    pub id: String,
    pub manifests: BTreeMap<String, Manifest>,
    pub event: String,
    pub properties: Value,
    pub success: bool,
}

#[derive(Serialize, Deserialize)]
pub struct Export {
    destination: String,
    models: BTreeSet<String>,
    previous: Snapshot,
    history: Vec<Row>,
    pub checkpoint: usize,
    pub parts: BTreeMap<String, Vec<Row>>,
    pub transfers: Vec<Transfer>,
}

fn valid_name(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
}

impl Export {
    pub fn open(
        state: &State,
        destination: &str,
        models: &[&str],
        capacity: usize,
    ) -> Result<Self> {
        ensure!(
            valid_name(destination) && !models.is_empty() && models.iter().all(|m| valid_name(m))
        );
        let models: BTreeSet<_> = models.iter().map(|m| m.to_string()).collect();
        if let Some(value) = state.resources.get(&format!("{PREFIX}{destination}")) {
            let result: Self = serde_json::from_value(value.clone())?;
            ensure!(result.models == models, "Resource selection changed");
            return Ok(result);
        }
        ensure!(
            state
                .resources
                .keys()
                .filter(|k| k.starts_with(PREFIX))
                .count()
                < capacity,
            "No export capacity"
        );
        Ok(Self {
            destination: destination.into(),
            models,
            previous: Snapshot::new(),
            history: vec![],
            checkpoint: 0,
            parts: BTreeMap::new(),
            transfers: vec![],
        })
    }

    /// The caller supplies a complete snapshot of the selected models.
    /// A missing previously observed ID is a deletion, even at the same tick.
    fn stage(&mut self, now: Instant, source: &Snapshot) -> Result<()> {
        for model in &self.models {
            let current = source.get(model).cloned().unwrap_or_default();
            let previous = self
                .previous
                .insert(model.clone(), current.clone())
                .unwrap_or_default();
            let ids: BTreeSet<_> = previous.keys().chain(current.keys()).collect();
            for id in ids {
                if previous.get(id) == current.get(id) {
                    continue;
                }
                let data = current
                    .get(id)
                    .cloned()
                    .unwrap_or_else(|| json!({"id":id,"updated_at":now,"deleted_at":now}));
                ensure!(field(&data, "id")? == id, "Inconsistent export key");
                self.history.push(Row {
                    model: model.clone(),
                    version: self.history.len() + 1,
                    updated_at: now,
                    data,
                });
            }
        }
        Ok(())
    }

    /// Lookback and fault injection are in rows. Failures save orphaned
    /// parts and the source journal, never a partial manifest or checkpoint.
    pub fn transfer(
        mut self,
        state: &mut State,
        source: &Snapshot,
        lookback: usize,
        fail_after: Option<usize>,
    ) -> Result<()> {
        let start = state.now();
        self.stage(start, source)?;
        let id = state.allocate("transfer")?;
        let date = start.date_naive();
        let delta = &self.history[self.checkpoint.saturating_sub(lookback)..];
        let count = fail_after.unwrap_or(delta.len()).min(delta.len());
        let success = count == delta.len();
        let mut manifests = BTreeMap::new();
        for model in &self.models {
            let rows: Vec<_> = delta[..count]
                .iter()
                .filter(|row| &row.model == model)
                .cloned()
                .collect();
            let mut parts = vec![];
            for (part, chunk) in rows.chunks(2).enumerate() {
                let path = format!(
                    "exports/{model}/dt={date}/{id}-{part}_{}.jsonl",
                    start.timestamp_micros()
                );
                self.parts.insert(path.clone(), chunk.to_vec());
                parts.push(path);
            }
            if success {
                manifests.insert(
                    model.clone(),
                    Manifest {
                        key: format!("_manifests/{model}/dt={date}/manifest_{id}.json"),
                        parts,
                        rows: rows.len(),
                    },
                );
            }
        }
        let mut properties = json!({"destination_name":self.destination,"resources":self.models,
            "rows_transferred":count,"transfer_started_at":start,"transfer_ended_at":state.now()});
        let name = if success {
            self.checkpoint = self.history.len();
            properties["description"] = json!("Transfer complete");
            "data_exports.transfer_success"
        } else {
            properties["description"] = json!("Synthetic transfer interrupted");
            properties["transfer_blamed_party"] = json!("destination");
            "data_exports.transfer_error"
        };
        let event = crate::webhooks::publish(state, &id, name, json!({"properties":properties}))?;
        self.transfers.push(Transfer {
            id,
            manifests,
            event,
            properties,
            success,
        });
        state.resources.insert(
            format!("{PREFIX}{}", self.destination),
            serde_json::to_value(self)?,
        );
        Ok(())
    }

    pub fn current(&self) -> Result<Snapshot> {
        let mut latest: BTreeMap<(&str, &str), &Row> = BTreeMap::new();
        for transfer in self.transfers.iter().filter(|t| t.success) {
            for (model, manifest) in &transfer.manifests {
                let mut count = 0;
                for part in &manifest.parts {
                    for row in self.parts.get(part).context("Missing manifest part")? {
                        ensure!(&row.model == model);
                        let key = (model.as_str(), field(&row.data, "id")?);
                        if latest.get(&key).is_none_or(|old| {
                            (row.updated_at, row.version) >= (old.updated_at, old.version)
                        }) {
                            latest.insert(key, row);
                        }
                        count += 1;
                    }
                }
                ensure!(manifest.rows == count, "Incomplete manifest");
            }
        }
        let mut view = Snapshot::new();
        for ((model, id), row) in latest {
            if ["deleted_at", "voided_at", "reverted_at"]
                .iter()
                .all(|marker| row.data[marker].is_null())
            {
                view.entry(model.to_owned())
                    .or_default()
                    .insert(id.to_owned(), row.data.clone());
            }
        }
        Ok(view)
    }
}
