//! Synthetic collection, tax and credit notes in the dispatcher's transaction.
use crate::{
    customers,
    http::{self, Input, Reply, Routes},
    ledger,
    runtime::{Instant, State},
    subscriptions::{
        Calendar,
        fixture::{money, number},
    },
};
use anyhow::{Context, Result, ensure};
use hyper::Method;
use rust_decimal::Decimal;
use serde_json::{Value, json};

pub fn register(routes: &mut Routes) -> Result<()> {
    for path in ["/credit_notes", "/credit_notes/{credit_note_id}"] {
        routes.add(Method::GET, path, handle)?;
    }
    for path in [
        "/credit_notes",
        "/invoices/{invoice_id}/mark_paid",
        "/invoices/{invoice_id}/pay",
        "/invoices/{invoice_id}/regenerate_receipt_pdf",
        "/invoices/{invoice_id}/void",
    ] {
        routes.add(Method::POST, path, handle)?;
    }
    Ok(())
}
mod collection;
mod control;
pub(crate) use control::Action;
mod notes;
pub mod tax;
pub use collection::resolve;
pub use notes::void_adjustment;
pub(crate) use notes::{apply, price_correction, refund_purchase};

const INVOICES: &str = "customer.invoice.";
fn key(invoice: &str) -> String {
    format!("{INVOICES}{invoice}")
}
fn array(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn id(v: &Value) -> Result<&str> {
    v["id"].as_str().context("missing id")
}
fn at(v: &Value) -> Result<Instant> {
    Ok(v.as_str().context("instant")?.parse()?)
}
fn owner(s: &State, doc: &Value) -> Result<Value> {
    customers::resolve(s, Some(id(&doc["customer"])?), None).context("inactive payer")
}
fn calendar(c: &Value) -> Result<Calendar> {
    Calendar::new(c["timezone"].as_str().unwrap_or("UTC"))
}
fn pdf(s: &mut State) -> Result<Value> {
    Ok(json!(format!(
        "https://invoice.invalid/{}",
        s.allocate("pdf")?
    )))
}
fn invoice_event(s: &mut State, doc: &Value, event: &str, properties: Value) -> Result<()> {
    crate::webhooks::publish(
        s,
        id(doc)?,
        event,
        json!({"invoice":doc,"properties":properties}),
    )?;
    Ok(())
}
fn missing() -> Reply {
    http::problem(404, "resource-not-found", "Billing document not found")
}
fn handle(input: &Input, state: &mut State) -> Result<Reply> {
    Ok(dispatch(input, state).unwrap_or_else(|_| {
        http::problem(
            400,
            "constraint-violation",
            "Invalid payment or credit operation",
        )
    }))
}
fn dispatch(input: &Input, s: &mut State) -> Result<Reply> {
    let body = input.body.as_ref().unwrap_or(&Value::Null);
    let Some(i) = input.params.get("invoice_id") else {
        return notes::route(input, s, body);
    };
    let Some(mut doc) = s
        .resources
        .get(&key(i))
        .filter(|d| d["invoice_date"].is_string())
        .cloned()
    else {
        return Ok(missing());
    };
    let Ok(c) = owner(s, &doc) else {
        return Ok(missing());
    };
    ensure!(!s.resources.contains_key(&format!("payments.pending.{i}")));
    match input.operation {
        "pay-invoice" => {
            let cfg = input.providers.get("payments").unwrap_or(&Value::Null);
            collection::attempt(
                s,
                &mut doc,
                cfg,
                false,
                body["shared_payment_token_id"].as_str(),
            )?;
        }
        "mark-invoice-as-paid" => {
            let received =
                calendar(&c)?.parse(body["payment_received_date"].as_str().context("date")?)?;
            let props = json!({"payment_received_date":received,"external_id":body["external_id"],"notes":body["notes"]});
            collection::settle(s, &mut doc, received)?;
            s.resources
                .insert(format!("payments.manual.{i}"), props.clone());
            invoice_event(s, &doc, "invoice.manually_marked_as_paid", props)?;
        }
        "void-invoice" => {
            doc = ledger::void_invoice(s, i)?;
            invoice_event(s, &doc, "invoice.manually_marked_as_void", json!({}))?;
        }
        "regenerate-receipt-pdf" => {
            ensure!(doc["status"] == "paid");
            let prior = s
                .resources
                .get(&format!("payments.receipt.{i}"))
                .context("receipt")?
                .clone();
            let archive = s.allocate("receipt")?;
            s.resources
                .insert(format!("payments.archive.{archive}"), prior);
            collection::receipt(s, &mut doc)?;
        }
        _ => anyhow::bail!("operation"),
    }
    s.resources.insert(key(i), doc.clone());
    doc.as_object_mut()
        .context("document")?
        .remove("is_payable_now");
    Ok(http::json(200, doc))
}

// A provider notification is evidence only. A refund note and the manual
// debit for returned funds are independent public operations.
pub fn notify(
    s: &mut State,
    invoice: &str,
    event: &str,
    kind: &str,
    amount: Decimal,
) -> Result<()> {
    ensure!(matches!(kind, "cash_return" | "dispute") && !event.is_empty());
    let doc = s.resources.get(&key(invoice)).context("invoice")?;
    ensure!(
        doc["status"] == "paid"
            && amount > Decimal::ZERO
            && amount.scale() <= 2
            && amount <= number(&doc["total"])?
    );
    let k = format!("payments.notification.{event}");
    let row =
        json!({"invoice_id":invoice,"kind":kind,"amount":money(amount),"currency":doc["currency"]});
    if let Some(old) = s.resources.get(&k) {
        ensure!(*old == row)
    } else {
        s.resources.insert(k, row);
    }
    Ok(())
}

pub(crate) fn applied_cash(doc: &Value) -> Result<Decimal> {
    let mut used = Decimal::ZERO;
    for row in array(&doc["customer_balance_transactions"]) {
        let amount = number(&row["amount"])?;
        used = used
            .checked_add(if row["type"] == "decrement" {
                amount
            } else {
                -amount
            })
            .context("cash overflow")?;
    }
    Ok(used)
}

// A covering adjustment releases gated purchases without a receipt or a
// payment date. Issuance-time carryovers use the ledger's open book instead.
fn paid_without_collection(s: &mut State, doc: &mut Value) -> Result<()> {
    if doc["status"] != "paid" {
        doc["status"] = json!("paid");
        doc["paid_at"] = json!(s.now());
        doc["auto_collection"]["next_attempt_at"] = Value::Null;
        let i = id(doc)?;
        if s.resources.contains_key(&format!("ledger.purchase.{i}")) {
            s.resources.insert(key(i), doc.clone());
            ledger::activate_funding(s, i, "adjustment")?;
        }
    }
    Ok(())
}

// The posting must use the caller's current account, including any earlier
// cash movements in the same transaction.
pub(crate) fn rollover(
    s: &State,
    doc: &Value,
    payer: &Value,
    cfg: &Value,
) -> Result<Option<Decimal>> {
    if doc["status"] != "issued" || tax::external(payer) || cfg["enabled"] == false {
        return Ok(None);
    }
    let due = number(&doc["amount_due"])?;
    if let Some(minimum) = cfg["minimums"].get(doc["currency"].as_str().context("currency")?)
        && due > Decimal::ZERO
        && due < number(minimum)?
        && let Ok(route) = collection::route(s, doc, payer, true, None, cfg)
        && route["provider"] == "stripe"
        && (route["customer"].is_string() || route["token"].is_string())
    {
        return Ok(Some(due));
    }
    Ok(None)
}

// Both checkout and ledger purchases can arrive paid at issuance. A
// balance application or carryover has no payment to acknowledge.
pub(crate) fn issue_receipt(s: &mut State, doc: &mut Value) -> Result<()> {
    if doc["payment_received_at"].is_string() {
        collection::receipt(s, doc)?;
    }
    Ok(())
}

// Run after tax and monetary credit.
pub(crate) fn issued(s: &mut State, doc: &mut Value, cfg: &Value) -> Result<()> {
    if doc["status"] == "paid" {
        return issue_receipt(s, doc);
    }
    let payer = owner(s, doc)?;
    if tax::external(&payer) || cfg["enabled"] == false {
        return Ok(());
    }
    if let Some(due) = rollover(s, doc, &payer, cfg)? {
        let tx = ledger::carryover(s, id(&payer)?, id(doc)?, due)?;
        doc["customer_balance_transactions"]
            .as_array_mut()
            .context("cash")?
            .push(tx);
        paid_without_collection(s, doc)?;
    } else if doc["auto_collection"]["enabled"] == true
        && collection::route(s, doc, &payer, true, None, cfg).is_ok()
    {
        doc["auto_collection"]["next_attempt_at"] = doc["due_date"].clone();
    }
    Ok(())
}

pub(crate) fn reconcile(s: &mut State, cfg: &Value) -> Result<()> {
    while let Some(at) = collection::run_due(s, cfg)? {
        if at > s.now() {
            s.wake_invoice(at)?;
            break;
        }
    }
    Ok(())
}
