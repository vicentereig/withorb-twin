//! Rebuild personal drawdown from effective reports. No ledger writes on reads.
use super::*;
use crate::{
    events,
    metrics::{self, query::Row},
    rating::{self, Amount, Line, decimal},
    runtime::Stage,
    subscriptions::Cycle,
};

/// Per-day contribution to one interval in the price's own pricing unit.
/// The ledger can combine uncovered amounts with ordinary usage, adjust the
/// resulting lines once, then allocate eligible shared funds.
#[derive(Debug, serde::Serialize, serde::Deserialize)]
pub struct Charge {
    pub day: Instant,
    /// Start of the effective fee period, including any intraday cut.
    pub period_start: Instant,
    pub interval_id: String,
    /// Settlement keeps ordinary metric totals unpartitioned (None).
    pub license_id: Option<String>,
    pub active: bool,
    pub eligible: bool,
    #[serde(with = "ratio")]
    pub quantity: Amount,
    #[serde(with = "ratio")]
    pub gross: Amount,
    #[serde(with = "ratio")]
    pub covered: Amount,
    #[serde(with = "ratio")]
    pub waived: Amount,
}

// Keep exact fractions across the rating/ledger transaction boundary.
mod ratio {
    use super::Amount;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub(super) fn serialize<S: Serializer>(value: &Amount, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(value)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Amount, D::Error> {
        String::deserialize(d)?.parse().map_err(D::Error::custom)
    }
}

impl Charge {
    pub fn uncovered(&self) -> Amount {
        &self.gross - &self.covered - &self.waived
    }
    pub fn uncovered_quantity(&self) -> Amount {
        if self.gross == Amount::default() {
            self.quantity.clone()
        } else {
            &self.quantity * self.uncovered() / &self.gross
        }
    }
}

/// Read-only fallback for integration with the shared-credit workflow.
/// Call for one invoice in a single pricing unit with its effective adjustments.
pub fn settle<'a>(
    sub: &'a Subscription,
    charges: &[Charge],
    terms: &[Value],
    shared: &mut BTreeMap<String, Amount>,
) -> Result<Vec<(Line<'a>, Amount)>> {
    let mut totals = BTreeMap::<&str, (Amount, Amount)>::new();
    for charge in charges {
        let total = totals.entry(&charge.interval_id).or_default();
        total.0 += charge.uncovered_quantity();
        total.1 += charge.uncovered();
    }
    let mut lines = vec![];
    for (id, (q, a)) in totals {
        let p = sub
            .intervals
            .iter()
            .find(|p| p.id == id)
            .context("interval")?;
        if a > Amount::default() {
            lines.push(Line::new(&p.price, q, a));
        }
    }
    lines.sort_by_key(|l| l.price["id"].as_str());
    let mut result = vec![];
    for line in rating::adjust(lines, terms)? {
        let balance = shared
            .entry(line.price["currency"].as_str().context("currency")?.into())
            .or_default();
        let draw = line.adjusted_subtotal.clone().min(balance.clone());
        *balance -= &draw;
        result.push((line, draw));
    }
    Ok(result)
}

fn allocations<'a>(state: &'a State, p: &Interval) -> &'a [Value] {
    p.price["id"]
        .as_str()
        .and_then(|id| state.resources.get("catalog")?["prices"][id]["allocation"].as_array())
        .map_or(&[], Vec::as_slice)
}

fn matching_pool<'a>(state: &'a State, fee: &Interval, price: &Value) -> Option<&'a Value> {
    if price["model_type"] != "unit"
        || price["license_type"]["id"] != fee.price["license_type"]["id"]
    {
        return None;
    }
    allocations(state, fee)
        .iter()
        .find(|a| a["currency"] == price["currency"])
}

pub(crate) fn period(cal: &Calendar, p: &Interval, at: Instant) -> Result<(Instant, Instant)> {
    if p.price["cadence"] == "one_time" {
        return Ok((p.start, p.end.unwrap_or(Instant::MAX_UTC)));
    }
    let (a, b) = cal.period(
        p.anchor,
        Cycle::from_config(&p.price["billing_cycle_configuration"])?,
        at,
    )?;
    Ok((a.max(p.start), b.min(p.end.unwrap_or(b))))
}

fn occupant<'a>(rows: &'a [Seat], fee: &Interval, event: &Row) -> Option<&'a Seat> {
    let key = fee.price["license_type"]["grouping_key"].as_str()?;
    let external = event.event["properties"][key].as_str()?;
    let same = rows
        .iter()
        .filter(|r| r.external == external && fee.price["license_type"]["id"] == r.kind);
    // In a gap show shared-only spend on the preceding record, never on a
    // later reactivation. Before first activation use the earliest record.
    same.clone()
        .filter(|r| r.start <= event.at)
        .max_by_key(|r| r.start)
        .or_else(|| same.min_by_key(|r| r.start))
}

enum View<'a> {
    Usage(&'a Input<'a>),
    Settlement,
    Ledger(&'a Value),
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Attribution<'a> {
    cycle: Instant,
    license: Option<&'a str>,
    active: bool,
}

struct Report<'a> {
    day: Instant,
    fee_start: Option<Instant>,
    row: &'a Row<'a>,
}

struct History<'a> {
    state: &'a State,
    sub: &'a Subscription,
    seats: &'a [Seat],
    view: View<'a>,
    cal: Calendar,
}

impl History<'_> {
    fn calculate(&self, start: Instant, end: Instant, stage: Stage) -> Result<Vec<Charge>> {
        let Self {
            state,
            sub,
            seats,
            view,
            cal,
        } = self;
        ensure!(start < end);
        let timeline = sub.usage(state.now())?;
        let mut reports = vec![];
        for event in events::for_stage(state, stage)? {
            let Some(customer) = events::customer(state, event) else {
                continue;
            };
            let row = Row::new(event, customer["id"].as_str().context("customer")?.into())?;
            if row.at < end && row.at >= sub.start() {
                reports.push(row);
            }
        }
        reports.sort_by_key(|r| r.at);
        let mut groups = BTreeMap::new();
        for row in &reports {
            let fee = sub
                .intervals
                .iter()
                .find(|p| seats::fee(p).is_some() && p.contains(row.at));
            let window = fee.map(|f| period(cal, f, row.at)).transpose()?;
            let seat = fee.and_then(|f| occupant(seats, f, row));
            let active = seat.is_some_and(|s| s.contains(row.at));
            let day = cal.days(row.at, 0)?;
            // Split a partial first day at the query boundary. Earlier reports
            // still affect cumulative rating and the pool's opening balance.
            let day = if row.at < start { day } else { day.max(start) };
            for p in timeline.eligible(&row.customer, row.at) {
                let allocation = fee
                    .filter(|_| active)
                    .and_then(|f| matching_pool(state, f, &p.price));
                // Reporting attributes even shared usage to its occupant.
                // For billing, only a personal allocation splits the metric.
                let (cycle, until) = period(cal, p, row.at)?;
                let attribution = if matches!(view, View::Usage(_)) || allocation.is_some() {
                    let Some((origin, stop)) = window else {
                        continue;
                    };
                    if stop <= start {
                        continue;
                    }
                    Some(Attribution {
                        cycle: origin,
                        license: seat.map(|s| s.id.as_str()),
                        active,
                    })
                } else {
                    if until <= start {
                        continue;
                    }
                    None
                };
                let (_, _, rows) = groups
                    .entry((&p.id, cycle, attribution))
                    .or_insert_with(|| (p, allocation, vec![]));
                rows.push(Report {
                    day,
                    fee_start: window.map(|w| w.0),
                    row,
                });
            }
        }
        let mut charges = vec![];
        for ((id, cycle, attribution), (p, allocation, rows)) in groups {
            if !matches!(view, View::Ledger(_)) && !rows.iter().any(|r| r.fee_start.is_some()) {
                continue;
            }
            let price = &p.price;
            let metric_id = price["billable_metric"]["id"].as_str().context("metric")?;
            let metric = match view {
                View::Usage(input) => metrics::lookup(input, state, metric_id),
                View::Ledger(definitions) => definitions.get(metric_id),
                View::Settlement => None,
            }
            .or_else(|| state.resources.get(&format!("metric.{metric_id}")))
            .context("metric definition")?;
            let mut prefix = vec![];
            let (mut q, mut gross) = (Amount::default(), Amount::default());
            // Fee changes split the output, never the ordinary price prefix.
            // Include gap reports in that prefix without posting them here.
            for chunk in rows.chunk_by(|a, b| a.day == b.day && a.fee_start == b.fee_start) {
                prefix.extend(chunk.iter().map(|r| r.row));
                let (next_q, next_gross) =
                    rating::rate_usage(state, price, metric, &p.options, &prefix)?;
                if allocation.is_some() || !matches!(view, View::Ledger(_)) {
                    ensure!(next_gross >= gross && next_q >= q, "decreasing usage");
                }
                if let Some(period_start) = chunk[0]
                    .fee_start
                    .or_else(|| matches!(view, View::Ledger(_)).then_some(cycle))
                {
                    let charge = Charge {
                        day: chunk[0].day,
                        period_start,
                        interval_id: id.clone(),
                        license_id: attribution.and_then(|a| a.license).map(str::to_owned),
                        active: attribution.is_some_and(|a| a.active),
                        eligible: allocation.is_some(),
                        quantity: &next_q - &q,
                        gross: &next_gross - &gross,
                        covered: Amount::default(),
                        waived: Amount::default(),
                    };
                    charges.push((charge, price, allocation));
                }
                q = next_q;
                gross = next_gross;
            }
        }
        charges.sort_by_key(|(c, p, ..)| (c.day, p["id"].as_str()));
        let mut pools = BTreeMap::new();
        let mut result = vec![];
        for (mut c, p, allocation) in charges {
            if let Some(a) = allocation {
                let key = (c.license_id.clone(), c.period_start, p["currency"].as_str());
                let left = pools.entry(key).or_insert(decimal(&a["amount"])?);
                c.covered = c.gross.clone().min(left.clone());
                *left -= &c.covered;
                if a["write_off_overage"] == true {
                    c.waived = &c.gross - &c.covered;
                }
            }
            result.push(c);
        }
        Ok(result)
    }
}

/// Include ordinary service and fee gaps in the same cumulative rating pass.
/// The ledger requests all history through the current instant.
pub(crate) fn for_ledger(
    state: &State,
    sub: &Subscription,
    definitions: &Value,
) -> Result<Vec<Charge>> {
    let end = state
        .now()
        .checked_add_signed(chrono::TimeDelta::nanoseconds(1))
        .context("clock")?;
    if state.pending_wake(sub.customer["id"].as_str()).is_none()
        && let Some(charges) = rating::prepared(state, sub)?
    {
        return Ok(charges);
    }
    through(state, sub, definitions, end, Stage::Ledger)
}

pub(crate) fn through(
    state: &State,
    sub: &Subscription,
    definitions: &Value,
    end: Instant,
    stage: Stage,
) -> Result<Vec<Charge>> {
    let mut seats = occupants(state, sub)?;
    for s in &mut seats {
        s.end = s.effective_end(sub);
    }
    let cal = Calendar::new(&sub.zone)?;
    let start = cal.days(sub.start(), 0)?;
    let mut end = end;
    if matches!(stage, Stage::Ledger | Stage::Invoice | Stage::Alert)
        && let Some(at) = state.pending_wake(sub.customer["id"].as_str())
    {
        end = end.min(at);
    }
    if stage == Stage::Invoice
        && let Some(at) = state.pending_wake(None)
    {
        end = end.min(at);
    }
    if end <= start {
        return Ok(vec![]);
    }
    History {
        state,
        sub,
        seats: &seats,
        view: View::Ledger(definitions),
        cal,
    }
    .calculate(start, end, stage)
}

/// Project effective licensed service in [start,end), using local midnight
/// bounds and persisted metric definitions. Earlier days consume their share
/// of the same pool even when only a later day was requested.
pub fn project(
    state: &State,
    sub: &Subscription,
    start: Instant,
    end: Instant,
) -> Result<Vec<Charge>> {
    let cal = Calendar::new(&sub.zone)?;
    ensure!(cal.days(start, 0)? == start && cal.days(end, 0)? == end);
    let mut seats = occupants(state, sub)?;
    for s in &mut seats {
        s.end = s.effective_end(sub);
    }
    let history = History {
        state,
        sub,
        seats: &seats,
        view: View::Settlement,
        cal,
    };
    Ok(history
        .calculate(start, end, Stage::Rating)?
        .into_iter()
        .filter(|c| c.day >= start)
        .collect())
}

#[derive(Default)]
struct Balance {
    granted: Amount,
    spent: Amount,
    left: Amount,
    eligible: Amount,
    shared: Amount,
}

fn number(n: &Amount) -> Result<Value> {
    Ok(Value::Number(
        if n.is_integer() {
            n.to_integer().to_string()
        } else {
            rating::display(n).trim_end_matches('0').to_owned()
        }
        .parse()?,
    ))
}

pub(super) fn read(
    input: &Input,
    state: &State,
    sub: &Subscription,
    seats: &[Seat],
    kind: &str,
    selected: Option<&Seat>,
) -> Result<Reply> {
    let cal = Calendar::new(&sub.zone)?;
    let period_now = sub.current_period(state.now())?;
    let bound = |field: &str, default: Option<Instant>| -> Result<Instant> {
        if let Some(s) = input.param(field) {
            cal.parse(s)
        } else {
            default.context("period")
        }
    };
    let start = bound("start_date", period_now.map(|p| p.0))?;
    let end = bound("end_date", period_now.map(|p| p.1))?;
    // Keep service and event selection exact. Only date labels span the
    // whole local day when the subscription period ends partway through it.
    let label_end = if cal.days(end, 0)? == end {
        end
    } else {
        cal.days(end, 1)?
    };
    ensure!(start < end && (cal.date(label_end)? - cal.date(start)?).num_days() <= 3660);
    let (daily, per_seat) = match input.param("group_by").unwrap_or("license") {
        "day" => (true, false),
        "license" => (false, true),
        "day,license" | "license,day" => (true, true),
        _ => anyhow::bail!("group_by"),
    };
    let history = History {
        state,
        sub,
        seats,
        view: View::Usage(input),
        cal,
    };
    let cal = &history.cal;
    let mut usage = BTreeMap::<_, BTreeMap<_, Vec<_>>>::new();
    for charge in history.calculate(start, end, Stage::Rating)? {
        if let Some(id) = &charge.license_id {
            let p = sub
                .intervals
                .iter()
                .find(|p| p.id == charge.interval_id)
                .context("price")?;
            usage
                .entry((id.clone(), charge.period_start))
                .or_default()
                .entry(p.price["currency"].as_str().context("currency")?)
                .or_default()
                .push(charge);
        }
    }
    let mut totals = BTreeMap::<_, Balance>::new();
    for seat in seats
        .iter()
        .filter(|s| s.kind == kind && selected.is_none_or(|v| s.id == v.id))
    {
        for fee in sub.intervals.iter().filter(|p| seats::fee(p) == Some(kind)) {
            let mut lo = start.max(fee.start);
            let stop = end.min(fee.end.unwrap_or(end));
            while lo < stop {
                let (origin, until) = period(cal, fee, lo)?;
                let hi = stop
                    .min(until)
                    .min(if daily { cal.days(lo, 1)? } else { stop });
                ensure!(hi > lo);
                let active =
                    seat.start <= state.now() && seat.start < hi && seat.end.is_none_or(|e| lo < e);
                let from = cal.days(lo, 0)?.max(start);
                let charged = usage.get(&(seat.id.clone(), origin));
                let pools = allocations(state, fee);
                let mut units: BTreeSet<_> = pools
                    .iter()
                    .filter_map(|a| a["currency"].as_str())
                    .collect();
                for (&unit, charges) in charged.into_iter().flatten() {
                    if charges
                        .iter()
                        .any(|c| c.day >= from && c.day < hi && c.gross > Amount::default())
                    {
                        units.insert(unit);
                    }
                }
                if units.is_empty() {
                    units.insert(&sub.currency);
                }
                for unit in units {
                    let events = charged.and_then(|m| m.get(unit)).into_iter().flatten();
                    if !active
                        && !events
                            .clone()
                            .any(|c| c.day >= from && c.day < hi && c.gross > Amount::default())
                    {
                        continue;
                    }
                    let bucket = if daily { from } else { start };
                    let key = (bucket, per_seat.then_some((&seat.id, &seat.external)), unit);
                    let b = totals.entry(key).or_default();
                    let mut remaining = Amount::default();
                    if active && let Some(pool) = pools.iter().find(|a| a["currency"] == unit) {
                        remaining = decimal(&pool["amount"])?;
                        b.granted += &remaining;
                    }
                    for c in events.filter(|c| c.day < hi) {
                        remaining -= &c.covered;
                        if c.day >= from {
                            if c.active {
                                b.spent += &c.gross;
                            }
                            if c.eligible {
                                b.eligible += &c.gross;
                            } else {
                                b.shared += &c.gross;
                            }
                        }
                    }
                    b.left += remaining.max(Amount::default());
                }
                lo = hi;
            }
        }
    }
    let mut rows = vec![];
    for ((day, seat, unit), b) in totals {
        let until = if daily { cal.days(day, 1)? } else { label_end };
        let row = json!({"license_id":seat.map(|v|v.0),"external_license_id":seat.map(|v|v.1),"subscription_id":sub.id,
            "license_type_id":kind,"start_date":cal.date(day)?,"end_date":cal.date(until)?,"pricing_unit":unit,
            "allocated_credits":number(&b.granted)?,"consumed_credits":number(&b.spent)?,"remaining_credits":number(&b.left)?,
            "allocation_eligible_credits":number(&b.eligible)?,"shared_pool_credits":number(&b.shared)?});
        rows.push(((day, serde_json::to_string(&(seat, unit))?), row));
    }
    rows.sort_by(|a, b| a.0.cmp(&b.0));
    ordered(input, rows)
}
