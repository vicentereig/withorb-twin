//! Synthetic changed resources for fixed advance fees. The full invoice
//! lifecycle and provider integration belong to the billing domain.
use super::*;
use crate::rating::{self, Amount, Line};
use rust_decimal::{Decimal, RoundingStrategy};
use std::{collections::BTreeMap, str::FromStr};
pub fn money(d: Decimal) -> String {
    format!(
        "{:.2}",
        d.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
    )
}
pub fn number(v: &Value) -> Result<Decimal> {
    Ok(Decimal::from_str(v.as_str().context("amount")?)?)
}
pub(crate) fn quantity(p: &Interval, at: Instant) -> Value {
    if !p.contains(at) {
        return json!(0);
    }
    p.transitions
        .iter()
        .rev()
        .find(|t| t.effective_date <= at)
        .map_or_else(|| p.quantity(), |t| t.quantity.clone())
}
fn array(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn decimal(d: &Amount) -> Result<Decimal> {
    number(&json!(rating::display(d)))
}

pub fn requires_correction(charges: &Value) -> bool {
    !array(&charges["created_credit_notes"]).is_empty()
        || !array(&charges["voided_invoices"]).is_empty()
}

/// Fixture lines include the interval ID. Matching only by catalog price
/// could select a different period or another interval reusing that price.
pub(crate) fn invoice_lines<'a>(
    state: &'a State,
    subscription: &str,
    p: &Interval,
    at: Instant,
) -> Vec<(&'a Value, &'a Value)> {
    let suffix = format!("_{}", p.id);
    state
        .resources
        .iter()
        .filter(|(key, doc)| {
            key.starts_with("customer.invoice.")
                && doc["status"] != "void"
                && doc["subscription"]["id"] == subscription
        })
        .filter_map(|(_, doc)| {
            let line = array(&doc["line_items"]).iter().find(|line| {
                line["id"].as_str().is_some_and(|id| id.ends_with(&suffix))
                    && line["start_date"]
                        .as_str()
                        .and_then(|t| t.parse::<Instant>().ok())
                        .is_some_and(|t| t <= at)
                    && (p.price["cadence"] == "one_time"
                        || line["end_date"]
                            .as_str()
                            .and_then(|t| t.parse::<Instant>().ok())
                            .is_some_and(|t| at < t))
            })?;
            Some((doc, line))
        })
        .collect()
}

pub(crate) fn finalized(doc: &Value) -> bool {
    matches!(doc["status"].as_str(), Some("issued" | "paid" | "synced"))
}

pub(crate) struct Basis<'a> {
    pub(crate) invoice: &'a Value,
    pub(crate) line: &'a Value,
    pub(crate) available_units: Amount,
    pub(crate) unit_days: Option<Amount>,
    pub(crate) rated_basis: Option<&'a Value>,
    pub(crate) opening: Amount,
    pub(crate) credited: Amount,
    pub(crate) credited_subtotal: Amount,
    latest_credit: Option<Instant>,
    pub(crate) limit: Amount,
    pub(crate) invoice_left: Amount,
}

impl<'a> Basis<'a> {
    pub(crate) fn new(
        state: &'a State,
        projected: &[Value],
        invoice: &'a Value,
        line: &'a Value,
        p: &Interval,
    ) -> Result<Self> {
        let basis = crate::invoices::advance_basis(state, invoice, p);
        let mut available_units =
            rating::decimal(basis.map_or(&line["quantity"], |b| &b["units"]))?;
        let unit_days = basis
            .and_then(|b| b.get("unit_days"))
            .map(rating::decimal)
            .transpose()?;
        let mut invoice_left = rating::decimal(&invoice["total"])?;
        let mut opening = rating::decimal(&line["quantity"])?;
        let mut credited = Amount::default();
        let mut credited_subtotal = Amount::default();
        let mut latest_credit = None;
        let suffix = format!("_{}", line["id"].as_str().context("line id")?);
        // Earlier notes in this same preview share the cap with persisted
        // notes. Legacy notes without lines still consume invoice capacity.
        let prior = state
            .resources
            .iter()
            .filter(|(k, _)| k.starts_with("terms.credit_note."))
            .map(|(_, note)| note)
            .chain(projected);
        for note in prior.filter(|n| n["invoice_id"] == invoice["id"] && n["voided_at"].is_null()) {
            invoice_left -= rating::decimal(&note["total"])?;
            for item in array(&note["line_items"]) {
                if item["id"].as_str().is_some_and(|id| id.ends_with(&suffix)) {
                    credited += rating::decimal(&item["amount"])?;
                    credited_subtotal += rating::decimal(&item["subtotal"])?;
                    let units = rating::decimal(&item["quantity"])?;
                    available_units -= &units;
                    let from = &item["start_time_inclusive"];
                    if from == &line["start_date"] {
                        // Same-instant changes are already in the opening terms.
                        opening -= units;
                    }
                    latest_credit =
                        latest_credit.max(Some(from.as_str().context("credit start")?.parse()?));
                }
            }
        }
        let line_left = rating::decimal(&line["amount"])? - &credited;
        Ok(Self {
            invoice,
            line,
            available_units: available_units.max(Amount::default()),
            unit_days,
            rated_basis: basis.filter(|b| b.get("value_days").is_some()),
            opening,
            credited,
            credited_subtotal,
            latest_credit,
            limit: line_left.min(invoice_left.clone()),
            invoice_left,
        })
    }

    fn creditable(&self, reconcile: bool) -> bool {
        finalized(self.invoice)
            && (reconcile || self.available_units > Amount::default())
            && self.limit > Amount::default()
    }

    // A reduced draft or a note effective after the cutoff can include
    // service at several quantities. Even a line with no surviving units
    // may still have billed service between the cutoff and a later decrease.
    fn reconcile_at(&self, p: &Interval, at: Instant) -> bool {
        p.end == Some(at)
            && p.price["cadence"] != "one_time"
            && (self.unit_days.is_some() || self.latest_credit.is_some_and(|from| from > at))
    }
}

/// A missing renewal is different from a draft or an exhausted charge.
pub(super) fn issued_fee(
    state: &State,
    subscription: &str,
    p: &Interval,
    at: Instant,
) -> Result<Option<bool>> {
    let mut issued = None;
    for (doc, line) in invoice_lines(state, subscription, p, at) {
        if Basis::new(state, &[], doc, line, p)?.creditable(false) {
            return Ok(Some(true));
        }
        issued = Some(false);
    }
    Ok(issued)
}

pub(crate) struct Credit {
    pub(crate) invoice: Value,
    pub(crate) amount: Decimal,
    pub(crate) items: Vec<Value>,
}

/// Reverse the net charge actually billed, including its share of any flat
/// discount. An increase can have its own invoice and a shorter service window.
/// Return None only when the fixture has no document for this period.
fn invoice_credits(
    state: &State,
    projected: &[Value],
    s: &Subscription,
    p: &Interval,
    at: Instant,
    qty: &Amount,
    cal: &Calendar,
) -> Result<Option<Vec<Credit>>> {
    let bases = invoice_lines(state, &s.id, p, at)
        .into_iter()
        .map(|(doc, line)| Basis::new(state, projected, doc, line, p))
        .collect::<Result<Vec<_>>>()?;
    if bases.is_empty() {
        return Ok(None);
    }
    let units: Amount = bases.iter().map(|b| &b.available_units).sum();
    let mut credits = vec![];
    for basis in bases {
        let reconcile = basis.reconcile_at(p, at);
        if !basis.creditable(reconcile) {
            continue;
        }
        let line = basis.line;
        let quantity = rating::decimal(&line["quantity"])?;
        let mut removed = if reconcile {
            basis.opening
        } else {
            basis.available_units * qty.min(&units) / &units
        };
        let share = if p.price["cadence"] == "one_time" {
            &removed / quantity
        } else {
            let start = line["start_date"].as_str().context("start")?.parse()?;
            let end = cal.date(line["end_date"].as_str().context("end")?.parse()?)?;
            let days = (end - cal.date(start)?).num_days();
            let billed = basis
                .unit_days
                .unwrap_or_else(|| quantity * num_bigint::BigInt::from(days));
            anyhow::ensure!(billed > Amount::default(), "invoice service period");
            if reconcile {
                // Use the same retained service as a corrected draft. The
                // original billed denominator stays frozen through issue.
                let service = billing::advance_service(cal, p, start, at, at)?;
                let retained = &removed * service.served_days;
                removed *= service.remaining;
                (&billed - retained) / billed
            } else {
                &removed * num_bigint::BigInt::from((end - cal.date(at)?).num_days()) / billed
            }
        };
        let mut net = rating::decimal(&line["amount"])? * &share;
        let mut subtotal = rating::decimal(&line["subtotal"])? * share;
        if reconcile {
            // Subtract posted amounts, including their rounding, from the
            // cumulative credit. Ordinary decreases remain incremental.
            net -= basis.credited;
            subtotal -= basis.credited_subtotal;
        }
        if net <= Amount::default() {
            continue;
        }
        let amount = decimal(&net.min(basis.limit))?;
        let quantity: Value = serde_json::from_str(&rating::display(&removed))?;
        let subtotal = decimal(&subtotal.max(Amount::default()))?;
        let item = json!({"id":line["id"],"name":line["name"],"item_id":line["price"]["item"]["id"],
            "amount":money(amount),"subtotal":money(subtotal),"quantity":quantity,"discounts":[],"tax_amounts":[],
            "start_time_inclusive":at,"end_time_exclusive":line["end_date"]});
        credits.push(Credit {
            invoice: basis.invoice["id"].clone(),
            amount,
            items: vec![item],
        });
    }
    Ok(Some(credits))
}

struct Charge<'a> {
    interval: &'a Interval,
    line: Line<'a>,
    cycle_start: Instant,
    cycle_end: Instant,
}

pub(crate) fn append_credits(
    state: &mut State,
    s: &Subscription,
    customer: &Value,
    notes: &mut Vec<Value>,
    credits: Vec<Credit>,
) -> Result<()> {
    let now = state.now();
    for mut credit in credits {
        let amount = money(credit.amount);
        if amount == "0.00" {
            continue;
        }
        let id = state.allocate("cn")?;
        for item in &mut credit.items {
            item["id"] = json!(format!("{id}_{}", item["id"].as_str().context("line id")?));
        }
        let subtotal = credit
            .items
            .first()
            .map_or_else(|| json!(amount), |i| i["subtotal"].clone());
        notes.push(json!({"id":id,"created_at":now,"voided_at":null,"credit_note_number":id,"invoice_id":credit.invoice,
            "billing_entity_id":s.billing_entity_id,"memo":null,"reason":"Order change","type":"adjustment","subtotal":subtotal,
            "total":amount,"customer":customer,"credit_note_pdf":null,"minimum_amount_refunded":null,"maximum_amount_adjustment":null,"line_items":credit.items}));
    }
    Ok(())
}

fn advance_fee(p: &Interval, s: &Subscription) -> bool {
    p.fixed()
        && p.price["billing_mode"] == "in_advance"
        && p.price["currency"] == s.currency
        && p.price["credit_allocation"].is_null()
}

/// A recurring charge for these models depends on the entire quantity.
/// At a bulk threshold even the sign of a seat change can be misleading.
pub(crate) fn rated_advance(price: &Value) -> bool {
    price["billing_mode"] == "in_advance"
        && price["cadence"] != "one_time"
        && matches!(
            price["model_type"].as_str(),
            Some("tiered" | "bulk" | "package" | "tiered_package" | "package_with_allocation")
        )
}

fn prior_quantity(p: &Interval, at: Instant) -> Result<Amount> {
    let prior = at
        .checked_sub_signed(chrono::TimeDelta::nanoseconds(1))
        .map_or(json!(0), |t| quantity(p, t));
    rating::decimal(&prior)
}

/// A future charge replaces the full pending change. At the purchase
/// instant only the difference from the posted quantity is payable.
pub(crate) fn projected_quantities(
    cal: &Calendar,
    p: &Interval,
    old: Option<&Interval>,
    at: Instant,
    now: Instant,
) -> Result<(Amount, Amount)> {
    let from = if at > now {
        let cycle = Cycle::from_config(&p.price["billing_cycle_configuration"])?;
        if cal.period(p.anchor, cycle, at)?.0 == at {
            Amount::default()
        } else {
            prior_quantity(p, at)?
        }
    } else if let Some(old) = old {
        rating::decimal(&quantity(old, at))?
    } else {
        Amount::default()
    };
    Ok((from, rating::decimal(&quantity(p, at))?))
}

fn quantity_change(p: Option<&Interval>, at: Instant) -> Result<Amount> {
    let Some(p) = p else {
        return Ok(Amount::default());
    };
    Ok(rating::decimal(&quantity(p, at))? - prior_quantity(p, at)?)
}

pub(crate) type AdvanceCuts<'a> = Vec<(&'a Interval, Instant)>;

// An ordinary new cut still rounds its own incremental credit. Recompute
// net service when an effective transition changes in either direction.
// Removing an increase already removes its separately billed charge.
// Treating that removal as a new decrease also credits the opening seats.
fn rewritten(state: &State, old: &Interval, p: &Interval) -> Result<bool> {
    for t in old
        .transitions
        .iter()
        .filter(|t| t.effective_date <= state.now())
    {
        let at = t.effective_date;
        let prior = quantity_change(Some(old), at)?;
        if prior != Amount::default() && quantity_change(Some(p), at)? != prior {
            return Ok(true);
        }
    }
    Ok(false)
}

// Use the current timeline at execution, so unscheduled or superseded
// reductions cannot post against stale terms. The billed lines determine
// both the remaining service fraction and the amount still creditable.
pub(crate) fn scheduled_credits<'a>(
    state: &mut State,
    s: &'a Subscription,
    due: Option<Instant>,
    cuts: &mut AdvanceCuts<'a>,
) -> Result<(Vec<Value>, Option<Instant>)> {
    let cal = Calendar::new(&s.zone)?;
    let now = state.now();
    let mut next = None;
    let mut notes = Vec::new();
    for p in s
        .intervals
        .iter()
        .filter(|p| advance_fee(p, s) && p.price["cadence"] != "one_time")
    {
        for at in p.transitions.iter().map(|t| t.effective_date).chain(p.end) {
            if at < now || at == now && due != Some(now) {
                continue;
            }
            let rated = rated_advance(&p.price);
            let removed = if rated {
                rating::rate(&p.price, &prior_quantity(p, at)?)?
                    - rating::rate(&p.price, &rating::decimal(&quantity(p, at))?)?
            } else {
                -quantity_change(Some(p), at)?
            };
            if removed <= Amount::default() {
                continue;
            }
            if at > now {
                next = Some(next.map_or(at, |t: Instant| t.min(at)));
                break;
            }
            if rated || crate::invoices::has_correction(state, s, p, at) {
                cuts.push((p, at));
            } else if let Some(credits) = invoice_credits(state, &notes, s, p, at, &removed, &cal)?
            {
                let payer =
                    customers::resolve(state, s.customer["id"].as_str(), None).context("payer")?;
                let customer =
                    json!({"id":payer["id"],"external_customer_id":payer["external_customer_id"]});
                append_credits(state, s, &customer, &mut notes, credits)?;
            }
        }
    }
    Ok((notes, next))
}

pub fn project(
    state: &mut State,
    before: Option<&Subscription>,
    s: &Subscription,
    row: &Value,
) -> Result<Value> {
    project_checked(state, before, s, row, true, None)
}

pub(crate) fn project_checked<'a>(
    state: &mut State,
    before: Option<&Subscription>,
    s: &'a Subscription,
    row: &Value,
    allow_corrections: bool,
    mut changed: Option<&mut AdvanceCuts<'a>>,
) -> Result<Value> {
    let cal = Calendar::new(&s.zone)?;
    let now = state.now();
    let mut groups: BTreeMap<Instant, Vec<_>> = BTreeMap::new();
    let mut notes = vec![];
    let customer = json!({"id":s.customer["id"],"external_customer_id":row["customer"]["external_customer_id"]});
    let previous = before.map_or(&[][..], |b| b.intervals.as_slice());
    let mut ids = std::collections::BTreeSet::new();
    for p in s
        .intervals
        .iter()
        .chain(previous)
        .filter(|p| advance_fee(p, s))
    {
        if !ids.insert(&p.id) {
            continue;
        }
        let old = previous.iter().find(|q| q.id == p.id);
        let new = s.intervals.iter().find(|q| q.id == p.id);
        let rewrite = match (old, new) {
            (Some(old), Some(new)) => rewritten(state, old, new)?,
            _ => false,
        };
        let cuts = old
            .into_iter()
            .chain(new)
            .flat_map(|q| {
                std::iter::once(q.start)
                    .chain(q.transitions.iter().map(|t| t.effective_date))
                    .chain(q.end)
            })
            .collect::<std::collections::BTreeSet<_>>();
        let rated = rated_advance(&p.price);
        if rated && new.is_none() {
            // The invoice diff handles entirely removed intervals.
            continue;
        }
        for at in cuts {
            let change = quantity_change(new, at)?;
            let mut delta = &change - quantity_change(old, at)?;
            let mut price_delta = None;
            if rated {
                if delta == Amount::default()
                    && old.is_some_and(|o| quantity(o, at) == quantity(p, at))
                {
                    continue;
                }
                let (from, current) = projected_quantities(&cal, p, old, at, now)?;
                delta = &current - &from;
                price_delta =
                    Some(rating::rate(&p.price, &current)? - rating::rate(&p.price, &from)?);
            }
            let reduction = price_delta.as_ref().unwrap_or(&delta) < &Amount::default();
            // The invoice diff compares the complete corrected service once
            // per existing charge. Reversing a decrease is a positive delta
            // even though it does not open a new recurring schedule slot.
            if let (Some(cuts), Some(interval)) = (changed.as_deref_mut(), new)
                && old.is_some()
                && interval.price["cadence"] != "one_time"
                && (interval.start < at || rated && interval.start == at)
                && interval.end.is_none_or(|end| at <= end)
                && (rated || delta != Amount::default())
                && (at <= now || reduction && !allow_corrections)
                && (rated
                    || rewrite && at <= now
                    || crate::invoices::has_correction(state, s, interval, at))
            {
                cuts.push((interval, at));
                if reduction {
                    continue;
                }
            }
            // A future credit posts only at cutover. Reject scheduling it
            // when the request forbids correcting an existing charge.
            if reduction
                && at > now
                && !allow_corrections
                && p.price["cadence"] != "one_time"
                && let Some(credits) = invoice_credits(state, &notes, s, p, at, &(-&delta), &cal)?
            {
                anyhow::ensure!(
                    credits.iter().all(|c| money(c.amount) == "0.00"),
                    "scheduled credit disabled"
                );
            }
            if delta == Amount::default()
                || (reduction && (old.is_none() || at > now))
                || (!reduction && new.is_none_or(|q| !q.contains(at)))
            {
                continue;
            }
            let qty = if delta < Amount::default() {
                -delta
            } else {
                delta
            };
            let rate = if let Some(rate) = price_delta {
                if rate <= Amount::default() {
                    continue;
                }
                rate
            } else if let Ok(rate) = rating::rate(&p.price, &qty) {
                rate
            } else {
                continue;
            };
            let (start, end, fraction) = if p.price["cadence"] == "one_time" {
                (at, p.end.unwrap_or(at), Amount::from_integer(1.into()))
            } else {
                let (lo, hi) = cal.period(
                    p.anchor,
                    Cycle::from_config(&p.price["billing_cycle_configuration"])?,
                    at,
                )?;
                let days = (cal.date(hi)? - cal.date(lo)?).num_days();
                let remaining = (cal.date(hi)? - cal.date(at)?).num_days();
                if days <= 0 {
                    return Err(anyhow::anyhow!("billing_cycle"));
                }
                (lo, hi, Amount::new(remaining.into(), days.into()))
            };
            let line = Line::new(&p.price, qty, rate).prorate(fraction)?;
            if reduction {
                if at == start && old.is_some_and(|o| o.start < at) {
                    continue;
                }
                let credits = if let Some(credits) =
                    invoice_credits(state, &notes, s, p, at, &line.quantity, &cal)?
                {
                    credits
                } else {
                    // Renewal documents are not generated by this adapter.
                    let basis = old.map_or(start, |o| o.start.max(start));
                    let discounts = before
                        .into_iter()
                        .flat_map(|b| &b.intervals)
                        .filter(|a| {
                            a.adjustment["adjustment_type"] == "percentage_discount"
                                && a.applies(p)
                                && a.contains(basis)
                        })
                        .map(|a| a.adjustment.clone())
                        .collect::<Vec<_>>();
                    let credit = rating::adjust(vec![line], &discounts)?;
                    vec![Credit {
                        invoice: json!(format!("basis_{}", p.id)),
                        amount: decimal(&credit[0].adjusted_subtotal)?,
                        items: vec![],
                    }]
                };
                append_credits(state, s, &customer, &mut notes, credits)?;
            } else {
                groups.entry(at).or_default().push(Charge {
                    interval: p,
                    line,
                    cycle_start: start,
                    cycle_end: end,
                });
            }
        }
    }
    let mut invoices = vec![];
    for (at, group) in groups {
        let mut terms = vec![];
        for a in s
            .intervals
            .iter()
            .filter(|a| !a.adjustment.is_null() && a.contains(at))
        {
            let mut matching = group.iter().filter(|c| a.applies(c.interval)).peekable();
            if matching.peek().is_none() {
                continue;
            }
            // Resetting the anchor mid-cycle starts a full new fee. Conversely,
            // a monthly invoice boundary can fall inside an annual fee.
            // Repeat a flat discount only when both schedules roll over.
            let carried_amount = a.adjustment["adjustment_type"] == "amount_discount"
                && previous
                    .iter()
                    .any(|old| old.id == a.id && old.contains(at));
            if carried_amount
                && let Some(b) = before
                && (at <= b.start()
                    || !matching.any(|c| c.cycle_start == at)
                    || b.term(at - chrono::TimeDelta::nanoseconds(1), true)?.1 != at)
            {
                continue;
            }
            terms.push(a.adjustment.clone());
        }
        let raw = group.iter().map(|c| c.line.clone()).collect::<Vec<_>>();
        // Unsupported mixed adjustment scopes remain unposted. Never
        // present an undiscounted checkout total for unsupported terms.
        let lines = rating::adjust(raw, &terms)?;
        let mut subtotal = Decimal::ZERO;
        let mut total = Decimal::ZERO;
        let mut items = vec![];
        let id = state.allocate("inv")?;
        let mut last = at;
        for (charge, line) in group.into_iter().zip(lines) {
            let p = charge.interval;
            let end = charge.cycle_end;
            last = last.max(end);
            let gross = decimal(&line.subtotal)?;
            let net = decimal(&line.adjusted_subtotal)?;
            subtotal = subtotal.checked_add(gross).context("subtotal")?;
            total = total.checked_add(net).context("total")?;
            let qty: Value = serde_json::from_str(&rating::display(&line.quantity))
                .map_err(anyhow::Error::from)?;
            items.push(json!({"id":format!("{id}_{}",p.id),"amount":money(net),"subtotal":money(gross),"adjusted_subtotal":money(net),
                "start_date":at,"end_date":end,"quantity":qty,"name":p.price["name"],"price":p.price,"adjustments":[],"grouping":null,
                "partially_invoiced_amount":"0.00","credits_applied":"0.00","sub_line_items":[],"tax_amounts":[],
                "filter":p.options["filter"],"usage_customer_ids":p.options["usage_customer_ids"]}));
        }
        let mut invoice = json!({"id":id,"invoice_number":id,"metadata":{},"status":"draft","invoice_source":"subscription",
            "invoice_date":at,"created_at":now,"currency":s.currency,"service_period_start":at,"service_period_end":last,
            "customer":customer,"billing_entity_id":s.billing_entity_id,"subscription":{"id":s.id},
            "total":money(total),"amount_due":money(total),"subtotal":money(subtotal),"line_items":items,"hidden_line_item_count":0,
            "customer_balance_transactions":[],"credit_notes":[],"payment_attempts":[],"customer_tax_ids":[],"discounts":[],
            "auto_collection":{"enabled":row["auto_collection"],"num_attempts":0,"previously_attempted_at":null,"next_attempt_at":null},
            "will_auto_issue":row["auto_issuance"],"memo":row["default_invoice_memo"],"eligible_to_issue_at":at,
            "is_payable_now":at<=now && total>Decimal::ZERO});
        for key in [
            "paid_at",
            "issued_at",
            "voided_at",
            "scheduled_issue_at",
            "issue_failed_at",
            "sync_failed_at",
            "payment_failed_at",
            "payment_started_at",
            "due_date",
            "invoice_pdf",
            "shipping_address",
            "billing_address",
            "hosted_invoice_url",
            "customer_tax_id",
            "payment_received_at",
            "discount",
            "minimum",
            "minimum_amount",
            "maximum",
            "maximum_amount",
        ] {
            invoice[key] = Value::Null;
        }
        invoices.push(invoice);
    }
    Ok(
        json!({"created_invoices":invoices,"voided_invoices":[],"created_credit_notes":notes,"voided_credit_notes":[]}),
    )
}

/// Lookahead entries are projections. Only persist documents due now.
pub fn store(state: &mut State, resources: &Value) {
    for inv in array(&resources["created_invoices"]) {
        // Preserve a fully discounted basis. Otherwise a later reduction
        // could mistake it for a missing renewal and credit the gross fee.
        let free = inv["total"] == "0.00"
            && inv["invoice_date"]
                .as_str()
                .and_then(|t| t.parse::<Instant>().ok())
                .is_some_and(|at| at <= state.now());
        if inv["is_payable_now"] == true || free {
            let mut doc = inv.clone();
            if doc["status"] == "draft" && doc["will_auto_issue"] == true {
                doc["status"] = json!("issued");
                doc["issued_at"] = json!(state.now());
                doc["due_date"] = json!(state.now());
                if free {
                    doc["status"] = json!("paid");
                    doc["paid_at"] = json!(state.now());
                }
            }
            state.resources.insert(
                format!("customer.invoice.{}", doc["id"].as_str().unwrap()),
                doc,
            );
        }
    }
    for note in array(&resources["created_credit_notes"]) {
        state.resources.insert(
            format!("terms.credit_note.{}", note["id"].as_str().unwrap()),
            note.clone(),
        );
    }
}
