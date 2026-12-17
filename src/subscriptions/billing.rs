//! Billing receives both snapshots inside the terms transaction. The synthetic
//! adapter only checks correction fixtures and computes unposted unit deltas.
use super::*;
use crate::rating::{self, Amount};
use anyhow::ensure;
use rust_decimal::Decimal;
use std::str::FromStr;

/// Each increase opens a separate charge. A decrease removes the same
/// fraction of every open charge from that day onward.
#[derive(Clone)]
pub(crate) struct AdvanceService {
    pub remaining: Amount,
    pub served_days: Amount,
}

pub(crate) fn advance_service(
    cal: &Calendar,
    p: &Interval,
    start: Instant,
    end: Instant,
    now: Instant,
) -> Result<AdvanceService> {
    let until = cal.date(end)?;
    let mut remaining = Amount::from_integer(1.into());
    let mut served_days = Amount::from_integer((until - cal.date(start)?).num_days().into());
    let mut last = rating::decimal(&fixture::quantity(p, start))?;
    for t in p
        .transitions
        .iter()
        .filter(|t| start < t.effective_date && t.effective_date < end && t.effective_date <= now)
    {
        let next = rating::decimal(&t.quantity)?;
        if next < last {
            let removed = &remaining * (&last - &next) / &last;
            remaining -= &removed;
            let days = (until - cal.date(t.effective_date)?).num_days();
            served_days -= removed * num_bigint::BigInt::from(days);
        }
        last = next;
    }
    Ok(AdvanceService {
        remaining,
        served_days,
    })
}

/// A native trial has one discount across the entire usage invoice, even
/// when its prices have different regular cadences. The private fixture
/// uses zero or a missing cap for a full waiver.
pub(crate) struct TrialDiscount {
    pub maximum: Option<Amount>,
    pub fraction: Amount,
}

pub(crate) fn trial_discount(costs: &Value, plan: &Value, total: &Amount) -> Result<TrialDiscount> {
    let caps = &costs["trial_maximums"];
    let maximum = ["id", "external_plan_id"]
        .iter()
        .find_map(|field| plan[*field].as_str().and_then(|id| caps.get(id)))
        .or_else(|| costs.get("trial_maximum"))
        .map(rating::decimal)
        .transpose()?
        .filter(|cap| cap > &Amount::default());
    let fraction = match &maximum {
        Some(cap) if total > cap => cap / total,
        _ => Amount::from_integer(1.into()),
    };
    Ok(TrialDiscount { maximum, fraction })
}

pub trait Billing {
    fn reconcile(
        &self,
        state: &mut State,
        before: Option<&Subscription>,
        after: &Subscription,
        allow_corrections: bool,
    ) -> Result<()>;
}

pub struct Offline<'a>(pub &'a Value);

/// Service cutoff and invoice date for the next arrears installment.
pub(crate) fn arrears_cut(
    sub: &Subscription,
    cal: &Calendar,
    p: &Interval,
    from: Instant,
    cycle_end: Instant,
) -> Result<(Instant, Instant)> {
    let end = p.end.map_or(cycle_end, |t| t.min(cycle_end));
    let config = &p.price["invoicing_cycle_configuration"];
    let cut = if config.is_null() || p.price["cadence"] == "one_time" || p.trial {
        end
    } else {
        cal.period(p.anchor, Cycle::from_config(config)?, from)?
            .1
            .min(end)
    };
    Ok((cut, arrears_date(sub, p, cut, cycle_end)?))
}

/// Only the final service cut can defer. Read the subscription's invoice
/// schedule just inside service so an end exactly on a cut keeps that cut.
/// The pricing cycle may span several scheduled invoices.
pub(crate) fn arrears_date(
    sub: &Subscription,
    p: &Interval,
    cut: Instant,
    cycle_end: Instant,
) -> Result<Instant> {
    if p.options["can_defer_billing"] == true
        && p.end == Some(cut)
        && cut < cycle_end
        && sub.end != Some(cut)
    {
        let last = cut - chrono::TimeDelta::nanoseconds(1);
        Ok(sub.term(last, true)?.1.min(cycle_end))
    } else {
        Ok(cut)
    }
}

/// Empty metrics, personal coverage and currency filters can all remove a
/// usage price from a projection without removing it from the document.
pub(crate) fn arrears_on_invoice<'a>(
    sub: &'a Subscription,
    cal: &Calendar,
    fee: &Interval,
    date: Instant,
) -> Result<Vec<&'a Interval>> {
    let mut closing = Vec::new();
    for p in sub.intervals.iter().filter(|p| {
        !p.price.is_null()
            && p.price["billing_mode"] != "in_advance"
            && p.price["credit_allocation"].is_null()
            && p.start < date
            && p.trial == fee.trial
            && sub.index(p.start) == sub.index(fee.start)
            && sub.phase(p.start).start == sub.phase(fee.start).start
    }) {
        // Look inside the closing service interval, including deferred cuts.
        let end = p.end.map_or(date, |t| t.min(date));
        if end <= p.start {
            continue;
        }
        let from = end - chrono::TimeDelta::nanoseconds(1);
        let hi = if p.price["cadence"] == "one_time" || p.trial {
            p.end.unwrap_or(p.start)
        } else {
            cal.period(
                p.anchor,
                Cycle::from_config(&p.price["billing_cycle_configuration"])?,
                from,
            )?
            .1
        };
        if arrears_cut(sub, cal, p, from, hi)?.1 == date {
            closing.push(p);
        }
    }
    Ok(closing)
}

/// An invoice with both fee types can qualify at either endpoint.
pub fn applies_on_invoice(adjustment: &Interval, prices: &[Interval], date: Instant) -> bool {
    prices.iter().any(|p| {
        adjustment.applies(p)
            && if p.price["billing_mode"] == "in_advance" {
                adjustment.contains(date)
            } else {
                date > adjustment.start && adjustment.end.is_none_or(|end| date <= end)
            }
    })
}

impl Billing for Offline<'_> {
    fn reconcile(
        &self,
        state: &mut State,
        before: Option<&Subscription>,
        after: &Subscription,
        allow_corrections: bool,
    ) -> Result<()> {
        ensure!(
            allow_corrections || self.0["requires_correction"] != true,
            "correction blocked"
        );
        crate::licenses::validate_terms(state, after)?;
        crate::ledger::validate_allocation_terms(state, after, allow_corrections)?;
        let deltas = unit_deltas(after)?;
        if let Some(end) = after.end
            && let Some(previous) = before
            && previous.end != after.end
            && end <= state.now()
        {
            if let Some(paid) = self.0["last_paid_at"].as_str() {
                let paid = paid.parse::<Instant>()?;
                ensure!(end > paid || paid > state.now(), "intervening paid invoice");
            }
            if self.0["balance_eligible"] == false && end == state.now() {
                ensure!(
                    !deltas.iter().any(|d| d["effective_date"] == json!(end)
                        && d["billing_mode"] == "in_advance"
                        && d["amount"].as_str().is_some_and(|s| s.starts_with('-'))),
                    "advance refund unavailable"
                );
            }
        }
        Ok(())
    }
}

fn decimal(v: &Value) -> Result<Decimal> {
    Ok(Decimal::from_str(&v.to_string())?)
}

fn discounted_units(
    s: &Subscription,
    p: &Interval,
    at: Instant,
    units: Decimal,
) -> Result<Decimal> {
    let mut net = units;
    for a in s.intervals.iter().filter(|a| {
        a.adjustment["adjustment_type"] == "percentage_discount" && a.applies(p) && a.contains(at)
    }) {
        let factor = Decimal::ONE
            .checked_sub(decimal(&a.adjustment["percentage_discount"])?)
            .context("discount")?;
        net = net.checked_mul(factor).context("discount")?;
    }
    Ok(net)
}

/// The amount remains unrounded. Only a posting layer should round to a
/// currency's precision. A cut at a regular boundary needs no compensating line.
pub fn unit_deltas(s: &Subscription) -> Result<Vec<Value>> {
    let cal = Calendar::new(&s.zone)?;
    let mut result = vec![];
    for p in s.intervals.iter().filter(|p| {
        p.fixed()
            && p.price["model_type"] == "unit"
            && p.price["cadence"] != "one_time"
            && p.price["credit_allocation"].is_null()
    }) {
        let cycle = Cycle::from_config(&p.price["billing_cycle_configuration"])?;
        let rate = Decimal::from_str(
            p.price["unit_config"]["unit_amount"]
                .as_str()
                .context("rate")?,
        )?;
        let mut previous = Decimal::ZERO;
        let mut paid_units = Decimal::ZERO;
        let mut paid_cycle = None;
        let cuts = std::iter::once((p.start, p.quantity()))
            .chain(
                p.transitions
                    .iter()
                    .map(|t| (t.effective_date, t.quantity.clone())),
            )
            .chain(p.end.map(|end| (end, json!(0))));
        for (at, q) in cuts {
            let next = decimal(&q)?;
            let (start, end) = cal.period(p.anchor, cycle, at)?;
            let remaining = (cal.date(end)? - cal.date(at)?).num_days();
            let days = (cal.date(end)? - cal.date(start)?).num_days();
            let delta = next.checked_sub(previous).context("quantity")?;
            // Reverse the basis charged at renewal and each increase, even if
            // a discount has since expired or was truncated by cancellation.
            let net = if p.price["billing_mode"] == "in_advance" {
                if paid_cycle != Some(start) {
                    paid_units = discounted_units(s, p, start, previous)?;
                    paid_cycle = Some(start);
                }
                let change = if delta < Decimal::ZERO {
                    if next.is_zero() {
                        -paid_units
                    } else {
                        paid_units
                            .checked_mul(delta)
                            .and_then(|v| v.checked_div(previous))
                            .context("quantity reduction")?
                    }
                } else {
                    discounted_units(s, p, at, delta)?
                };
                paid_units = paid_units.checked_add(change).context("quantity")?;
                change
            } else {
                discounted_units(s, p, at, delta)?
            };
            previous = next;
            if at == start || delta.is_zero() {
                continue;
            }
            let amount = rate
                .checked_mul(net)
                .and_then(|v| v.checked_mul(Decimal::from(remaining)))
                .and_then(|v| v.checked_div(Decimal::from(days)))
                .context("proration")?;
            result.push(json!({"price_interval_id":p.id,"effective_date":at,"days":remaining,"cycle_days":days,
                "amount":amount.normalize().to_string(),"billing_mode":p.price["billing_mode"]}));
        }
    }
    Ok(result)
}
