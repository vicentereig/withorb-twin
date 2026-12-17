//! Build the shared-credit demand from cumulative, post-license subtotals.
//! Day-to-day changes can be negative (volume pricing or distributed limits).
//! Unwind the most recent contributions to that price before spending again.
use super::*;
use crate::{
    licenses,
    rating::{self, Amount, Line},
    subscriptions::{
        Calendar, Cycle, Interval, Subscription,
        billing::{applies_on_invoice, arrears_cut, arrears_date, arrears_on_invoice},
    },
};
use chrono::TimeDelta;
use num_bigint::BigInt;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub(super) struct Demand {
    pub day: Instant,
    pub price: String,
    pub invoice: String,
    pub unit: String,
    pub item: String,
    pub amount: Decimal,
}

type Daily<'a> = BTreeMap<Instant, Vec<(&'a Interval, Amount, Amount)>>;

/// Intermediate invoices share a cumulative credit history. Split that
/// history at distinct closing bills, even within a single natural cycle.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct ArrearsPeriod {
    start: Instant,
    invoice_date: Instant,
}

impl ArrearsPeriod {
    pub(crate) fn new(
        sub: &Subscription,
        p: &Interval,
        (lo, hi): (Instant, Instant),
    ) -> Result<Self> {
        let end = p.end.map_or(hi, |t| t.min(hi));
        Ok(Self {
            start: lo
                .max(sub.assignments[sub.index(p.start)].start)
                .max(sub.phase(p.start).start),
            invoice_date: arrears_date(sub, p, end, hi)?,
        })
    }

    pub(crate) fn projection_id(self, sub: &Subscription) -> Result<String> {
        let digest = crate::fixture::sha256(&serde_json::to_vec(&(
            &sub.id,
            self.start,
            self.invoice_date,
        ))?);
        Ok(format!("usage_{}", &digest[..24]))
    }
}

fn cycle(cal: &Calendar, p: &Interval, at: Instant) -> Result<(Instant, Instant)> {
    if p.price["cadence"] == "one_time" {
        return Ok((p.start, p.end.unwrap_or(p.start)));
    }
    cal.period(
        p.anchor,
        Cycle::from_config(&p.price["billing_cycle_configuration"])?,
        at,
    )
}

fn amount(value: &Amount) -> Result<Decimal> {
    // Round the exact share once. A repeating fraction's display precision
    // can exceed Decimal's mantissa even for a small charge.
    let scale = BigInt::from(10).pow(10);
    let rounded = (value * &scale).round() / scale;
    Ok(Decimal::from_str_exact(&rating::display(&rounded))?.normalize())
}

pub(crate) fn service_line<'a>(
    cal: &Calendar,
    p: &'a Interval,
    start: Instant,
    end: Instant,
    quantity: Amount,
    cost: Amount,
) -> Result<Line<'a>> {
    let mut line = Line::new(&p.price, quantity, cost);
    if p.price["cadence"] == "one_time" {
        return Ok(line);
    }
    // The invoice start may already be clipped to the assignment. Recover
    // the full anchored period for the denominator, even on a short month.
    let from = start.max(p.start);
    let (lo, hi) = cycle(cal, p, from)?;
    let to = end.min(p.end.unwrap_or(hi)).min(hi);
    let days = (cal.date(hi)? - cal.date(lo)?).num_days();
    let served = (cal.date(to)? - cal.date(from)?).num_days();
    ensure!(days > 0 && (0..=days).contains(&served));
    let fraction = Amount::new(served.into(), days.into());
    if p.fixed() {
        // Quantity transitions already weight fixed fees by days served.
        // Only the adjustment limits still need this fraction.
        line.served_fraction = fraction;
        Ok(line)
    } else {
        line.prorate(fraction)
    }
}

pub(crate) struct FixedCharge {
    pub quantity: Amount,
    pub cost: Amount,
    // Preserve full quantities and service fractions for tier detail.
    pub tier_spans: Vec<(Amount, Amount)>,
}

pub(crate) fn fixed_charge(
    cal: &Calendar,
    p: &Interval,
    start: Instant,
    end: Instant,
    cycle: (Instant, Instant),
) -> Result<(Amount, Amount)> {
    let charge = fixed_charge_details(cal, p, start, end, cycle)?;
    Ok((charge.quantity, charge.cost))
}

pub(crate) fn fixed_charge_details(
    cal: &Calendar,
    p: &Interval,
    start: Instant,
    end: Instant,
    (lo, hi): (Instant, Instant),
) -> Result<FixedCharge> {
    let once = p.price["cadence"] == "one_time";
    let days = (cal.date(hi)? - cal.date(lo)?).num_days();
    ensure!(once || days > 0, "billing cycle");
    let mut charge = FixedCharge {
        quantity: Amount::default(),
        cost: Amount::default(),
        tier_spans: vec![],
    };
    let default = p.quantity();
    let initial = p
        .transitions
        .iter()
        .rev()
        .find(|t| t.effective_date <= start)
        .map_or(&default, |t| &t.quantity);
    let changes = p
        .transitions
        .iter()
        .filter(|t| start < t.effective_date && t.effective_date < end)
        .map(|t| (t.effective_date, &t.quantity));
    let mut spans = std::iter::once((start, initial)).chain(changes).peekable();
    while let Some((from, units)) = spans.next() {
        let q = rating::decimal(units)?;
        if once {
            charge.quantity += q;
            continue;
        }
        // Rate before proration. Averaging quantities first can select a
        // different bulk band, tier or number of whole packages.
        let cut = spans.peek().map_or(end, |(at, _)| *at);
        let served = (cal.date(cut)? - cal.date(from)?).num_days();
        ensure!((0..=days).contains(&served), "service days");
        let fraction = Amount::new(served.into(), days.into());
        charge.cost += rating::rate(&p.price, &q)? * &fraction;
        charge.quantity += &q * &fraction;
        if p.price["model_type"] == "tiered" {
            charge.tier_spans.push((q, fraction));
        }
    }
    if once {
        charge.cost = rating::rate(&p.price, &charge.quantity)?;
    }
    Ok(charge)
}

impl Account<'_> {
    pub(super) fn charges(
        &mut self,
        sub: &Subscription,
        metrics: &Value,
        demands: &mut Vec<Demand>,
        docs: &mut BTreeMap<String, Value>,
    ) -> Result<()> {
        let now = self.state.now();
        if sub.assignments.is_empty() {
            return Ok(());
        }
        if sub.start() > now {
            return self.schedule(&sub.currency, sub.start());
        }
        let cal = Calendar::new(&sub.zone)?;
        let mut periods = BTreeMap::<ArrearsPeriod, Daily>::new();
        let mut nonempty = BTreeSet::new();
        for c in licenses::for_ledger(self.state, sub, metrics)? {
            let p = sub
                .intervals
                .iter()
                .find(|p| p.id == c.interval_id)
                .context("price interval")?;
            if p.trial || p.price["billing_mode"] == "in_advance" {
                continue;
            }
            if c.gross == Amount::default() && c.quantity == Amount::default() {
                continue;
            }
            let period = ArrearsPeriod::new(sub, p, cycle(&cal, p, c.day.max(p.start))?)?;
            // Fully covered or waived usage is not an empty usage line.
            nonempty.insert((period, &p.id));
            let cost = c.uncovered();
            let quantity = c.uncovered_quantity();
            if cost == Amount::default() && quantity == Amount::default() {
                continue;
            }
            periods
                .entry(period)
                .or_default()
                .entry(c.day)
                .or_default()
                .push((p, quantity, cost));
        }
        // Fixed arrears and minimums without reports need their own wakeup.
        // Attribute both to the last service day, even at a midnight close.
        let minima: Vec<_> = sub
            .intervals
            .iter()
            .filter(|a| a.adjustment["adjustment_type"] == "minimum")
            .collect();
        for p in sub.intervals.iter().filter(|p| {
            !p.trial
                && p.price["billing_mode"] != "in_advance"
                && (p.fixed()
                    || p.price["price_type"] == "usage_price"
                        && minima.iter().any(|a| a.applies(p)))
        }) {
            let unit = p.price["currency"].as_str().context("unit")?;
            if !self.book.blocks.iter().any(|b| b.unit == unit) {
                continue;
            }
            let mut start = p.start;
            while p.contains(start) {
                let (lo, hi) = cycle(&cal, p, start)?;
                let once = p.price["cadence"] == "one_time";
                let end = hi.min(p.end.unwrap_or(hi));
                let period = ArrearsPeriod::new(sub, p, (lo, hi))?;
                if end > now {
                    // Keep waking through the start of a future minimum.
                    if p.fixed()
                        || minima
                            .iter()
                            .any(|a| a.applies(p) && a.end.is_none_or(|t| t >= period.invoice_date))
                    {
                        self.schedule(unit, end)?;
                    }
                    break;
                }
                let last = if once {
                    start
                } else {
                    end - TimeDelta::nanoseconds(1)
                };
                let charge = if p.fixed() {
                    Some(fixed_charge(&cal, p, start, end, (lo, hi))?)
                } else if !nonempty.contains(&(period, &p.id))
                    && minima.iter().any(|a| {
                        applies_on_invoice(a, std::slice::from_ref(p), period.invoice_date)
                    })
                {
                    // Supply the missing line to the same adjustment pass as
                    // reported usage, including pooled and prorated minimums.
                    Some((Amount::default(), Amount::default()))
                } else {
                    None
                };
                if let Some((qty, cost)) = charge {
                    periods
                        .entry(period)
                        .or_default()
                        .entry(cal.days(last, 0)?)
                        .or_default()
                        .push((p, qty, cost));
                }
                if once {
                    break;
                }
                ensure!(end > start);
                start = end;
            }
        }
        for (period, mut days) in periods {
            let start = period.start;
            let end = period.invoice_date;
            let id = period.projection_id(sub)?;
            // A new installment can reprice the accumulated usage even
            // without a new report. Revisit closed installments on their
            // last service day without synthesizing usage or a new price.
            let cumulative: BTreeMap<_, _> = days
                .values()
                .flatten()
                .filter(|(p, ..)| !p.fixed() && !p.price["invoicing_cycle_configuration"].is_null())
                .map(|&(p, ..)| (&p.id, p))
                .collect();
            for p in cumulative.into_values() {
                if !sub
                    .intervals
                    .iter()
                    .any(|a| !a.adjustment.is_null() && a.applies(p))
                {
                    continue;
                }
                let mut from = start.max(p.start);
                let hi = cycle(&cal, p, from)?.1;
                while p.contains(from) && from < hi {
                    let (cut, _) = arrears_cut(sub, &cal, p, from, hi)?;
                    if cut > now {
                        self.schedule(p.price["currency"].as_str().context("currency")?, cut)?;
                        break;
                    }
                    ensure!(cut > from, "installment");
                    days.entry(cal.days(cut - TimeDelta::nanoseconds(1), 0)?)
                        .or_default();
                    from = cut;
                }
            }
            let mut totals = BTreeMap::<&str, (&Interval, Amount, Amount)>::new();
            let mut by_price = BTreeMap::<String, Vec<Demand>>::new();
            let mut items = vec![];
            for (day, rows) in days {
                for (p, q, cost) in rows {
                    let total =
                        totals
                            .entry(&p.id)
                            .or_insert((p, Amount::default(), Amount::default()));
                    total.1 += q;
                    total.2 += cost;
                }
                // Keep one cumulative draw history, but price each day's
                // accrued usage under the terms of its own installment.
                let mut installments = BTreeMap::<Instant, Vec<Interval>>::new();
                for &(p, _, _) in totals.values() {
                    let date = if !p.price["invoicing_cycle_configuration"].is_null()
                        && day < end
                        && p.end.is_none_or(|t| day < t)
                    {
                        let from = day.max(p.start);
                        arrears_cut(sub, &cal, p, from, cycle(&cal, p, from)?.1)?.1
                    } else {
                        end
                    };
                    installments.entry(date).or_default().push(p.clone());
                }
                let mut adjusted = BTreeMap::<&str, (&Value, Amount)>::new();
                for (date, prices) in &mut installments {
                    prices.sort_by_key(|p| p.price["id"].as_str().map(str::to_owned));
                    let lines = prices
                        .iter()
                        .map(|p| {
                            let (_, q, cost) = &totals[p.id.as_str()];
                            service_line(&cal, p, start, end, q.clone(), cost.clone())
                        })
                        .collect::<Result<Vec<_>>>()?;
                    let terms = sub
                        .intervals
                        .iter()
                        .filter(|a| !a.adjustment.is_null() && applies_on_invoice(a, prices, *date))
                        .map(|a| a.adjustment.clone())
                        .collect::<Vec<_>>();
                    // Unreported usage outside the minimum's scope has no demand
                    // row. Recover invoice composition without adding a debit or
                    // making that price share in the adjustment.
                    let has_usage = prices.iter().any(|p| !p.fixed())
                        || (terms.iter().any(|t| t["adjustment_type"] == "minimum")
                            && arrears_on_invoice(sub, &cal, &prices[0], *date)?
                                .iter()
                                .any(|p| !p.fixed()));
                    for line in rating::adjust_on_invoice(lines, &terms, has_usage)? {
                        let key = line.price["id"].as_str().context("price")?;
                        adjusted
                            .entry(key)
                            .or_insert((line.price, Amount::default()))
                            .1 += line.adjusted_subtotal;
                    }
                }
                items.clear();
                for (key, (price, subtotal)) in adjusted {
                    let running = amount(&subtotal)?;
                    ensure!(running >= ZERO);
                    let history = by_price.entry(key.into()).or_default();
                    let previous: Decimal = history.iter().map(|d| d.amount).sum();
                    if running > previous {
                        history.push(Demand {
                            day,
                            price: key.to_owned(),
                            invoice: id.clone(),
                            unit: price["currency"].as_str().context("currency")?.to_owned(),
                            item: price["item"]["id"].as_str().context("item")?.to_owned(),
                            amount: running - previous,
                        });
                    } else {
                        let mut undo = previous - running;
                        while undo > ZERO {
                            let last = history.last_mut().context("usage reversal")?;
                            let take = undo.min(last.amount);
                            last.amount -= take;
                            undo -= take;
                            if last.amount == ZERO {
                                history.pop();
                            }
                        }
                    }
                    items.push(json!({"price":price,"adjusted_subtotal":running.to_string()}));
                }
            }
            demands.extend(by_price.into_values().flatten());
            docs.insert(id.clone(),json!({"id":id,"customer":self.reference(),"subscription":{"id":sub.id},
                "service_period_start":start,"service_period_end":end,"status":"draft","line_items":items}));
        }
        Ok(())
    }
}

pub(super) fn settle(doc: &mut Value, entries: &[Value]) -> Result<()> {
    let mut total = Amount::default();
    let id = doc["id"].clone();
    for line in doc["line_items"].as_array_mut().context("lines")? {
        let price = &line["price"];
        let credits: Decimal = entries
            .iter()
            .filter(|e| e["price_id"] == price["id"] && e["invoice_id"] == id)
            .map(|e| decimal(&e["amount"]))
            .collect::<Result<Vec<_>>>()?
            .into_iter()
            .sum();
        let rated = Line::new(
            price,
            Amount::default(),
            rating::decimal(&line["adjusted_subtotal"])?,
        );
        let converted = rating::convert(&rated, &rating::decimal(&json!(credits))?, &[])?;
        total += &converted;
        line["credits_applied"] = json!(credits.normalize().to_string());
        line["amount"] = json!(rating::display(&converted));
    }
    doc["total"] = json!(rating::display(&total));
    Ok(())
}
