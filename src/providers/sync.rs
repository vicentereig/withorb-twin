//! One-way invoicing and accounting replication have independent keys.
use super::*;
use rust_decimal::Decimal;

#[derive(Clone, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Connection {
    pub products: BTreeMap<String, String>,
    pub banks: BTreeMap<String, String>,
    pub subsidiary: Option<String>,
    pub create_customers: bool,
    pub metadata_fields: BTreeMap<String, String>,
    pub minimum_issue: Option<Instant>,
    pub minimum_total: Option<Decimal>,
    pub skip_zero: bool,
    pub skip_zero_lines: bool,
}

fn amount(row: &Value, key: &str) -> Result<Decimal> {
    Ok(Decimal::from_str_exact(field(row, key)?)?)
}

fn lines(
    doc: &Value,
    provider: &str,
    connection: &Connection,
    accounting: bool,
) -> Result<Vec<Value>> {
    let mut result = vec![];
    for line in doc["line_items"]
        .as_array()
        .context("Invoice lines required")?
    {
        if accounting
            && (provider == "netsuite" || connection.skip_zero_lines)
            && amount(line, "amount")?.is_zero()
        {
            continue;
        }
        let product = line["price"]["item"]["id"]
            .as_str()
            .and_then(|id| connection.products.get(id))
            .filter(|s| !s.is_empty());
        ensure!(
            accounting || provider == "bill.com" || product.is_some(),
            "Missing product mapping"
        );
        let mut row = json!({"id":line["id"],"item_id":line["price"]["item"]["id"],"product":product,"name":line["name"],
            "quantity":line["quantity"],"amount":line["amount"],"subtotal":line["subtotal"],
            "start_date":line["start_date"],"end_date":line["end_date"],
            "adjustments":line["adjustments"],"unit_amount":line["price"]["unit_config"]["unit_amount"]});
        if accounting {
            row["tax_amounts"] = line["tax_amounts"].clone();
        }
        result.push(row);
    }
    Ok(result)
}

/// Decide ownership before tax, collection and email. A zero external bill
/// still suppresses local actions, but never produces an export.
#[derive(Debug)]
pub enum Routing {
    Local,
    External(Option<Box<Work>>),
}

pub fn external(customer: &Value) -> bool {
    matches!(
        customer["payment_provider"].as_str(),
        Some("stripe_invoice" | "quickbooks" | "netsuite" | "bill.com")
    )
}

/// Preflight mappings on the calculated draft, then call again with the
/// frozen issued document to enqueue the request in its transaction.
pub fn route(
    doc: &Value,
    customer: &Value,
    settings: &Value,
    connection: &Connection,
) -> Result<Routing> {
    ensure!(doc["customer"]["id"] == field(customer, "id")?);
    if !external(customer) {
        return Ok(Routing::Local);
    }
    let provider = field(customer, "payment_provider")?;
    let total = amount(doc, "total")?;
    ensure!(!total.is_sign_negative(), "Negative invoice");
    if total.is_zero() {
        return Ok(Routing::External(None));
    }
    let mut payload = json!({"customer":field(customer,"payment_provider_id")?,
        "invoice_number":field(doc,"invoice_number")?,"currency":doc["currency"],
        "total":doc["total"],"invoice_date":doc["invoice_date"],"due_date":doc["due_date"],
        "lines":lines(doc,provider,connection,false)?});
    if provider == "stripe_invoice" {
        let custom = !settings["due_date"].is_null();
        let immediate = !custom && settings["net_terms"].as_u64().unwrap_or_default() == 0;
        if custom
            && field(settings, "due_date")?.parse::<Instant>()?
                < field(doc, "created_at")?.parse::<Instant>()?
        {
            payload["due_date"] = Value::Null;
        }
        payload["auto_advance"] = json!(true);
        payload["collection_behavior"] = json!(if immediate {
            "charge_automatically"
        } else {
            "send_invoice"
        });
        payload["metadata"] = json!({"payment_source":"orb","orb_invoice_id":doc["id"],
            "orb_customer_id":customer["id"],"orb_subscription_id":doc["subscription"]["id"].as_str().unwrap_or(""),
            "orb_external_plan_id":settings["external_plan_id"].as_str().unwrap_or(""),
            "orb_external_customer_id":customer["external_customer_id"].as_str().unwrap_or("")});
    }
    if doc["status"] == "draft" {
        return Ok(Routing::External(None));
    }
    ensure!(doc["status"] == "issued", "Expected an issued invoice");
    receivable(doc, &mut payload)?;
    Ok(Routing::External(Some(Box::new(Work::new(
        Kind::ExternalInvoice,
        provider,
        doc,
        field(doc, "issued_at")?,
        field(doc, "invoice_number")?,
        payload,
    )?))))
}

// Payments has already reapplied the invoice's cash after any adjustment.
// Never read the current customer balance or reprice the frozen lines here.
pub(super) fn receivable(doc: &Value, request: &mut Value) -> Result<()> {
    let mut notes = Decimal::ZERO;
    for note in doc["credit_notes"].as_array().into_iter().flatten() {
        if note["type"] == "adjustment" && note["voided_at"].is_null() {
            notes = notes
                .checked_sub(amount(note, "total")?)
                .context("Credit note adjustment")?;
        }
    }
    let net = amount(request, "total")?
        .checked_add(notes)
        .context("Adjusted invoice")?;
    let balance = amount(doc, "amount_due")?
        .checked_sub(net)
        .context("Balance adjustment")?;
    request["amount_due"] = doc["amount_due"].clone();
    request["balance_adjustment"] = json!(format!("{balance:.2}"));
    request["credit_note_adjustment"] = json!(format!("{notes:.2}"));
    Ok(())
}

/// Sweep one finalized invoice. Unmapped customers can be created exactly
/// once per provider. The invoice cannot run ahead of customer creation.
pub fn replicate(
    queue: &mut Queue,
    state: &mut State,
    provider: &str,
    cfg: &Connection,
    customer: &Value,
    doc: &Value,
) -> Result<Option<String>> {
    ensure!(matches!(provider, "netsuite" | "quickbooks"));
    let customer_id = field(customer, "id")?;
    ensure!(doc["customer"]["id"] == customer_id);
    let config = &customer["accounting_sync_configuration"];
    if config["excluded"] == true
        || !matches!(doc["status"].as_str(), Some("issued" | "synced" | "paid"))
    {
        return Ok(None);
    }
    let total = amount(doc, "total")?;
    let issued = field(doc, "issued_at")?;
    if (total.is_zero() && (provider == "netsuite" || cfg.skip_zero))
        || cfg.minimum_total.is_some_and(|minimum| total < minimum)
        || issued.parse::<Instant>()? < cfg.minimum_issue.unwrap_or(Instant::MIN_UTC)
    {
        return Ok(None);
    }
    let mapped = config["accounting_providers"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|row| row["provider_type"] == provider)
        .and_then(|row| row["external_provider_id"].as_str())
        .filter(|s| !s.is_empty());
    let existing = queue.jobs.values().find(|job| {
        job.kind == Kind::Customer && job.destination == provider && job.resource == customer_id
    });
    if mapped.is_none() && existing.is_none() && !cfg.create_customers {
        return Ok(None);
    }
    let mut job = Work::new(
        Kind::Invoice,
        provider,
        doc,
        issued,
        field(doc, "invoice_number")?,
        json!({"customer_id":customer_id,"provider_customer_id":mapped,"invoice_number":doc["invoice_number"],
            "subsidiary":cfg.subsidiary,"invoice_date":doc["invoice_date"],"due_date":doc["due_date"],
            "currency":doc["currency"],"memo":doc["memo"],"total":doc["total"],
            "lines":lines(doc,provider,cfg,true)?}),
    )?;
    if mapped.is_none() {
        let id = if let Some(old) = existing {
            old.id.clone()
        } else {
            let metadata: BTreeMap<_, _> = cfg
                .metadata_fields
                .iter()
                .filter_map(|(name, target)| {
                    Some((target, customer["metadata"].get(name)?.as_str()?))
                })
                .collect();
            let request = json!({"customer_id":customer_id,"name":customer["name"],"subsidiary":cfg.subsidiary,
                "email":customer["email"],"external_id":customer["external_customer_id"],
                "billing_address":customer["billing_address"],"shipping_address":customer["shipping_address"],"metadata":metadata});
            queue.enqueue(
                state,
                Work::new(
                    Kind::Customer,
                    provider,
                    customer,
                    issued,
                    customer_id,
                    request,
                )?,
            )?
        };
        job.dependency = Some(id);
    }
    Ok(Some(queue.enqueue(state, job)?))
}

pub(super) struct ManualReceipt<'a> {
    pub id: String,
    pub amount: &'a Value,
    pub applied: &'a Value,
    pub received: &'a Value,
    pub reference: &'a Value,
    pub notes: &'a Value,
}

// Both projections use the same receipt evidence. A paid status by itself
// also covers balance applications, carryovers and fully credited invoices.
pub(super) fn manual_receipt<'a>(
    state: &'a State,
    doc: &'a Value,
    id: &str,
) -> Result<Option<ManualReceipt<'a>>> {
    if doc["status"] != "paid" || doc["payment_received_at"].is_null() {
        return Ok(None);
    }
    let mark = state.resources.get(&format!("payments.manual.{id}"));
    let (source, amount_key, reference, notes) = if let Some(mark) = mark {
        // A later mark_paid retains the receivable after any adjustments.
        (doc, "amount_due", &mark["external_id"], &mark["notes"])
    } else {
        let Some(original) = state
            .resources
            .get(&format!("invoice.original.{id}"))
            .filter(|v| v["status"] == "paid" && v["payment_received_at"].is_string())
        else {
            return Ok(None);
        };
        let (key, terms) =
            if let Some(purchase) = state.resources.get(&format!("ledger.purchase.{id}")) {
                // Funding applies available balance before the external payment.
                ("amount_due", purchase)
            } else {
                // Staged checkout bypasses cash and clears amount_due. The
                // reference and notes are optional, even together.
                let terms = state
                    .resources
                    .get(&format!("terms.payment.{id}"))
                    .unwrap_or(&Value::Null);
                ("total", terms)
            };
        (
            original,
            key,
            &terms["payment_external_id"],
            &terms["payment_notes"],
        )
    };
    if amount(source, amount_key)? <= Decimal::ZERO {
        return Ok(None);
    }
    Ok(Some(ManualReceipt {
        id: format!("manual_{id}"),
        amount: &source[amount_key],
        applied: &source["paid_at"],
        received: &source["payment_received_at"],
        reference,
        notes,
    }))
}

/// Only a successful application from Payments is eligible. Effective date
/// is independent of when the sweep or the manual mark-paid took place.
pub fn application(
    queue: &mut Queue,
    state: &mut State,
    parent: &str,
    cfg: &Connection,
    invoice_id: &str,
    attempt: &Value,
    effective: Instant,
) -> Result<Option<String>> {
    let invoice = queue.jobs.get(parent).context("Unknown invoice")?;
    ensure!(invoice.kind == Kind::Invoice && invoice.resource == invoice_id);
    if attempt["succeeded"] != true {
        return Ok(None);
    }
    if let Some(prior) = queue.jobs.values().find(|job| {
        job.kind == Kind::Transaction
            && job.destination == invoice.destination
            && attempt["id"] == job.resource
    }) {
        ensure!(
            prior.dependency.as_deref() == Some(parent)
                && prior.request["amount"] == attempt["amount"]
                && prior.request["effective_date"] == json!(effective),
            "Conflicting payment application"
        );
        return Ok(Some(prior.id.clone()));
    }
    let value = amount(attempt, "amount")?;
    if value.is_zero() {
        return Ok(None);
    }
    ensure!(value > Decimal::ZERO);
    let currency = field(&invoice.request, "currency")?;
    let bank = cfg.banks.get(currency);
    let mut job = Work::new(
        Kind::Transaction,
        &invoice.destination,
        attempt,
        field(attempt, "created_at")?,
        field(attempt, "id")?,
        json!({
            "invoice_id":invoice_id,"customer_id":invoice.request["customer_id"],
            "provider_customer_id":invoice.request["provider_customer_id"],
            "bank":bank,"amount":attempt["amount"],"currency":currency,
            "effective_date":effective,"attempt_id":attempt["id"]
        }),
    )?;
    // Keep the manual reference private. The transaction webhook carries a
    // PaymentAttempt, which has no gateway ID for out-of-band receipts.
    if let Some(reference) = job
        .source
        .as_object_mut()
        .and_then(|row| row.remove("reference_id"))
    {
        job.request["reference_id"] = reference;
        job.request["applied_at"] = attempt["created_at"].clone();
    }
    job.dependency = Some(parent.into());
    Ok(Some(queue.enqueue(state, job)?))
}

pub fn memo(
    queue: &mut Queue,
    state: &mut State,
    parent: &str,
    note: &Value,
) -> Result<Option<String>> {
    let invoice = queue.jobs.get(parent).context("Unknown invoice")?;
    ensure!(
        invoice.kind == Kind::Invoice
            && note["invoice_id"] == invoice.resource
            && note["customer"]["id"] == invoice.request["customer_id"]
    );
    if !note["voided_at"].is_null()
        || (invoice.destination == "netsuite" && amount(note, "total")?.is_zero())
    {
        return Ok(None);
    }
    let mut job = Work::new(
        Kind::CreditNote,
        &invoice.destination,
        note,
        field(note, "created_at")?,
        field(note, "credit_note_number")?,
        json!({
            "invoice_id":invoice.resource,"customer_id":invoice.request["customer_id"],
            "provider_customer_id":invoice.request["provider_customer_id"],
            "credit_note_number":note["credit_note_number"],"total":note["total"],
            "currency":invoice.request["currency"],"lines":note["line_items"]
        }),
    )?;
    job.dependency = Some(parent.into());
    Ok(Some(queue.enqueue(state, job)?))
}

pub(super) fn memo_voided(state: &State, job: &Work) -> bool {
    job.kind == Kind::CreditNote
        && (state
            .resources
            .get(&format!("terms.credit_note.{}", job.resource))
            .is_some_and(|note| !note["voided_at"].is_null())
            || job.request["invoice_id"]
                .as_str()
                .and_then(|id| state.resources.get(&format!("customer.invoice.{id}")))
                .is_some_and(|doc| doc["status"] == "void"))
}

// Inspect prior destinations independently of current filters and mappings.
// The original create may have succeeded remotely without an acknowledgment.
pub(super) fn reconcile_voids(queue: &mut Queue, state: &mut State) -> Result<()> {
    let mut removals = Vec::new();
    for job in queue
        .jobs
        .values_mut()
        .filter(|job| memo_voided(state, job))
    {
        job.due = None;
        let Some(remote) = queue.records.get(&job.key()) else {
            continue;
        };
        let note = state
            .resources
            .get(&format!("terms.credit_note.{}", job.resource))
            .unwrap_or(&job.source);
        removals.push(Work::new(
            Kind::DeleteCreditNote,
            &job.destination,
            note,
            &job.revision,
            &job.reference,
            json!({"remote_id":remote.id, "invoice_id":job.request["invoice_id"],
                "customer_id":job.request["customer_id"],
                "provider_customer_id":remote.request["provider_customer_id"]}),
        )?);
    }
    for removal in removals {
        queue.enqueue(state, removal)?;
    }
    Ok(())
}

// A configuration problem belongs to the individual accounting operation.
// Reject it without blocking the clock or other invoices in the sweep.
pub(super) fn mapping_error(
    job: &Work,
    request: &Value,
    jobs: &BTreeMap<String, Work>,
) -> Result<Option<&'static str>> {
    if job.kind == Kind::Invoice {
        if request["lines"]
            .as_array()
            .context("lines")?
            .iter()
            .any(|line| line["product"].is_null())
        {
            return Ok(Some("Missing item mapping"));
        }
        if job.destination == "netsuite"
            && job.source["customer_balance_transactions"]
                .as_array()
                .is_some_and(|v| !v.is_empty())
        {
            return Ok(Some("Customer balance requires manual reconciliation"));
        }
    }
    if job.kind == Kind::Transaction {
        if job.destination == "netsuite" && field(request, "bank").is_err() {
            return Ok(Some("Missing bank mapping"));
        }
        let parent = job
            .dependency
            .as_ref()
            .and_then(|id| jobs.get(id))
            .context("Payment parent")?;
        if amount(request, "amount")? > amount(&parent.request, "total")? {
            return Ok(Some("Payment exceeds invoice total"));
        }
    }
    Ok(None)
}

pub(super) fn event(
    job: &Work,
    attempt: &Attempt,
    invoice: Option<&mut Value>,
    customer: Option<Value>,
) -> Result<Option<(String, Value)>> {
    let suffix = if job.acknowledged {
        "succeeded"
    } else {
        "failed"
    };
    let (name, link) = match job.kind {
        Kind::ExternalInvoice => {
            let doc = invoice.context("Invoice required")?;
            if job.acknowledged {
                doc["status"] = json!("synced");
            } else {
                doc["sync_failed_at"] = json!(attempt.at);
            }
            return Ok(Some((
                format!("invoice.sync_{suffix}"),
                json!({"invoice":doc,
                "properties":{"payment_provider":job.destination,"payment_provider_id":job.request["customer"]}}),
            )));
        }
        Kind::Customer => ("customer", None),
        Kind::Invoice => ("invoice", Some("invoice_id")),
        Kind::CreditNote | Kind::DeleteCreditNote => ("credit_note", Some("credit_note_id")),
        Kind::Transaction => ("transaction", Some("transaction_record_id")),
        _ => return Ok(None),
    };
    let mut record = json!({"id":attempt.id,"record_type":name,"customer_id":job.request["customer_id"],
        "provider_customer_id":customer.as_ref().unwrap_or(&job.request["provider_customer_id"]),
        "sync_action":if job.kind == Kind::DeleteCreditNote {"delete"} else {"create"},
        "status":if job.acknowledged {"synced"} else {"failed"}});
    if let Some(key) = link {
        record[key] = json!(job.resource);
    }
    let mut props = json!({"connection_type":job.destination});
    if !job.acknowledged {
        props["failure_reason"] = json!(
            attempt
                .failure_reason
                .clone()
                .unwrap_or_else(|| format!("{:?}", attempt.outcome))
        );
    }
    Ok(Some((
        format!("{name}.accounting_sync_{suffix}"),
        json!({(name):job.source,"properties":props,"accounting_sync_record":record}),
    )))
}
