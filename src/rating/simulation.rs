use super::*;
use crate::{
    events,
    metrics::query::Row,
    runtime::{Instant, State},
    subscriptions::{self, Calendar, Interval, billing},
};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

/// A private proposal replaces model configuration by original price ID.
/// Nothing is allocated, queued, or persisted.
#[derive(Default)]
pub struct Scenario {
    pub name: String,
    pub prices: BTreeMap<String, Value>,
    pub adjustments: Option<Vec<Value>>,
}

type Totals = BTreeMap<(String, String), Amount>;

struct History<'a> {
    state: &'a State,
    start: Instant,
    end: Instant,
    rows: Vec<Row<'a>>,
    cohort: Vec<subscriptions::Subscription>,
}

impl History<'_> {
    fn line<'a>(
        &self,
        sub: &subscriptions::Subscription,
        p: &'a Interval,
        lo: Instant,
        hi: Instant,
    ) -> Result<Line<'a>> {
        let price = &p.price;
        if p.trial || !p.transitions.is_empty() || !price["credit_allocation"].is_null() {
            bail!(Unsupported("simulation trial, transition or grant"));
        }
        if p.fixed() {
            let q = decimal(&p.quantity())?;
            let a = rate(price, &q)?;
            return Ok(Line::new(price, q, a));
        }
        let metric = evaluation::metric_id(price).context(Unsupported("simulation composite"))?;
        let definition = self
            .state
            .resources
            .get(&format!("metric.{metric}"))
            .context("metric")?;
        let rows: Vec<_> = self
            .rows
            .iter()
            .filter(|row| {
                (lo..hi).contains(&row.at)
                    && p.options["usage_customer_ids"]
                        .as_array()
                        .map_or(sub.customer["id"] == row.customer, |ids| {
                            ids.iter().any(|id| *id == row.customer)
                        })
            })
            .collect();
        let (q, a) = rate_usage(self.state, price, definition, &p.options, &rows)?;
        Ok(Line::new(price, q, a))
    }
    fn run(&self, scenario: &Scenario) -> Result<Totals> {
        let mut totals = Totals::new();
        let mut used = BTreeSet::new();
        for sub in &self.cohort {
            let cal = Calendar::new(&sub.zone)?;
            let mut prices: Vec<_> = sub
                .intervals
                .iter()
                .filter(|p| {
                    !p.price.is_null() && p.start < self.end && p.end.is_none_or(|t| t > self.start)
                })
                .cloned()
                .collect();
            for p in &mut prices {
                let id = key(&p.price, "id")?.to_owned();
                if let Some(change) = scenario.prices.get(&id) {
                    let model = key(change, "model_type")?;
                    let field = format!("{model}_config");
                    ensure!(change[&field].is_object() && change.as_object().unwrap().len() == 2);
                    let old = format!("{}_config", key(&p.price, "model_type")?);
                    p.price.as_object_mut().context("price")?.remove(&old);
                    p.price["model_type"] = json!(model);
                    p.price[&field] = change[&field].clone();
                    used.insert(id);
                }
            }
            let mut invoices = BTreeMap::<Instant, Vec<(&Interval, Line)>>::new();
            for p in &prices {
                let mut lo = self.start.max(p.start);
                let end = self.end.min(p.end.unwrap_or(self.end));
                let cycle = evaluation::cycle(&p.price)?;
                if cycle.is_none() && p.fixed() && p.start < lo {
                    continue;
                }
                while lo < end {
                    let (from, to) = match cycle {
                        Some(c) => cal.period(p.anchor, c, lo)?,
                        None => (lo, end),
                    };
                    let hi = to.min(end);
                    ensure!(hi > lo && invoices.len() < 3660);
                    let mut line = self.line(sub, p, lo, hi)?;
                    if cycle.is_some() && (from != lo || to != hi) {
                        let days = (cal.date(to)? - cal.date(from)?).num_days();
                        let served = (cal.date(hi)? - cal.date(lo)?).num_days();
                        ensure!(days > 0 && served >= 0);
                        line = line.prorate(Amount::new(served.into(), days.into()))?;
                    }
                    let date = if p.price["billing_mode"] == "in_advance" {
                        lo
                    } else {
                        hi
                    };
                    invoices.entry(date).or_default().push((p, line));
                    lo = hi;
                }
            }
            for (date, entries) in invoices {
                let (intervals, lines): (Vec<_>, Vec<_>) =
                    entries.into_iter().map(|(i, l)| (i.clone(), l)).unzip();
                let mut terms = vec![];
                if let Some(a) = &scenario.adjustments {
                    terms = a.clone();
                } else {
                    for term in sub.intervals.iter().filter(|a| {
                        !a.adjustment.is_null() && billing::applies_on_invoice(a, &intervals, date)
                    }) {
                        let mut a = term.adjustment.clone();
                        if let Some(owner) = &term.price_interval_id {
                            let p = intervals
                                .iter()
                                .find(|p| p.id == *owner)
                                .context("adjustment owner")?;
                            a["applies_to_price_ids"] = json!([p.price["id"]]);
                        }
                        terms.push(a);
                    }
                }
                for l in adjust(lines, &terms)? {
                    let currency = if l.price["conversion_rate"].is_null()
                        && l.price["conversion_rate_config"].is_null()
                    {
                        key(l.price, "currency")?
                    } else {
                        &sub.currency
                    };
                    let entry = (key(&sub.customer, "id")?.to_owned(), currency.to_owned());
                    *totals.entry(entry).or_default() += convert(&l, &zero(), &[])?;
                }
            }
        }
        ensure!(used.len() == scenario.prices.len());
        Ok(totals)
    }
}

/// Compare the same named historical cohort and effective reports in memory.
/// A zero baseline yields no percentage. Return the completion to the caller
/// instead of emitting a billing or delivery event.
pub fn simulate(
    state: &State,
    name: &str,
    start: Instant,
    end: Instant,
    ids: &[&str],
    scenarios: &[Scenario],
) -> Result<Value> {
    ensure!(
        !name.is_empty()
            && start < end
            && end <= state.now()
            && !ids.is_empty()
            && !scenarios.is_empty()
    );
    let mut unique = BTreeSet::new();
    let mut cohort = vec![];
    for &id in ids {
        ensure!(unique.insert(id));
        cohort.push(subscriptions::load(state, id)?.context("subscription")?);
    }
    let mut rows = vec![];
    for event in events::for_stage(state, crate::runtime::Stage::Rating)? {
        if let Some(customer) = events::customer(state, event) {
            let row = Row::new(event, key(&customer, "id")?.to_owned())?;
            if (start..end).contains(&row.at) {
                rows.push(row);
            }
        }
    }
    let history = History {
        state,
        start,
        end,
        rows,
        cohort,
    };
    let baseline = history.run(&Scenario::default())?;
    let mut results = vec![];
    for scenario in scenarios {
        let after = history.run(scenario)?;
        let mut customers = vec![];
        let mut totals = BTreeMap::<&str, (Amount, Amount)>::new();
        for ((id, currency), before) in &baseline {
            let new = after
                .get(&(id.clone(), currency.clone()))
                .context("cohort")?;
            let delta = new - before;
            let percent =
                (before != &zero()).then(|| display(&(&delta * BigInt::from(100) / before)));
            customers.push(json!({"customer_id":id,"currency":currency,"baseline":display(before),"scenario":display(new),"delta":display(&delta),"percent":percent}));
            let entry = totals.entry(currency).or_default();
            entry.0 += before;
            entry.1 += new;
        }
        let totals:Vec<_>=totals.into_iter().map(|(currency,(b,a))|json!({"currency":currency,"baseline":display(&b),"scenario":display(&a),"delta":display(&(a-b))})).collect();
        results.push(json!({"name":scenario.name,"customers":customers,"totals":totals}));
    }
    Ok(json!({"name":name,"start":start,"end":end,"results":results}))
}
