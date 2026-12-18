//! Bridge committed billing records to scope-local destinations. Only the
//! runtime clock and private operator commands can drive the queue.
use super::*;
use crate::{
    customers,
    runtime::{JobKind, Runtime},
    subscriptions,
};
use std::collections::BTreeSet;
use sync::{Connection, Routing};

const SWEEP: &str = "providers.sweep";
const CURSOR: &str = "providers.accounted";
const EXTERNAL: &str = "providers.external.";

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    accounting: BTreeMap<String, Connection>,
    outcomes: BTreeMap<String, BTreeMap<Kind, Vec<Outcome>>>,
    export_capacity: Option<usize>,
}

fn settings(providers: &BTreeMap<String, Value>) -> Result<Settings> {
    let Some(value) = providers.get("adapters") else {
        return Ok(Settings::default());
    };
    let cfg: Settings = serde_json::from_value(value.clone())?;
    ensure!(
        cfg.accounting
            .keys()
            .all(|d| matches!(d.as_str(), "netsuite" | "quickbooks"))
    );
    for (provider, scripts) in &cfg.outcomes {
        for kind in scripts.keys() {
            match kind {
                Kind::ExternalInvoice => ensure!(matches!(
                    provider.as_str(),
                    "stripe_invoice" | "quickbooks" | "bill.com" | "netsuite"
                )),
                Kind::Invoice
                | Kind::Transaction
                | Kind::Customer
                | Kind::CreditNote
                | Kind::DeleteCreditNote => {
                    ensure!(cfg.accounting.contains_key(provider))
                }
                _ => anyhow::bail!("Native outcomes belong to Payments"),
            }
        }
    }
    ensure!(
        cfg.outcomes
            .values()
            .flat_map(|d| d.values())
            .flatten()
            .all(|v| *v != Outcome::Reconciled)
    );
    Ok(cfg)
}

pub(crate) fn validate(providers: &BTreeMap<String, Value>) -> Result<()> {
    settings(providers).map(drop)
}

fn mapped(state: &State, provider: &str, item: &str) -> Option<String> {
    let name = if provider == "stripe_invoice" {
        "stripe"
    } else {
        provider
    };
    let links =
        state.resources.get("catalog")?["items"][item]["external_connections"].as_array()?;
    let mut ids = links
        .iter()
        .filter(|v| v["external_connection_name"] == name);
    let id = field(ids.next()?, "external_entity_id").ok()?;
    ids.next().is_none().then(|| id.to_owned())
}

fn products(state: &State, provider: &str, doc: &Value, cfg: &mut Connection) {
    for line in doc["line_items"].as_array().into_iter().flatten() {
        if let Some(item) = line["price"]["item"]["id"].as_str()
            && let Some(sku) = mapped(state, provider, item)
        {
            cfg.products.insert(item.into(), sku);
        }
    }
}

// Manual credit purchases expose no public line array. Build the outgoing
// product from the ledger's frozen funding terms, leaving the public bill alone.
fn with_funding_line(state: &State, doc: &Value) -> Result<Value> {
    let mut source = doc.clone();
    let id = field(doc, "id")?;
    if doc["line_items"].as_array().is_some_and(Vec::is_empty)
        && let Some(data) = state.resources.get(&format!("ledger.purchase.{id}"))
    {
        source["line_items"] = json!([{"id":format!("funding_{id}"),"name":"Credits",
            "price":{"item":{"id":data["item_id"]},"unit_config":{"unit_amount":data["basis"]}},
            "quantity":data["amount"],"subtotal":doc["subtotal"],"amount":doc["total"],"tax_amounts":[]}]);
    }
    Ok(source)
}

fn external(state: &State, doc: &Value, customer: &Value, settings: &Value) -> Result<Routing> {
    let mut cfg = Connection::default();
    let source = with_funding_line(state, doc)?;
    products(
        state,
        field(customer, "payment_provider")?,
        &source,
        &mut cfg,
    );
    let mut routing = sync::route(&source, customer, settings, &cfg)?;
    if let Routing::External(Some(job)) = &mut routing {
        job.source = doc.clone();
    }
    Ok(routing)
}

pub(crate) fn preflight(
    state: &State,
    doc: &Value,
    customer: &Value,
    settings: &Value,
) -> Result<()> {
    if sync::external(customer) {
        external(state, doc, customer, settings)?;
    }
    Ok(())
}

pub(crate) fn handed_off(state: &State, invoice: &str) -> bool {
    state
        .resources
        .contains_key(&format!("{EXTERNAL}{invoice}"))
}

fn external_operation<'a>(state: &'a State, invoice: &str) -> Option<&'a str> {
    state
        .resources
        .get(&format!("{EXTERNAL}{invoice}"))
        .and_then(|row| row["operation"].as_str())
}

// A lost acknowledgment can leave an accepted destination invoice locally
// issued. Manual adjustments must respect the same boundary as a synced bill.
pub(crate) fn external_accepted(state: &State, invoice: &str) -> Result<bool> {
    let Some(operation) = external_operation(state, invoice) else {
        return Ok(false);
    };
    Ok(Queue::load(state)?.record(operation).is_some())
}

// Payments has restored a positive receivable. Reuse the issued terms and
// destination, even if the customer has since switched providers.
pub(crate) fn reopened(state: &mut State, invoice: &str) -> Result<()> {
    let Some(operation) = external_operation(state, invoice) else {
        return Ok(());
    };
    let mut queue = Queue::load(state)?;
    let job = queue
        .jobs
        .get_mut(operation)
        .context("Missing invoice handoff")?;
    if job.suspended {
        job.suspended = false;
        job.due = Some(state.now());
        state.schedule(state.now(), 30, &job.id, None, JobKind::Provider)?;
        queue.save(state)?;
    }
    Ok(())
}

pub(super) fn plan_ids(state: &State, doc: &Value) -> Result<(Value, Value)> {
    if let Some(sid) = doc["subscription"]["id"].as_str()
        && let Some(sub) = subscriptions::load(state, sid)?
    {
        let at = field(doc, "invoice_date")?.parse()?;
        let plan = sub.assignments[sub.index(at)].plan_at(at);
        return Ok((plan["id"].clone(), plan["external_plan_id"].clone()));
    }
    Ok((Value::Null, Value::Null))
}

pub(crate) fn issued(state: &mut State, doc: &Value, customer: &Value) -> Result<()> {
    let id = field(doc, "id")?;
    let (plan, external_plan) = plan_ids(state, doc)?;
    // Capture the actual version even when several seller edits share a tick.
    let version = doc["billing_entity_id"]
        .as_str()
        .and_then(|seller| state.resources.get(&format!("seller.versions.{seller}")))
        .and_then(Value::as_array)
        .and_then(|rows| rows.last())
        .map(|row| &row["id"]);
    let context = json!({"plan_id":plan,"billing_entity_version_id":version});
    state
        .resources
        .insert(format!("providers.invoice_context.{id}"), context);
    if !sync::external(customer) {
        return Ok(());
    }
    let mut terms = crate::invoices::payment_terms(state, id).clone();
    if external_plan.is_string() {
        terms["external_plan_id"] = external_plan;
    }
    // A locally settled bill needs no second collection. Preserve ownership
    // even for zero invoices and after a later customer gateway change.
    let mut operation = None;
    if doc["status"] == "issued"
        && let Routing::External(Some(work)) = external(state, doc, customer, &terms)?
    {
        let mut queue = Queue::load(state)?;
        let key = queue.enqueue(state, *work)?;
        state.schedule(state.now(), 30, &key, None, JobKind::Provider)?;
        queue.save(state)?;
        operation = Some(key);
    }
    state.resources.insert(
        format!("{EXTERNAL}{id}"),
        json!({
            "destination":customer["payment_provider"],"operation":operation,
            "local_collection":false,"local_email":false
        }),
    );
    Ok(())
}

pub(crate) fn synchronous(
    state: &mut State,
    doc: &mut Value,
    providers: &BTreeMap<String, Value>,
) -> Result<()> {
    let Some(id) = external_operation(state, field(doc, "id")?).map(str::to_owned) else {
        return Ok(());
    };
    execute(
        state,
        Queue::load(state)?,
        &settings(providers)?,
        &id,
        Some(doc),
    )
}

pub(crate) fn dispatch(state: &mut State, runtime: &Runtime, id: &str) -> Result<()> {
    let cfg = settings(runtime.providers())?;
    let mut queue = Queue::load(state)?;
    let job = queue.jobs.get(id).context("Unscheduled provider job")?;
    if job.acknowledged || job.due.is_none_or(|t| t > state.now()) {
        return Ok(());
    }
    let key = format!("customer.invoice.{}", job.resource);
    if job.kind == Kind::ExternalInvoice {
        let Some(mut doc) = state
            .resources
            .get(&key)
            .filter(|d| d["status"] == "issued")
            .cloned()
        else {
            let job = queue.jobs.get_mut(id).unwrap();
            job.due = None;
            job.suspended = state
                .resources
                .get(&key)
                .is_some_and(|doc| doc["status"] == "paid" && doc["payment_received_at"].is_null());
            return queue.save(state);
        };
        execute(state, queue, &cfg, id, Some(&mut doc))?;
        state.resources.insert(key, doc);
    } else {
        execute(state, queue, &cfg, id, None)?;
    }
    Ok(())
}

fn execute(
    state: &mut State,
    mut queue: Queue,
    cfg: &Settings,
    id: &str,
    doc: Option<&mut Value>,
) -> Result<()> {
    let job = queue.jobs.get(id).context("Unknown job")?;
    let outcome = cfg
        .outcomes
        .get(&job.destination)
        .and_then(|scripts| scripts.get(&job.kind))
        .and_then(|script| script.get(job.attempts.len()))
        .copied()
        .unwrap_or(Outcome::Accepted);
    if queue.dispatch(state, id, outcome, Value::Null, doc)? {
        let job = &queue.jobs[id];
        if let Some(next) = job.due {
            state.schedule(next, 30, id, None, JobKind::Provider)?;
        }
        if job.acknowledged {
            for child in queue
                .jobs
                .values()
                .filter(|w| w.dependency.as_deref() == Some(id) && w.due.is_some())
            {
                state.schedule(state.now(), 30, &child.id, None, JobKind::Provider)?;
            }
        }
        queue.save(state)?;
    }
    Ok(())
}

// Batch changes in a finite 30-minute window. Never schedule an unbounded
// periodic job in an idle scope, including on a large virtual clock jump.
fn finalized(state: &State) -> Value {
    let mut rows = Vec::new();
    let mut owners = BTreeSet::new();
    for (key, doc) in &state.resources {
        if key.starts_with("customer.invoice.") && doc["issued_at"].is_string() {
            rows.push(json!([
                doc["id"],
                doc["status"],
                doc["paid_at"],
                doc["credit_notes"]
            ]));
            if let Some(id) = doc["customer"]["id"].as_str() {
                owners.insert(id);
            }
        }
    }
    // A formerly unmapped or excluded payer can become eligible without
    // any change to the invoice. Watch only owners of finalized bills.
    for id in owners {
        if let Some(customer) = customers::resolve(state, Some(id), None) {
            rows.push(json!([id, customer["accounting_sync_configuration"]]));
        }
    }
    Value::Array(rows)
}

fn export_capacity(runtime: &Runtime) -> Result<usize> {
    Ok(settings(runtime.providers())?
        .export_capacity
        .unwrap_or_else(|| usize::from(runtime.fixture()["mode"] == "live")))
}

pub(crate) fn schedule_sweep(state: &mut State, runtime: &Runtime) -> Result<()> {
    if export_capacity(runtime)? > 0 {
        exports::observe_edits(state)?;
    }
    if state.resources.contains_key(SWEEP)
        || runtime
            .providers()
            .get("adapters")
            .is_none_or(|v| v["accounting"].as_object().is_none_or(|m| m.is_empty()))
    {
        return Ok(());
    }
    let next = finalized(state);
    if next != json!([]) && state.resources.get(CURSOR) != Some(&next) {
        let at = state
            .now()
            .checked_add_signed(TimeDelta::minutes(30))
            .context("Sweep overflow")?;
        state.resources.insert(SWEEP.into(), json!(at));
        state.schedule(at, 30, SWEEP, None, JobKind::AccountingSweep)?;
    }
    Ok(())
}

pub(crate) fn sweep(state: &mut State, runtime: &Runtime) -> Result<()> {
    let cfg = settings(runtime.providers())?;
    let mut q = Queue::load(state)?;
    let existing: BTreeSet<_> = q.jobs.keys().cloned().collect();
    sync::reconcile_voids(&mut q, state)?;
    let docs: Vec<_> = state
        .resources
        .iter()
        .filter(|(k, v)| {
            k.starts_with("customer.invoice.")
                && matches!(v["status"].as_str(), Some("paid" | "issued" | "synced"))
        })
        .map(|(_, v)| v.clone())
        .collect();
    for doc in docs {
        let id = field(&doc, "id")?;
        let Some(customer) = customers::resolve(state, doc["customer"]["id"].as_str(), None) else {
            continue;
        };
        if customer["accounting_sync_configuration"]["excluded"] == true {
            continue;
        }
        for (provider, connection) in &cfg.accounting {
            if state
                .resources
                .get(&format!("{EXTERNAL}{id}"))
                .is_some_and(|v| v["destination"] == *provider)
            {
                continue;
            }
            let parent = q
                .jobs
                .values()
                .find(|job| {
                    job.kind == Kind::Invoice && job.destination == *provider && job.resource == id
                })
                .map(|w| w.id.clone());
            let parent = if let Some(parent) = parent {
                parent
            } else {
                let mut mapped_cfg = connection.clone();
                let source = with_funding_line(state, &doc)?;
                products(state, provider, &source, &mut mapped_cfg);
                let Some(parent) =
                    sync::replicate(&mut q, state, provider, &mapped_cfg, &customer, &source)?
                else {
                    continue;
                };
                q.jobs.get_mut(&parent).context("Invoice job")?.source = doc.clone();
                parent
            };
            related(&mut q, state, &parent, connection, &doc)?;
        }
    }
    for (id, job) in &q.jobs {
        if !existing.contains(id)
            && job
                .dependency
                .as_ref()
                .is_none_or(|p| q.jobs[p].acknowledged)
        {
            state.schedule(state.now(), 30, id, None, JobKind::Provider)?;
        }
    }
    if state.resources.get(SWEEP) == Some(&json!(state.now())) {
        state.resources.remove(SWEEP);
    }
    state.resources.insert(CURSOR.into(), finalized(state));
    q.save(state)
}

fn related(
    q: &mut Queue,
    state: &mut State,
    parent: &str,
    connection: &Connection,
    doc: &Value,
) -> Result<()> {
    let id = field(doc, "id")?;
    for attempt in doc["payment_attempts"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|v| v["succeeded"] == true)
    {
        sync::application(
            q,
            state,
            parent,
            connection,
            id,
            attempt,
            field(doc, "payment_received_at")?.parse()?,
        )?;
    }
    if let Some(receipt) = sync::manual_receipt(state, doc, id)? {
        let manual = json!({"id":receipt.id,"created_at":receipt.applied,"succeeded":true,
                    "payment_provider":null,"payment_provider_id":null,"reference_id":receipt.reference,
                    "receipt_pdf":null,"amount":receipt.amount});
        let effective = serde_json::from_value(receipt.received.clone())?;
        sync::application(q, state, parent, connection, id, &manual, effective)?;
    }
    for note in doc["credit_notes"].as_array().into_iter().flatten() {
        if let Some(note) = state
            .resources
            .get(&format!("terms.credit_note.{}", field(note, "id")?))
            .filter(|n| n["voided_at"].is_null())
            .cloned()
        {
            sync::memo(q, state, parent, &note)?;
        }
    }
    Ok(())
}

// Keep the stable reference and attempt history. The replacement becomes
// visible on acceptance, and only its acknowledgment releases the children.
fn resync(state: &mut State, runtime: &Runtime, operation: &str) -> Result<()> {
    let mut queue = Queue::load(state)?;
    let parent = queue.jobs.get(operation).context("Unknown invoice job")?;
    ensure!(
        parent.kind == Kind::Invoice && parent.acknowledged,
        "Expected a synced accounting invoice"
    );
    let cfg = settings(runtime.providers())?;
    let connection = cfg
        .accounting
        .get(&parent.destination)
        .context("Accounting connection")?;
    let doc = state
        .resources
        .get(&format!("customer.invoice.{}", parent.resource))
        .filter(|doc| matches!(doc["status"].as_str(), Some("paid" | "issued" | "synced")))
        .context("Expected a finalized invoice")?
        .clone();
    let customer = customers::resolve(state, doc["customer"]["id"].as_str(), None)
        .context("Missing customer")?;
    ensure!(customer["accounting_sync_configuration"]["excluded"] != true);
    // Include payments and notes posted since the last scheduled sweep.
    related(&mut queue, state, operation, connection, &doc)?;
    for job in queue
        .jobs
        .values_mut()
        .filter(|j| j.id == operation || j.dependency.as_deref() == Some(operation))
    {
        if sync::memo_voided(state, job) {
            continue;
        }
        job.replacing = queue.records.get(&job.key()).map(|r| r.id.clone());
        job.acknowledged = false;
        job.due = Some(state.now());
    }
    state.schedule(state.now(), 30, operation, None, JobKind::Provider)?;
    queue.save(state)
}

// The original webhook stays frozen. Derive the accounting history from
// terminal attempts, including a retry that has been queued but not run.
fn attempts(job: &Work) -> Value {
    let mut rows = json!(job.attempts);
    if matches!(
        job.kind,
        Kind::Customer
            | Kind::Invoice
            | Kind::Transaction
            | Kind::CreditNote
            | Kind::DeleteCreditNote
    ) {
        let mut newer_success = false;
        let mut retried = job.due.is_some();
        for (index, attempt) in job.attempts.iter().enumerate().rev() {
            if attempt.event.is_some() {
                let success = matches!(attempt.outcome, Outcome::Accepted | Outcome::Reconciled);
                rows[index]["status"] = json!(match (success, newer_success, retried) {
                    (true, true, _) => "resynced",
                    (true, false, _) => "synced",
                    (false, _, true) => "retried",
                    (false, _, false) => "failed",
                });
                newer_success |= success;
            }
            retried = true;
        }
    }
    rows
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Action {
    Sweep,
    Resync {
        operation: String,
    },
    Retry {
        operation: String,
        bank: Option<String>,
    },
    Status,
    Transfer {
        destination: String,
        models: Vec<String>,
        #[serde(default)]
        lookback: usize,
        fail_after: Option<usize>,
    },
}

impl Action {
    pub(crate) fn apply(self, state: &mut State, runtime: &Runtime) -> Result<Value> {
        match self {
            Self::Sweep => sweep(state, runtime)?,
            Self::Resync { operation } => resync(state, runtime, &operation)?,
            Self::Retry { operation, bank } => {
                let mut queue = Queue::load(state)?;
                queue.retry(state, &operation)?;
                let job = queue.jobs.get_mut(&operation).unwrap();
                ensure!(!matches!(
                    job.kind,
                    Kind::Charge | Kind::TaxCalculation | Kind::TaxReport | Kind::TaxReversal
                ));
                // Only repair a missing mapping, never mutate an accepted request.
                if let Some(bank) = bank {
                    ensure!(
                        job.kind == Kind::Transaction
                            && job.destination == "netsuite"
                            && !bank.is_empty()
                            && field(&job.request, "bank").is_err()
                    );
                    job.request["bank"] = json!(bank);
                }
                if job.kind == Kind::Invoice {
                    for line in job.request["lines"].as_array_mut().context("lines")? {
                        if line["product"].is_null() {
                            line["product"] =
                                json!(mapped(state, &job.destination, field(line, "item_id")?));
                        }
                    }
                }
                state.schedule(state.now(), 30, &operation, None, JobKind::Provider)?;
                queue.save(state)?;
            }
            Self::Status => {
                let queue = Queue::load(state)?;
                let jobs: Vec<_> = queue
                    .jobs
                    .values()
                    .map(|j| {
                        json!({"id":j.id,"kind":j.kind,
                    "resource":j.resource,"destination":j.destination,"due":j.due,
                    "acknowledged":j.acknowledged,"suspended":j.suspended,"attempts":attempts(j)})
                    })
                    .collect();
                return Ok(json!({"jobs":jobs}));
            }
            Self::Transfer {
                destination,
                models,
                lookback,
                fail_after,
            } => {
                let capacity = export_capacity(runtime)?;
                let selection: Vec<_> = models.iter().map(String::as_str).collect();
                ensure!(selection.iter().all(|m| matches!(
                    *m,
                    "invoice_metadata"
                        | "invoice_line_item_billing"
                        | "payment_attempt"
                        | "payment_application"
                )));
                let source = exports::invoices(state)?;
                let export = exports::Export::open(state, &destination, &selection, capacity)?;
                export.transfer(state, &source, lookback, fail_after)?;
                let export = exports::Export::open(state, &destination, &selection, capacity)?;
                let last = export.transfers.last().context("Transfer")?;
                return Ok(
                    json!({"id":last.id,"success":last.success,"event":last.event,"properties":last.properties}),
                );
            }
        }
        Ok(json!({"applied":true}))
    }
}
