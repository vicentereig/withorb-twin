//! A local, deterministic provider reply per item. The original issue
//! context and subsequent reversals survive address edits and restarts.
use super::*;
use crate::rating::{Amount, decimal, display};
use num_bigint::BigInt;
use std::collections::BTreeMap;

const FUNDING_SETTINGS: &str = "payments.funding_settings";

// A purchase may originate inside a ledger replay, scheduled job or projected
// copy of the state. Scope tax and rollover inputs to this transaction.
pub(crate) fn with_funding_settings<T>(
    state: &mut State,
    providers: &BTreeMap<String, Value>,
    f: impl FnOnce(&mut State) -> Result<T>,
) -> Result<T> {
    let tax = providers.get("tax");
    let flat = providers
        .get("invoices")
        .and_then(|v| v.get("tax_fraction"));
    let payments = providers.get("payments").unwrap_or(&Value::Null);
    if tax.is_none() && flat.is_none() && !payments["minimums"].is_object() {
        return f(state);
    }
    state.resources.insert(
        FUNDING_SETTINGS.into(),
        json!({"tax":tax,"flat":flat,
            "payments":{"enabled":payments["enabled"],"minimums":payments["minimums"]}}),
    );
    let result = f(state);
    state.resources.remove(FUNDING_SETTINGS);
    result
}

pub(crate) fn funding_payments(state: &State) -> &Value {
    &state
        .resources
        .get(FUNDING_SETTINGS)
        .unwrap_or(&Value::Null)["payments"]
}

pub(crate) fn funding(state: &State, doc: &mut Value) -> Result<Value> {
    let cfg = state
        .resources
        .get(FUNDING_SETTINGS)
        .unwrap_or(&Value::Null);
    calculate(state, doc, &cfg["tax"], &cfg["flat"])
}

pub(super) fn round(n: Amount) -> Result<Decimal> {
    let scale = BigInt::from(100);
    let cents = (n * &scale).round() / scale;
    Ok(Decimal::from_str_exact(&display(&cents))?)
}
pub(super) use crate::providers::sync::external;
fn address(doc: &Value) -> &Value {
    if doc["shipping_address"].is_null() {
        &doc["billing_address"]
    } else {
        &doc["shipping_address"]
    }
}

/// Call on a freshly rated draft before applying monetary balance. A failed
/// calculation leaves both the draft and the reporting journal untouched.
pub fn calculate(s: &State, doc: &mut Value, cfg: &Value, fallback: &Value) -> Result<Value> {
    ensure!(doc["status"] == "draft");
    let c = owner(s, doc)?;
    let config = s
        .resources
        .get(&format!("customer.tax.{}", id(&c)?))
        .unwrap_or(&Value::Null);
    ensure!(number(&doc["total"])? >= Decimal::ZERO);
    // The pre-existing flat invoice fixture represents a prevalidated quote.
    let quoted = cfg.is_null() && !fallback.is_null();
    let flat =
        json!({"automatic":true,"provider":"synthetic","fraction":fallback,"connected":true});
    let cfg = if quoted { &flat } else { cfg };
    let enabled = config["automatic_tax_enabled"]
        .as_bool()
        .unwrap_or(cfg["automatic"] == true);
    let provider = config["tax_provider"].as_str().or(cfg["provider"].as_str());
    let skip = if external(&c) {
        Some("external")
    } else if !enabled {
        Some("disabled")
    } else if c["exempt_from_automated_tax"] == true {
        Some("exempt")
    } else if provider.is_none() || cfg["connected"] != true {
        Some("unavailable")
    } else {
        None
    };
    if let Some(reason) = skip {
        return Ok(json!({"skip":reason}));
    }
    let address = address(&c);
    ensure!(
        quoted
            || address["country"].as_str().is_some_and(|v| v.len() == 2)
                && address["postal_code"]
                    .as_str()
                    .is_some_and(|v| !v.trim().is_empty()),
        "tax address"
    );
    if !quoted && provider == Some("taxjar") {
        ensure!(address["country"] == "US")
    }
    if !quoted && provider == Some("avalara") {
        ensure!(cfg["ship_from"].is_object());
        ensure!(cfg["external_code"] != true || c["external_customer_id"].is_string());
    }
    ensure!(cfg["reject"] != true);
    let mut total = number(&doc["total"])?;
    let mut lines = doc["line_items"].clone();
    let mut sent = vec![];
    for line in lines.as_array_mut().context("lines")? {
        let item = id(&line["price"]["item"])?;
        // The runtime fingerprint includes provider settings. A rule keyed
        // by catalog name can target an item created after initialization.
        let rule = cfg["items"]
            .get(item)
            .or_else(|| cfg["items_by_name"].get(line["price"]["item"]["name"].as_str()?))
            .unwrap_or(&Value::Null);
        let rate = decimal(rule.get("fraction").unwrap_or(&cfg["fraction"]))?;
        ensure!(rate <= Amount::from_integer(1.into()));
        let reason = rule["reason"]
            .as_str()
            .unwrap_or(if rate == Amount::default() {
                "zero_rated"
            } else {
                "taxed"
            });
        ensure!(if rate == Amount::default() {
            matches!(
                reason,
                "reverse_charge"
                    | "customer_exempt"
                    | "product_exempt"
                    | "not_registered"
                    | "zero_rated"
                    | "not_taxed_other"
            )
        } else {
            reason == "taxed"
        });
        let base = number(&line["amount"])?;
        let amount = round(decimal(&json!(money(base.abs())))? * &rate)?;
        let amount = if base.is_sign_negative() {
            -amount
        } else {
            amount
        };
        total = total.checked_add(amount).context("tax overflow")?;
        sent.push(json!({"id":line["id"],"item":item,"code":rule["code"],"quantity":line["quantity"],"amount":line["amount"],"tax":money(amount)}));
        line["tax_amounts"] = json!([{"amount":money(amount),"tax_reason":reason,
            "tax_rate_description":"Synthetic","tax_rate_percentage":display(&(rate*BigInt::from(100)))}]);
    }
    ensure!(total >= Decimal::ZERO);
    doc["line_items"] = lines;
    doc["total"] = json!(money(total));
    Ok(
        json!({"invoice_id":doc["id"],"customer":doc["customer"],"provider":provider,"address":address,
        "tax_ids":c["tax_ids"],"currency":doc["currency"],"date":doc["invoice_date"],"lines":sent}),
    )
}

pub fn report(s: &mut State, doc: &Value, context: Value) -> Result<()> {
    ensure!(doc["issued_at"].is_string());
    let k = format!("payments.tax.{}", id(doc)?);
    if let Some(old) = s.resources.get(&k) {
        ensure!(old == &context)
    } else {
        crate::providers::native::report(s, doc, &context)?;
        s.resources.insert(k, context);
    }
    Ok(())
}
pub(crate) fn reverse(s: &mut State, doc: &Value, note: Option<&Value>) -> Result<()> {
    let i = id(doc)?;
    let original = s
        .resources
        .get(&format!("invoice.original.{i}"))
        .unwrap_or(doc);
    let resource = note.unwrap_or(original);
    let mut reversed = Decimal::ZERO;
    for item in array(&resource["line_items"]) {
        for tax in array(&item["tax_amounts"]) {
            reversed = reversed
                .checked_add(number(&tax["amount"])?)
                .context("tax")?;
        }
    }
    if note.is_none() {
        // Voiding after adjustments cancels only the remaining reported tax.
        for n in array(&doc["credit_notes"])
            .iter()
            .filter(|n| n["voided_at"].is_null())
        {
            let prior = s
                .resources
                .get(&format!("terms.credit_note.{}", id(n)?))
                .context("note")?;
            for item in array(&prior["line_items"]) {
                for tax in array(&item["tax_amounts"]) {
                    reversed -= number(&tax["amount"])?;
                }
            }
        }
    }
    if reversed.is_zero() {
        return Ok(());
    }
    let context=s.resources.get(&format!("payments.tax.{i}")).cloned().unwrap_or_else(||json!({
        "address":address(original),"tax_ids":original["customer_tax_ids"],"customer":original["customer"]}));
    let row = json!({"invoice_id":i,"context":context,"amount":money(reversed),"kind":if note.is_some(){"credit"}else{"void"}});
    let key = format!("payments.reversal.{}", id(resource)?);
    let identity = json!({"id":resource["id"],"created_at":resource["created_at"]});
    crate::providers::native::reverse(s, &identity, &row)?;
    s.resources.insert(key, row);
    Ok(())
}

pub(super) fn void_credit(s: &mut State, note: &Value) -> Result<()> {
    let key = format!("payments.reversal.{}", id(note)?);
    let Some(mut row) = s.resources.get(&key).cloned() else {
        // A zero-tax note never created a reversal.
        return Ok(());
    };
    ensure!(row["kind"] == "credit" && row["invoice_id"] == note["invoice_id"]);
    let restore = money(-number(&row["amount"])?);
    crate::providers::native::void_credit(s, note, &row, &restore)?;
    row["voided_at"] = note["voided_at"].clone();
    s.resources.insert(key, row);
    Ok(())
}
