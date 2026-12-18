use super::*;
use crate::{ledger, licenses, rating::Line, subscriptions::billing};

#[derive(Default, Clone)]
struct Amounts {
    quantity: Amount,
    subtotal: Amount,
    total: Amount,
}

impl Amounts {
    fn subtract(&mut self, prior: &Self) {
        self.quantity -= &prior.quantity;
        self.subtotal -= &prior.subtotal;
        self.total -= &prior.total;
    }

    fn empty(&self) -> bool {
        self.quantity == Amount::default()
            && self.subtotal == Amount::default()
            && self.total == Amount::default()
    }
}

// Price IDs are reusable. Only subtract the predecessor for this exact
// service interval and natural cycle, before combining subscriptions.
type Key<'a> = (&'a str, Instant);
type Groups = BTreeMap<Vec<String>, Amounts>;
#[derive(Clone)]
struct Contribution<'a> {
    price: &'a Value,
    amounts: Amounts,
    groups: Groups,
}
type Prefix<'a> = BTreeMap<Key<'a>, Contribution<'a>>;

struct Day {
    start: Instant,
    end: Instant,
    subtotal: Amount,
    total: Amount,
    prices: Vec<Value>,
}

impl Day {
    fn append(
        &mut self,
        mut current: Contribution,
        prior: Option<&Contribution>,
        opts: Options,
    ) -> Result<()> {
        let a = &mut current.amounts;
        if let Some(old) = prior {
            a.subtract(&old.amounts);
            for (key, value) in &old.groups {
                current
                    .groups
                    .entry(key.clone())
                    .or_default()
                    .subtract(value);
            }
        }
        self.subtotal += &a.subtotal;
        self.total += &a.total;
        if opts.nonzero && a.empty() {
            return Ok(());
        }
        let mut row = json!({"price_id":current.price["id"], "price":null,
            "quantity":rating::number(&a.quantity)?,"subtotal":display(&a.subtotal),"total":display(&a.total)});
        if !opts.minify {
            row["price"] = current.price.clone();
        }
        if let Some(keys) = matrix_keys(current.price) {
            let mut groups = vec![];
            for (values, g) in current.groups {
                groups.push(json!({"grouping_key":keys[0],"grouping_value":values[0],
                    "secondary_grouping_key":keys.get(1),"secondary_grouping_value":values.get(1),
                    "quantity":rating::number(&g.quantity)?,"subtotal":display(&g.subtotal)}));
            }
            row["price_groups"] = json!(groups);
        }
        self.prices.push(row);
        Ok(())
    }
    fn wire(self) -> Value {
        json!({"timeframe_start":self.start,"timeframe_end":self.end,
            "subtotal":display(&self.subtotal),"total":display(&self.total),
            "per_price_costs":self.prices})
    }
}

fn matrix_keys(price: &Value) -> Option<Vec<&str>> {
    let model = price["model_type"].as_str()?;
    let c = &price[format!("{model}_config")];
    match model {
        "matrix" => Some(
            c["dimensions"]
                .as_array()?
                .iter()
                .filter_map(Value::as_str)
                .collect(),
        ),
        "grouped_tiered_matrix" | "matrix_with_display_name" => {
            Some(vec![c["dimension"].as_str()?])
        }
        "scalable_matrix_with_unit_pricing" => Some(
            [
                c["first_dimension"].as_str(),
                c["second_dimension"].as_str(),
            ]
            .into_iter()
            .flatten()
            .collect(),
        ),
        _ => None,
    }
}

fn matrix(usage: &Usage, price: &Value, rows: &[&Row]) -> Result<Groups> {
    let Some(keys) = matrix_keys(price) else {
        return Ok(Groups::new());
    };
    let mut buckets = BTreeMap::<_, Vec<_>>::new();
    for row in rows {
        let values = keys
            .iter()
            .map(|k| {
                let v = &row.event["properties"][*k];
                v.as_str().map_or_else(|| v.to_string(), str::to_owned)
            })
            .collect::<Vec<_>>();
        buckets.entry(values).or_default().push(*row);
    }
    buckets
        .into_iter()
        .map(|(key, group)| {
            let (quantity, subtotal) = usage.aggregate(price, &group)?;
            Ok((
                key,
                Amounts {
                    quantity,
                    subtotal,
                    ..Default::default()
                },
            ))
        })
        .collect()
}

impl Snapshot<'_> {
    pub(super) fn daily(&self, ranges: &[(usize, Window)], opts: Options) -> Result<Value> {
        let mut days = BTreeMap::new();
        for &(index, (mut start, end)) in ranges {
            let sub = &self.subs[index];
            let cal = Calendar::new(&sub.zone)?;
            let mut previous = None;
            while start < end {
                let bounds = period(sub, &cal, start)?;
                let cutoff = end.min(cal.days(start, 1)?).min(bounds.1);
                ensure!(cutoff > start && days.len() < 3660);
                let from = if opts.periodic { start } else { bounds.0 };
                let day = days.entry(cal.date(start)?).or_insert_with(|| Day {
                    start: from,
                    end: cutoff,
                    subtotal: Amount::default(),
                    total: Amount::default(),
                    prices: vec![],
                });
                day.start = day.start.min(from);
                day.end = day.end.max(cutoff);
                // A price cycle may already have accrued usage at the start
                // of this invoice period. Subtract that opening rating for
                // cumulative reads, or the preceding cutoff for periodic ones.
                let before = if let Some((_, prefix)) =
                    previous.take().filter(|(last, _)| *last == bounds)
                {
                    prefix
                } else {
                    self.prefix(sub, &cal, bounds, from)?
                };
                let now = self.prefix(sub, &cal, bounds, cutoff)?;
                for (key, cost) in &now {
                    day.append(cost.clone(), before.get(key), opts)?;
                }
                previous = Some((bounds, if opts.periodic { now } else { before }));
                start = cutoff;
            }
        }
        Ok(json!({"data":days.into_values().map(Day::wire).collect::<Vec<_>>()}))
    }

    fn prefix<'a>(
        &self,
        sub: &'a Subscription,
        cal: &Calendar,
        bounds: Window,
        cutoff: Instant,
    ) -> Result<Prefix<'a>> {
        let mut invoices = BTreeMap::<(Instant, bool), Vec<_>>::new();
        let mut result = Prefix::new();
        let trial = sub.assignments[sub.index(bounds.0)]
            .trial_end
            .is_some_and(|t| bounds.0 < t);
        let mut licensed = None;
        for p in sub.intervals.iter().filter(|p| {
            selected(p, self.currency)
                && p.start < cutoff
                && p.end.is_none_or(|t| t > bounds.0)
                && (!trial || !p.fixed())
        }) {
            let once = p.price["cadence"] == "one_time";
            if once && p.fixed() && p.start < bounds.0 {
                continue;
            }
            // Rate from the price's own cycle start. The cost window clips
            // reported usage, never the scheduled fraction of a fixed fee.
            let mut at = p.start.max(bounds.0);
            let stop = p.end.unwrap_or(bounds.1).min(bounds.1);
            while at < stop {
                let natural = cycle(cal, p, at, bounds)?;
                let lo = natural.0.max(p.start);
                let hi = natural.1.min(p.end.unwrap_or(natural.1));
                ensure!(hi > at);
                at = hi;
                if lo >= cutoff {
                    break;
                }
                if p.fixed() && lo < bounds.0 {
                    continue;
                }
                let until = cutoff.min(hi);
                let mut groups = Groups::new();
                let (q, amount) = if p.fixed() {
                    if !p.price["credit_allocation"].is_null() {
                        let units = p
                            .transitions
                            .iter()
                            .rev()
                            .find(|t| t.effective_date <= lo)
                            .map_or_else(|| p.quantity(), |t| t.quantity.clone());
                        let q = rating::decimal(&units)?;
                        let amount = rating::rate(&p.price, &q)?;
                        (q, amount)
                    } else {
                        ledger::fixed_charge(cal, p, lo, hi, natural)?
                    }
                } else if !p.price["license_type"].is_null() && !trial {
                    if licensed.is_none() {
                        let defs = self
                            .input
                            .providers
                            .get("metrics")
                            .map_or(&Value::Null, |m| &m["definitions"]);
                        licensed = Some(licenses::through(
                            self.state,
                            sub,
                            defs,
                            cutoff,
                            crate::runtime::Stage::Rating,
                        )?);
                    }
                    let day = cal.days(lo, 0)?;
                    let mut charges = licensed
                        .iter()
                        .flatten()
                        .filter(|c| c.interval_id == p.id && c.day >= day && c.day < until);
                    let quantity: Amount = charges.clone().map(|c| c.uncovered_quantity()).sum();
                    let cost: Amount = charges.clone().map(|c| c.uncovered()).sum();
                    // A consumed personal allocation is not an empty metric.
                    // As in the ledger, fully covered or waived lines never
                    // participate in minimums or other invoice adjustments.
                    if quantity == Amount::default()
                        && cost == Amount::default()
                        && charges.any(|c| c.gross > Amount::default())
                    {
                        result.insert(
                            (&p.id, lo),
                            Contribution {
                                price: &p.price,
                                amounts: Amounts::default(),
                                groups,
                            },
                        );
                        continue;
                    }
                    (quantity, cost)
                } else {
                    let usage = usage(self.state, self.input, p)?;
                    let mut matched = vec![];
                    for row in &self.rows {
                        if (lo..until).contains(&row.at)
                            && attributed(sub, p, row)
                            && usage.matches(row)?
                        {
                            matched.push(row);
                        }
                    }
                    groups = matrix(&usage, &p.price, &matched)?;
                    usage.aggregate(&p.price, &matched)?
                };
                let line = if trial || !p.price["credit_allocation"].is_null() {
                    Line::new(&p.price, q, amount)
                } else {
                    ledger::service_line(cal, p, lo, hi, q, amount)?
                };
                let advance = p.price["billing_mode"] == "in_advance";
                // A monthly read may include accrued quarterly usage that
                // does not appear on the monthly fixed-fee invoice.
                let date = if advance {
                    lo
                } else {
                    // The opening prefix belongs to the preceding invoice.
                    // A discount starting at this boundary must not reprice
                    // the amount already deducted from the cumulative bill.
                    let from = until - chrono::TimeDelta::nanoseconds(1);
                    billing::arrears_cut(sub, cal, p, from, natural.1)?.1
                };
                invoices
                    .entry((date, advance))
                    .or_default()
                    .push((p, lo, line, groups));
            }
        }
        for ((date, _), entries) in invoices {
            let adjustments = if trial {
                &[][..]
            } else {
                sub.intervals.as_slice()
            };
            let closing = if entries.iter().all(|(p, ..)| p.fixed())
                && adjustments
                    .iter()
                    .any(|a| a.adjustment["adjustment_type"] == "minimum")
            {
                billing::arrears_on_invoice(sub, cal, entries[0].0, date)?
            } else {
                vec![]
            };
            adjust_invoice(adjustments, date, entries, &closing, &mut result)?;
        }
        if trial {
            let plan = &sub.assignments[sub.index(bounds.0)].plan;
            self.apply_trial(plan, &mut result)?;
        }
        Ok(result)
    }

    fn apply_trial(&self, plan: &Value, result: &mut Prefix) -> Result<()> {
        let costs = self.input.providers.get("costs").unwrap_or(&Value::Null);
        let total: Amount = result.values().map(|c| &c.amounts.subtotal).sum();
        let discount = billing::trial_discount(costs, plan, &total)?;
        for c in result.values_mut() {
            c.amounts.total -= &c.amounts.subtotal * &discount.fraction;
        }
        Ok(())
    }
}

type InvoiceLine<'a> = (&'a Interval, Instant, Line<'a>, Groups);

fn adjust_invoice<'a>(
    intervals: &[Interval],
    date: Instant,
    entries: Vec<InvoiceLine<'a>>,
    closing: &[&Interval],
    result: &mut Prefix<'a>,
) -> Result<()> {
    let has_usage = entries.iter().any(|(p, ..)| !p.fixed()) || closing.iter().any(|p| !p.fixed());
    // A line adjustment can be owned by just one of two intervals
    // that reuse a catalog price. Select it before pooling the invoice.
    let mut keys = vec![];
    let mut lines = vec![];
    let mut pooled = BTreeSet::new();
    for (p, lo, line, groups) in entries {
        let mut terms = vec![];
        for (i, a) in intervals.iter().enumerate().filter(|(_, a)| {
            !a.adjustment.is_null() && billing::applies_on_invoice(a, std::slice::from_ref(p), date)
        }) {
            // Renewal bills apply a shared minimum to closing arrears
            // before the next advance period starts. Never charge it twice.
            if p.price["billing_mode"] == "in_advance"
                && a.adjustment["adjustment_type"] == "minimum"
                && closing.iter().any(|price| a.applies(price))
            {
                continue;
            }
            if a.adjustment["is_invoice_level"] == false || a.price_interval_id.is_some() {
                terms.push(a.adjustment.clone());
            } else {
                pooled.insert(i);
            }
        }
        keys.push((p.id.as_str(), lo, groups));
        lines.extend(rating::adjust_on_invoice(vec![line], &terms, has_usage)?);
    }
    let terms = pooled
        .into_iter()
        .map(|i| intervals[i].adjustment.clone())
        .collect::<Vec<_>>();
    let adjusted = rating::adjust_on_invoice(lines, &terms, has_usage)?;
    for ((id, lo, groups), line) in keys.into_iter().zip(adjusted) {
        result.insert(
            (id, lo),
            Contribution {
                price: line.price,
                groups,
                amounts: Amounts {
                    quantity: line.quantity,
                    subtotal: line.subtotal,
                    total: line.adjusted_subtotal,
                },
            },
        );
    }
    Ok(())
}
