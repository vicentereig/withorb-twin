use super::*;
use crate::rating::decimal;
use std::collections::{BTreeMap, BTreeSet};

const NOTES: &str = "terms.credit_note.";
fn note_key(i: &str) -> String {
    format!("{NOTES}{i}")
}
pub(super) fn route(input: &Input, s: &mut State, body: &Value) -> Result<Reply> {
    match input.operation {
        "create-credit-note" => Ok(http::json(201, create(s, body)?)),
        "fetch-credit-note" => Ok(s
            .resources
            .get(&note_key(&input.params["credit_note_id"]))
            .filter(|n| owner(s, n).is_ok())
            .map_or_else(missing, |n| http::json(200, n.clone()))),
        "list-credit-notes" => {
            let entities: Vec<_> = ["billing_entity_id", "billing_entity_id[]"]
                .iter()
                .flat_map(|k| input.query.get(*k).into_iter().flatten())
                .collect();
            let default = s.resources.get("seller.default");
            let mut rows = vec![];
            for (k, n) in &s.resources {
                if !k.starts_with(NOTES) || owner(s, n).is_err() {
                    continue;
                }
                let seller = n["billing_entity_id"]
                    .as_str()
                    .or_else(|| default?.as_str());
                if !entities.is_empty() && !entities.iter().any(|e| Some(e.as_str()) == seller) {
                    continue;
                }
                let created = at(&n["created_at"])?;
                let mut keep = true;
                for op in ["gt", "gte", "lt", "lte"] {
                    if let Some(t) = input.param(&format!("created_at[{op}]")) {
                        let bound = t.parse::<Instant>()?;
                        keep &= match op {
                            "gt" => created > bound,
                            "gte" => created >= bound,
                            "lt" => created < bound,
                            _ => created <= bound,
                        };
                    }
                }
                if keep {
                    rows.push(n.clone())
                }
            }
            input.page(rows)
        }
        _ => anyhow::bail!("operation"),
    }
}

fn period(cal: &Calendar, v: &Value) -> Result<Option<(Instant, Instant)>> {
    match (&v["start_date"], &v["end_date"]) {
        (Value::Null, Value::Null) => Ok(None),
        (Value::String(start), Value::String(end)) => {
            let start = cal.parse(start)?;
            let end = cal.days(cal.parse(end)?, 1)?;
            ensure!(end > start);
            Ok(Some((start, end)))
        }
        _ => anyhow::bail!("unpaired dates"),
    }
}
fn source(s: &State, line: &Value) -> Result<Value> {
    let mut docs = s.resources.iter().filter(|(k, doc)| {
        k.starts_with(INVOICES) && array(&doc["line_items"]).iter().any(|l| l["id"] == *line)
    });
    let (_, doc) = docs.next().context("missing line")?;
    ensure!(docs.next().is_none(), "ambiguous line");
    ensure!(doc["status"] == "issued" || doc["status"] == "paid");
    ensure!(!crate::providers::external_accepted(s, id(doc)?)?);
    ensure!(
        !s.resources
            .contains_key(&format!("payments.pending.{}", id(doc)?))
    );
    Ok(doc.clone())
}

// Existing subscription and manual notes use the same composite item IDs.
// Allocate from the remaining tax cents, with any residual on the last share.
struct Remaining {
    net: Decimal,
    taxes: Vec<Value>,
    // Positive magnitudes, keyed by original adjustment ID. The public
    // invoice-level totals cannot recover a single line's rounding.
    credited: BTreeMap<String, Decimal>,
}

fn remaining(
    s: &State,
    line: &Value,
    prior: &[&Value],
    projected: &BTreeMap<String, Value>,
) -> Result<Remaining> {
    let line_id = id(line)?;
    let mut left = number(&line["amount"])?;
    let mut taxes = array(&line["tax_amounts"]).to_vec();
    let mut credited = BTreeMap::<String, Decimal>::new();
    for n in prior {
        let target = format!("{}_{line_id}", id(n)?);
        for item in array(&n["line_items"]).iter().filter(|v| v["id"] == target) {
            left = left
                .checked_sub(number(&item["amount"])?)
                .context("capacity")?;
            let effects = array(&line["adjustments"]);
            let key = format!("payments.effects.{target}");
            let posted = projected.get(&key).or_else(|| s.resources.get(&key));
            for effect in effects {
                let key = id(effect)?;
                let used = if let Some(part) = posted.and_then(|m| m.get(key)) {
                    number(part)?
                } else if effects.len() == 1 {
                    // Earlier versions did not journal automatic credits.
                    (number(&item["subtotal"])? - number(&item["amount"])?).abs()
                } else if number(&line["amount"])? > Decimal::ZERO {
                    share(
                        number(&effect["amount"])?.abs(),
                        number(&item["amount"])?,
                        number(&line["amount"])?,
                    )?
                } else {
                    Decimal::ZERO
                };
                *credited.entry(key.to_owned()).or_default() += used;
            }
            for (tax, used) in taxes.iter_mut().zip(array(&item["tax_amounts"])) {
                tax["amount"] = json!(money(number(&tax["amount"])? - number(&used["amount"])?));
            }
        }
    }
    Ok(Remaining {
        net: left,
        taxes,
        credited,
    })
}

fn share(value: Decimal, amount: Decimal, left: Decimal) -> Result<Decimal> {
    tax::round(
        decimal(&json!(money(value)))? * decimal(&json!(money(amount)))?
            / decimal(&json!(money(left)))?,
    )
}

fn credit_line(
    line: &Value,
    amount: Decimal,
    note: &str,
    dates: Option<(Instant, Instant)>,
) -> Result<Value> {
    let line_id = id(line)?;
    ensure!(amount > Decimal::ZERO && amount.scale() <= 2);
    let from = at(&line["start_date"])?;
    let to = at(&line["end_date"])?;
    let (a, b) = dates.unwrap_or((from, to));
    ensure!(from <= a && b <= to);
    // Amount-only notes do not cancel a subscription quantity.
    Ok(
        json!({"id":format!("{note}_{line_id}"),"name":line["name"],"item_id":line["price"]["item"]["id"],
        "quantity":0,"amount":money(amount),"discounts":[],
        "start_time_inclusive":a,"end_time_exclusive":b}),
    )
}

#[derive(Default)]
struct Adjustments {
    discounts: BTreeMap<String, Value>,
    minimum: Decimal,
    maximum: Option<Value>,
}

fn invoice_discount(doc: &Value, effect: &Value) -> Value {
    let targets = array(&effect["applies_to_price_ids"]);
    let prices: Vec<_> = array(&doc["line_items"])
        .iter()
        .map(|l| &l["price"])
        .filter(|p| targets.contains(&p["id"]))
        .map(|p| json!({"id":p["id"],"name":p["name"]}))
        .collect();
    // The pinned shape only permits percentage. A fixed cap has no rate.
    json!({"discount_type":"percentage",
        "percentage_discount":effect.get("percentage_discount").cloned().unwrap_or(json!(0)),
        "amount_applied":"0.00","reason":effect["reason"],
        "applies_to_prices":(!targets.is_empty()).then_some(prices)})
}

// Undo invoice effects to get the note subtotal, then line effects to get
// the line subtotal. Neither changes the net amount used for capacity or tax.
fn credit_adjustments(
    doc: &Value,
    line: &Value,
    remaining: &Remaining,
    credit: &mut Value,
    adjustments: &mut Adjustments,
    journal: &mut BTreeMap<String, Value>,
) -> Result<Decimal> {
    let net = number(&credit["amount"])?;
    let effects = array(&line["adjustments"]);
    if effects.is_empty()
        || !line["price"]["conversion_rate"].is_null()
        || !line["price"]["conversion_rate_config"].is_null()
        || !number(&line["credits_applied"])?.is_zero()
        || !number(&line["partially_invoiced_amount"])?.is_zero()
    {
        // Keep any gross service valuation supplied by the terms engine.
        if credit["subtotal"].is_null() {
            credit["subtotal"] = credit["amount"].clone();
        }
        return number(&credit["subtotal"]);
    }
    let mut subtotal = net;
    let mut line_delta = Decimal::ZERO;
    let mut line_discounts = vec![];
    let mut parts = json!({});
    for effect in effects {
        let key = id(effect)?;
        let posted = number(&effect["amount"])?;
        let used = remaining.credited.get(key).copied().unwrap_or_default();
        let available = (posted.abs() - used).max(Decimal::ZERO);
        let kind = effect["adjustment_type"].as_str().context("adjustment")?;
        let invoice = effect["is_invoice_level"] == true;
        // A flat invoice coupon can greatly exceed the remaining charge.
        // Preserve the independently prorated gross of an advance correction
        // instead of amplifying a rounding cent in its net service amount.
        let part = if invoice
            && kind == "amount_discount"
            && effects.len() == 1
            && net < remaining.net
            && !credit["subtotal"].is_null()
        {
            (number(&credit["subtotal"])? - net).clamp(Decimal::ZERO, available)
        } else {
            share(available, net, remaining.net)?
        };
        parts[key] = json!(money(part));
        let reversal = if posted > Decimal::ZERO { -part } else { part };
        if !invoice {
            line_delta = line_delta
                .checked_add(reversal)
                .context("line adjustment")?;
            if kind.ends_with("_discount") {
                let percent = kind == "percentage_discount";
                line_discounts.push(json!({
                    "id":key,"discount_type":if percent {"percentage"} else {"amount"},
                    "percentage_discount":if percent {effect["percentage_discount"].clone()} else {json!(0)},
                    "amount_discount":effect["amount_discount"],"amount_applied":money(part),
                    "reason":effect["reason"],"applies_to_price_ids":array(&effect["applies_to_price_ids"])
                }));
            }
            continue;
        }
        subtotal = subtotal.checked_add(reversal).context("subtotal")?;
        let row = match kind {
            "minimum" => {
                adjustments.minimum = adjustments.minimum.checked_add(part).context("minimum")?;
                continue;
            }
            "maximum" if !part.is_zero() => adjustments
                .maximum
                .get_or_insert_with(|| invoice_discount(doc, effect)),
            "percentage_discount" => adjustments
                .discounts
                .entry(key.to_owned())
                .or_insert_with(|| invoice_discount(doc, effect)),
            _ => continue,
        };
        row["amount_applied"] = json!(money(
            number(&row["amount_applied"])?
                .checked_add(part)
                .context("discount")?
        ));
    }
    credit["subtotal"] = json!(money(
        subtotal.checked_add(line_delta).context("line subtotal")?
    ));
    credit["discounts"] = Value::Array(line_discounts);
    journal.insert(format!("payments.effects.{}", id(credit)?), parts);
    Ok(subtotal)
}

fn create(s: &mut State, body: &Value) -> Result<Value> {
    let items = array(&body["line_items"]);
    let doc = source(s, &items.first().context("line")?["invoice_line_item_id"])?;
    let i = id(&doc)?.to_owned();
    let payer = owner(s, &doc)?;
    let cal = calendar(&payer)?;
    let global = period(&cal, body)?;
    let individual = period(&cal, &items[0])?.is_some();
    ensure!(!individual || global.is_none());
    let note = s.allocate("cn")?;
    let mut seen = BTreeSet::new();
    let mut lines = vec![];
    for item in items {
        let line_id = item["invoice_line_item_id"].as_str().context("line id")?;
        ensure!(seen.insert(line_id));
        let dates = period(&cal, item)?;
        ensure!(individual == dates.is_some());
        let line = array(&doc["line_items"])
            .iter()
            .find(|l| l["id"] == line_id)
            .context("cross-invoice")?;
        let raw = item["amount"].as_str().context("amount")?;
        ensure!(!raw.contains('_'));
        let amount = Decimal::from_str_exact(raw)?.normalize();
        lines.push(credit_line(line, amount, &note, dates.or(global))?);
    }
    let reason = match body["reason"].as_str() {
        Some("duplicate") => "Duplicate",
        Some("fraudulent") => "Fraudulent",
        Some("order_change") => "Order change",
        Some("product_unsatisfactory") => "Product unsatisfactory",
        _ => anyhow::bail!("reason"),
    };
    let refund = doc["status"] == "paid";
    let mut n = json!({"id":note,"credit_note_number":format!("TEST-{note}"),
        "type":if refund{"refund"}else{"adjustment"},"reason":reason,"memo":body["memo"],"voided_at":null,
        "invoice_id":i,"created_at":s.now(),"customer":doc["customer"],
        "billing_entity_id":doc["billing_entity_id"],"line_items":lines,"credit_note_pdf":pdf(s)?});
    let mut journal = BTreeMap::new();
    price_correction(s, &doc, &mut n, &[], &mut journal)?;
    apply(s, n.clone(), true)?;
    s.resources.extend(journal);
    Ok(n)
}

// Share the original postings across manual notes and automatic corrections.
// A preview can contain several notes against the same issued line.
pub(crate) fn price_correction(
    s: &State,
    doc: &Value,
    n: &mut Value,
    projected: &[Value],
    journal: &mut BTreeMap<String, Value>,
) -> Result<()> {
    let prior = s
        .resources
        .iter()
        .filter(|(k, _)| k.starts_with(NOTES))
        .map(|(_, n)| n)
        .chain(projected)
        .filter(|n| n["invoice_id"] == doc["id"] && n["voided_at"].is_null())
        .collect::<Vec<_>>();
    let mut capacity = number(&doc["total"])?;
    for previous in &prior {
        capacity = capacity
            .checked_sub(number(&previous["total"])?)
            .context("capacity")?;
    }
    let prefix = format!("{}_", id(n)?);
    let mut adjustments = Adjustments::default();
    let mut subtotal = Decimal::ZERO;
    let mut total = Decimal::ZERO;
    for item in n["line_items"].as_array_mut().context("lines")? {
        let source = id(item)?.strip_prefix(&prefix).context("credit line")?;
        let line = array(&doc["line_items"])
            .iter()
            .find(|l| l["id"] == source)
            .context("source line")?;
        let left = remaining(s, line, &prior, journal)?;
        let amount = number(&item["amount"])?;
        ensure!(amount > Decimal::ZERO && amount <= left.net);
        let base = credit_adjustments(doc, line, &left, item, &mut adjustments, journal)?;
        subtotal = subtotal.checked_add(base).context("subtotal")?;
        total = total.checked_add(amount).context("total")?;
        let mut taxes = left.taxes;
        for tax in &mut taxes {
            let allocation = share(number(&tax["amount"])?, amount, left.net)?;
            tax["amount"] = json!(money(allocation));
            total = total.checked_add(allocation).context("tax")?;
        }
        item["tax_amounts"] = Value::Array(taxes);
        ensure!(total <= capacity);
    }
    n["total"] = json!(money(total));
    n["subtotal"] = json!(money(subtotal));
    n["discounts"] = Value::Array(adjustments.discounts.into_values().collect());
    n["minimum_amount_refunded"] =
        json!((!adjustments.minimum.is_zero()).then(|| money(adjustments.minimum)));
    n["maximum_amount_adjustment"] = adjustments.maximum.unwrap_or(Value::Null);
    Ok(())
}

pub(crate) fn apply(s: &mut State, n: Value, manual: bool) -> Result<()> {
    let note = id(&n)?;
    let i = n["invoice_id"].as_str().context("invoice")?;
    ensure!(
        !s.resources.contains_key(&note_key(note))
            && !s.resources.contains_key(&format!("payments.pending.{i}"))
    );
    let mut doc = s.resources.get(&key(i)).context("invoice")?.clone();
    let mut left = number(&doc["total"])?;
    for prior in array(&doc["credit_notes"])
        .iter()
        .filter(|n| n["voided_at"].is_null())
    {
        left = left
            .checked_sub(number(&prior["total"])?)
            .context("capacity")?;
    }
    let total = number(&n["total"])?;
    ensure!(total > Decimal::ZERO && total <= left);
    tax::reverse(s, &doc, Some(&n))?;
    record(s, &mut doc, &n)?;
    if n["type"] == "refund" {
        ledger::credit_invoice(s, id(&doc["customer"])?, i, note, total)?;
    } else {
        reapply(s, &mut doc, manual)?;
    }
    s.resources.insert(key(i), doc);
    Ok(())
}

fn record(s: &mut State, doc: &mut Value, n: &Value) -> Result<()> {
    let note = id(n)?;
    let mut summary = json!({});
    for f in [
        "id",
        "credit_note_number",
        "total",
        "type",
        "memo",
        "reason",
        "voided_at",
    ] {
        summary[f] = n[f].clone();
    }
    doc["credit_notes"]
        .as_array_mut()
        .context("summaries")?
        .push(summary);
    crate::webhooks::publish(
        s,
        note,
        "credit_note.issued",
        json!({"credit_note":n,"properties":{}}),
    )?;
    s.resources.insert(note_key(note), n.clone());
    Ok(())
}

// The caller holds an open ledger book, so it must post the refund itself.
// Respect previous manual notes and retain the original purchase evidence.
pub(crate) fn refund_purchase(s: &mut State, doc: &mut Value) -> Result<Option<(String, Decimal)>> {
    let i = id(doc)?.to_owned();
    let mut left = number(&doc["total"])?;
    let mut credits = vec![];
    for prior in array(&doc["credit_notes"])
        .iter()
        .filter(|n| n["voided_at"].is_null())
    {
        credits.push(
            s.resources
                .get(&note_key(id(prior)?))
                .context("purchase note")?,
        );
        left = left
            .checked_sub(number(&prior["total"])?)
            .context("purchase credit")?;
    }
    if left.is_zero() {
        return Ok(None);
    }
    ensure!(left > Decimal::ZERO);
    let line = &doc["line_items"][0];
    let (net, taxes) = if line.is_null() {
        // Historical manual purchases had no lines and no calculated tax.
        (left, vec![])
    } else {
        let remaining = remaining(s, line, &credits, &BTreeMap::new())?;
        let mut total = remaining.net;
        for tax in &remaining.taxes {
            total = total
                .checked_add(number(&tax["amount"])?)
                .context("purchase tax")?;
        }
        ensure!(total == left);
        (remaining.net, remaining.taxes)
    };
    let note = s.allocate("cn")?;
    let amount = money(net);
    let data = s
        .resources
        .get(&format!("ledger.purchase.{i}"))
        .context("purchase")?;
    let line_id = line["id"].as_str().unwrap_or(&i);
    let n = json!({"id":note,"credit_note_number":format!("TEST-{note}"),"invoice_id":i,
        "type":"refund","reason":"Order change","memo":null,"created_at":s.now(),"voided_at":null,
        "subtotal":amount,"total":money(left),"discounts":[],"customer":doc["customer"],"billing_entity_id":doc["billing_entity_id"],
        "credit_note_pdf":null,"minimum_amount_refunded":null,"maximum_amount_adjustment":null,
        "line_items":[{"id":format!("{note}_{line_id}"),"amount":amount,"subtotal":amount,
        "item_id":line["price"]["item"]["id"].as_str().unwrap_or(data["item_id"].as_str().unwrap_or("Credits")),
        "name":line["name"].as_str().unwrap_or("Credits"),"quantity":0,"tax_amounts":taxes,"discounts":[],
        "start_time_inclusive":line["start_date"],"end_time_exclusive":line["end_date"]}]});
    tax::reverse(s, doc, Some(&n))?;
    record(s, doc, &n)?;
    Ok(Some((note, left)))
}

fn reapply(s: &mut State, doc: &mut Value, manual: bool) -> Result<()> {
    let i = id(doc)?.to_owned();
    let customer = id(&doc["customer"])?.to_owned();
    let mut net = number(&doc["total"])?;
    for n in array(&doc["credit_notes"])
        .iter()
        .filter(|n| n["voided_at"].is_null() && n["type"] == "adjustment")
    {
        net -= number(&n["total"])?;
    }
    let used = applied_cash(doc)?;
    let balance = number(&owner(s, doc)?["balance"])?;
    // Never consume unrelated cash deposited since the original issue.
    let cap = format!("payments.applied.{i}");
    let mut next = s
        .resources
        .get(&cap)
        .map(number)
        .transpose()?
        .unwrap_or(used)
        .min(net);
    if next > Decimal::ZERO {
        // Some of a previous release may have paid a different invoice.
        // Limit the new debit to available cash after undoing this application.
        let available = balance.checked_add(used).context("cash overflow")?;
        next = next.min(available.max(Decimal::ZERO));
    }
    let due = net - next;
    if due > Decimal::ZERO && doc["status"] == "paid" {
        ledger::reopen_funding(s, &i)?;
    }
    s.resources.entry(cap).or_insert_with(|| json!(money(used)));
    let rows = doc["customer_balance_transactions"]
        .as_array_mut()
        .context("balance history")?;
    // Manual notes expose both linked rows. For automatic corrections
    // preserve the ledger's single application if nothing moved.
    for delta in [used, -next] {
        if !delta.is_zero() && (next != used || manual) {
            rows.push(ledger::checkout_cash(
                s,
                &customer,
                delta,
                Some(&i),
                Value::Null,
            )?);
        }
    }
    doc["amount_due"] = json!(money(due));
    if due.is_zero() {
        paid_without_collection(s, doc)?;
    } else {
        doc["status"] = json!("issued");
        doc["paid_at"] = Value::Null;
    }
    let archive = s.allocate("prior_pdf")?;
    s.resources.insert(
        format!("payments.archive.{archive}"),
        doc["invoice_pdf"].clone(),
    );
    doc["invoice_pdf"] = pdf(s)?;
    Ok(())
}

/// Dashboard-only operation for an unpaid bill or a bill fully covered by notes.
pub fn void_adjustment(s: &mut State, note: &str) -> Result<()> {
    let mut n = s.resources.get(&note_key(note)).context("note")?.clone();
    ensure!(n["type"] == "adjustment" && n["voided_at"].is_null());
    let i = n["invoice_id"].as_str().context("invoice")?.to_owned();
    ensure!(!crate::providers::external_accepted(s, &i)?);
    let mut doc = s.resources.get(&key(&i)).context("invoice")?.clone();
    ensure!(!s.resources.contains_key(&format!("payments.pending.{i}")));
    ensure!(
        doc["status"] == "issued"
            || (doc["status"] == "paid"
                && doc["payment_received_at"].is_null()
                && !array(&doc["credit_notes"])
                    .iter()
                    .any(|n| n["type"] == "refund"))
    );
    n["voided_at"] = json!(s.now());
    let summary = doc["credit_notes"]
        .as_array_mut()
        .context("summaries")?
        .iter_mut()
        .find(|a| a["id"] == note)
        .context("note")?;
    summary["voided_at"] = n["voided_at"].clone();
    let was_paid = doc["status"] == "paid";
    reapply(s, &mut doc, true)?;
    if was_paid && doc["status"] == "issued" {
        crate::providers::reopened(s, &i)?;
    }
    tax::void_credit(s, &n)?;
    crate::webhooks::publish(
        s,
        note,
        "credit_note.marked_as_void",
        json!({"credit_note":n,"properties":{}}),
    )?;
    s.resources.insert(key(&i), doc);
    s.resources.insert(note_key(note), n);
    Ok(())
}
