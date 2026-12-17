//! Effective subscription terms. HTTP, usage and billing read one versioned
//! timeline in the customer's SQLite scope. All service windows are half-open.
pub mod billing;
mod calendar;
pub mod fixture;
pub mod migration;
mod projection;
use crate::{
    customers,
    runtime::{Instant, State},
};
use anyhow::{Context, Result};
pub use calendar::{Anchor, Calendar, Cycle};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

pub const CHANGE: &str = "terms.pending.";

pub fn pending_id<'a>(state: &'a State, sub: &str) -> Option<&'a str> {
    state.resources.iter().find_map(|(k, row)| {
        (k.starts_with(CHANGE) && row["detail"]["status"] == "pending" && row["terms"]["id"] == sub)
            .then(|| row["detail"]["id"].as_str())
            .flatten()
    })
}

pub(crate) fn expire(state: &mut State, id: &str) {
    let now = state.now();
    if let Some(row) = state.resources.get_mut(&format!("{CHANGE}{id}"))
        && row["detail"]["status"] == "pending"
    {
        row["detail"]["status"] = json!("cancelled");
        row["detail"]["cancelled_at"] = json!(now);
        row["detail"]["subscription"] = Value::Null;
        row["catalog"] = Value::Null;
    }
}

pub const PREFIX: &str = "customer.subscription.";

/// JSON Schema accepts integral numbers such as 1.0 and 10e-1. Keep the
/// original precision until we know there is no fractional part.
pub fn whole_number(value: &Value) -> Result<u64> {
    if let Some(n) = value.as_u64() {
        return Ok(n);
    }
    anyhow::ensure!(value.is_number(), "expected a number");
    let n = crate::rating::decimal(value)?;
    anyhow::ensure!(n.is_integer(), "expected a whole number");
    Ok(u64::try_from(n.numer())?)
}

pub fn coupon_months(value: &Value) -> Result<Option<i64>> {
    if value.is_null() {
        return Ok(None);
    }
    let months = whole_number(value)?;
    anyhow::ensure!((1..=120).contains(&months), "duration_in_months");
    Ok(Some(months as i64))
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Subscription {
    pub id: String,
    pub created_at: Instant,
    pub customer: Value,
    pub name: String,
    pub currency: String,
    pub zone: String,
    pub billing_entity_id: Value,
    pub metadata: Value,
    pub end: Option<Instant>,
    pub assignments: Vec<Assignment>,
    pub intervals: Vec<Interval>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Assignment {
    pub id: String,
    pub start: Instant,
    pub created_at: Instant,
    pub plan: Value,
    pub settings: Value,
    pub trial_end: Option<Instant>,
    // A cut exactly at trial end can hide the entire first paid phase.
    // Preserve its opening terms in case the trial is shortened later.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub post_trial: Vec<Interval>,
    pub phases: Vec<Phase>,
    // Original deltas retain lineage even for removed prices.
    pub overrides: Value,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub versions: Vec<Version>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Version {
    pub at: Instant,
    pub plan: Value,
    pub migration: String,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Phase {
    pub order: Value,
    pub start: Instant,
    pub anchor: Anchor,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Interval {
    pub id: String,
    pub start: Instant,
    pub end: Option<Instant>,
    pub anchor: Anchor,
    // A price day set by an interval edit survives a later phase realignment.
    #[serde(default)]
    pub custom_day: bool,
    pub trial: bool,
    pub price: Value,
    pub adjustment: Value,
    // Only adjustments initialized on a price interval have a single owner.
    // Keep this separate from the reusable catalog definition and its filters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub price_interval_id: Option<String>,
    pub options: Value,
    pub transitions: Vec<Transition>,
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Transition {
    pub effective_date: Instant,
    pub quantity: Value,
}

pub fn load(state: &State, id: &str) -> Result<Option<Subscription>> {
    let Some(row) = state.resources.get(&format!("{PREFIX}{id}")) else {
        return Ok(None);
    };
    if row.get("assignments").is_none()
        || customers::resolve(state, row["customer"]["id"].as_str(), None).is_none()
    {
        return Ok(None);
    }
    Ok(Some(Subscription::from_record(row)?))
}

impl Subscription {
    pub fn from_record(row: &Value) -> Result<Self> {
        let mut s: Self = serde_json::from_value(row.clone())?;
        // Older snapshots stored decimal durations verbatim and omitted the
        // expiry. Restore the cap on read, preserving any earlier cutoff.
        for p in &mut s.intervals {
            let duration = &p.options["duration"];
            if !p.options["coupon_id"].is_null()
                && !duration.is_u64()
                && let Some(months) = coupon_months(duration)?
            {
                let expiry = Calendar::new(&s.zone)?.months(p.start, months)?;
                p.end = Some(p.end.map_or(expiry, |end| end.min(expiry)));
                p.options["duration"] = json!(months);
            }
        }
        Ok(s)
    }
}

impl Interval {
    pub fn inherit_anchor(&mut self, mut anchor: Anchor) {
        if self.custom_day {
            anchor.day = self.anchor.day;
        }
        self.anchor = anchor;
    }
    pub fn contains(&self, at: Instant) -> bool {
        self.start <= at && self.end.is_none_or(|end| at < end)
    }
    pub fn overlaps(&self, other: &Self) -> bool {
        self.end.is_none_or(|end| other.start < end) && other.end.is_none_or(|end| self.start < end)
    }
    pub fn fixed(&self) -> bool {
        self.price["price_type"] == "fixed_price"
    }
    pub fn quantity(&self) -> Value {
        if self.price["fixed_price_quantity"].is_null() {
            json!(1)
        } else {
            self.price["fixed_price_quantity"].clone()
        }
    }
    pub fn applies(&self, price: &Self) -> bool {
        if !self.overlaps(price)
            || price.price.is_null()
            || self
                .price_interval_id
                .as_ref()
                .is_some_and(|id| id != &price.id)
        {
            return false;
        }
        crate::rating::matches_filters(&price.price, &self.adjustment["filters"]).unwrap_or(false)
    }
}

/// Public seam for the metrics reader. Keep per-price filters and parameters
/// alongside the effective owner set. Metric evaluation stays with usage.
pub struct UsageTimeline {
    pub owner: String,
    pub zone: String,
    pub current_period: Option<(Instant, Instant)>,
    pub prices: Vec<Interval>,
}
impl UsageTimeline {
    pub fn eligible<'a, 'b>(
        &'a self,
        customer: &'b str,
        at: Instant,
    ) -> impl Iterator<Item = &'a Interval> + use<'a, 'b> {
        self.prices.iter().filter(move |p| {
            p.contains(at)
                && p.options["usage_customer_ids"]
                    .as_array()
                    .map_or(customer == self.owner, |ids| {
                        ids.iter().any(|id| id == customer)
                    })
        })
    }

    /// Join effective event bodies to service intervals. Each result is a
    /// candidate for the metric and interval filter, not a rated unit.
    pub fn candidates<'a>(
        &'a self,
        state: &'a State,
        reports: impl IntoIterator<Item = &'a Value>,
    ) -> Result<Vec<(&'a Interval, &'a Value)>> {
        let mut rows = vec![];
        for event in reports {
            let Some(customer) = crate::events::customer(state, event) else {
                continue;
            };
            let at = event["timestamp"]
                .as_str()
                .context("event timestamp")?
                .parse()?;
            let id = customer["id"].as_str().context("event customer")?;
            rows.extend(self.eligible(id, at).map(|p| (p, event)));
        }
        Ok(rows)
    }
}
pub fn usage(state: &State, id: &str) -> Result<Option<UsageTimeline>> {
    load(state, id)?.map(|s| s.usage(state.now())).transpose()
}

impl Assignment {
    pub fn plan_at(&self, at: Instant) -> &Value {
        self.versions
            .iter()
            .rev()
            .find(|v| v.at <= at)
            .map_or(&self.plan, |v| &v.plan)
    }

    pub fn phase(&self, at: Instant) -> &Phase {
        &self.phases[self
            .phases
            .partition_point(|p| p.start <= at)
            .saturating_sub(1)]
    }
}

impl Subscription {
    pub fn usage(&self, now: Instant) -> Result<UsageTimeline> {
        Ok(UsageTimeline {
            owner: self.customer["id"].as_str().context("customer")?.to_owned(),
            zone: self.zone.clone(),
            current_period: self.current_period(now)?,
            prices: self
                .intervals
                .iter()
                .filter(|p| p.price["price_type"] == "usage_price")
                .cloned()
                .collect(),
        })
    }
    pub fn start(&self) -> Instant {
        self.assignments[0].start
    }
    pub fn active(&self, now: Instant) -> bool {
        now >= self.start() && self.end.is_none_or(|end| now < end)
    }
    pub fn index(&self, now: Instant) -> usize {
        self.assignments
            .partition_point(|a| a.start <= now)
            .saturating_sub(1)
    }
    pub fn until(&self, index: usize) -> Option<Instant> {
        self.assignments
            .get(index + 1)
            .map(|a| a.start)
            .or(self.end)
    }
    pub fn phase(&self, now: Instant) -> &Phase {
        self.assignments[self.index(now)].phase(now)
    }
    pub fn term(&self, now: Instant, invoice: bool) -> Result<(Instant, Instant)> {
        let cal = Calendar::new(&self.zone)?;
        let phase = self.phase(now);
        let mut periods = vec![];
        for p in self
            .intervals
            .iter()
            .filter(|p| p.contains(now) && !p.price.is_null() && p.price["cadence"] != "one_time")
        {
            let cfg = if invoice && !p.price["invoicing_cycle_configuration"].is_null() {
                "invoicing_cycle_configuration"
            } else {
                "billing_cycle_configuration"
            };
            periods.push(cal.period(p.anchor, Cycle::from_config(&p.price[cfg])?, now)?);
        }
        let term = if invoice {
            periods.iter().min_by_key(|(_, end)| *end)
        } else {
            periods.iter().max_by_key(|(start, end)| *end - *start)
        };
        Ok(match term {
            Some(t) => *t,
            None => cal.period(phase.anchor, Cycle::Months(1), now)?,
        })
    }
    pub fn current_period(&self, now: Instant) -> Result<Option<(Instant, Instant)>> {
        if !self.active(now) {
            return Ok(None);
        }
        let i = self.index(now);
        let a = &self.assignments[i];
        let (mut start, mut end) = self.term(now, false)?;
        start = start.max(a.start);
        if let Some(stop) = self.until(i) {
            end = end.min(stop)
        }
        for cut in a
            .trial_end
            .into_iter()
            .chain(a.phases.iter().map(|p| p.start))
        {
            if cut <= now {
                start = start.max(cut)
            } else {
                end = end.min(cut)
            }
        }
        Ok(Some((start, end)))
    }
}

pub fn validate(s: &mut Subscription) -> std::result::Result<(), &'static str> {
    // Drop dependent limits only after the entire command. Removing both
    // price and adjustment explicitly in a single request must also work.
    let prices: std::collections::BTreeSet<_> = s
        .intervals
        .iter()
        .filter(|p| !p.price.is_null())
        .map(|p| p.id.clone())
        .collect();
    s.intervals.retain(|p| {
        p.price_interval_id
            .as_ref()
            .is_none_or(|id| prices.contains(id))
    });
    s.intervals.sort_by_key(|p| p.start);
    let cal = Calendar::new(&s.zone).map_err(|_| "timezone")?;
    for (i, p) in s.intervals.iter().enumerate() {
        if !p.options["coupon_id"].is_null() {
            continue;
        }
        let a = s.index(p.start);
        let boundary = s.until(a);
        if p.start < s.start()
            || p.end.is_some_and(|end| end <= p.start)
            || boundary.is_some_and(|t| p.end.is_none_or(|end| end > t))
        {
            return Err("end_date");
        }
        if !p.trial && s.assignments[a].trial_end.is_some_and(|t| t > p.start) {
            return Err("start_date");
        }
        if p.price.is_null() {
            // Validate the final timeline, including existing adjustments that
            // an edit to a price alone can broaden or leave without a target.
            if p.adjustment["is_invoice_level"] == false {
                let mut ids = s
                    .intervals
                    .iter()
                    .filter(|q| p.applies(q))
                    .map(|q| &q.price["id"]);
                // Reusing a price in adjacent intervals still targets one price.
                let first = ids.next().ok_or("is_invoice_level")?;
                if ids.any(|id| id != first) {
                    return Err("is_invoice_level");
                }
            }
            continue;
        }
        if !(1..=31).contains(&p.anchor.day) {
            return Err("billing_cycle_day");
        }
        let cycle =
            Cycle::from_config(&p.price["billing_cycle_configuration"]).map_err(|_| "duration")?;
        cal.period(p.anchor, cycle, p.start)
            .map_err(|_| "duration")?;
        for q in &s.intervals[..i] {
            if !q.price.is_null() && p.overlaps(q) {
                if q.anchor.day != p.anchor.day {
                    return Err("billing_cycle_day");
                }
                if q.price["id"] == p.price["id"] {
                    return Err("price_id");
                }
            }
        }
        let mut last = None;
        for t in &p.transitions {
            if !p.fixed()
                || !p.contains(t.effective_date)
                || last == Some(t.effective_date)
                || !t.quantity.as_f64().is_some_and(|n| n >= 0.0)
            {
                return Err("fixed_fee_quantity_transitions");
            }
            last = Some(t.effective_date);
        }
    }
    Ok(())
}
