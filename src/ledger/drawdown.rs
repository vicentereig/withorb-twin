//! Effective, replaceable view over immutable manual writes. Recalculate
//! demand using effective reports, then replay only the changed suffix.
//! Previous committed facts stay private when a correction supersedes them.
use super::charges::Demand;
use super::*;
use crate::{
    events,
    subscriptions::{self, Subscription},
};
use chrono::TimeDelta;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Projection {
    demands: Vec<Demand>,
    funds: BTreeMap<String, Fund>,
    documents: BTreeMap<String, Value>,
    grace_seconds: u32,
}

#[derive(PartialEq, Serialize, Deserialize)]
struct Fund {
    from: Instant,
    until: Option<Instant>,
    capacity: Decimal,
}

impl Fund {
    fn eligible(&self, day: Instant) -> bool {
        self.from <= day && self.until.is_none_or(|t| day < t)
    }
}

/// Latest adjusted lines and credits, even if a separate issued snapshot
/// exists. A projection disappears when all contributing usage disappears.
pub fn projected_usage<'a>(state: &'a State, customer: &str, invoice: &str) -> Option<&'a Value> {
    let book = state.resources.get(&format!("ledger.book.{customer}"))?;
    book["projection"]["documents"].get(invoice)
}

/// Freeze the current line evidence in the caller's SQLite transaction.
/// Synthetic partial-period issuance deliberately bypasses payment and tax.
pub fn issue_usage(state: &mut State, customer: &str, invoice: &str) -> Result<Value> {
    let key = invoice_key(invoice);
    ensure!(!state.resources.contains_key(&key), "already issued");
    let mut doc = projected_usage(state, customer, invoice)
        .context("usage projection")?
        .clone();
    ensure!(doc["status"] == "draft" && doc["customer"]["id"] == customer);
    doc["status"] = json!("issued");
    doc["issued_at"] = json!(state.now());
    state.resources.insert(key, doc.clone());
    Ok(doc)
}

/// Run after effective writes and scheduled transitions, in the same scope
/// and transaction. A ledger belongs to the subscription owner, regardless
/// of the customer whose usage matched the price.
pub(crate) fn reconcile(state: &mut State, runtime: &crate::runtime::Runtime) -> Result<()> {
    billing::retry_funding(state)?;
    let grace_seconds = runtime
        .grace_seconds()
        .get("reports")
        .copied()
        .unwrap_or(43200);
    let metrics = runtime
        .providers()
        .get("metrics")
        .map_or(&Value::Null, |m| &m["definitions"]);
    replay_terms(state, grace_seconds, metrics, None)
}

/// Dry runs and staged terms can replay a single payer on an isolated copy
/// without reserving credits or firing the real top-up in the enclosing state.
pub(crate) fn replay_terms(
    state: &mut State,
    grace_seconds: u32,
    metrics: &Value,
    only: Option<&str>,
) -> Result<()> {
    let mut owners = BTreeMap::<String, Vec<Subscription>>::new();
    for (key, row) in &state.resources {
        if let Some(id) = key.strip_prefix(subscriptions::PREFIX)
            && let Some(owner) = row["customer"]["id"].as_str()
            && only.is_none_or(|id| id == owner)
            && (state
                .resources
                .contains_key(&format!("ledger.book.{owner}"))
                || row["intervals"].as_array().is_some_and(|ps| {
                    ps.iter()
                        .any(|p| !p["price"]["credit_allocation"].is_null())
                }))
            && let Some(sub) = subscriptions::load(state, id)?
        {
            owners.entry(owner.to_owned()).or_default().push(sub);
        }
    }
    for (id, subs) in owners {
        let customer = customers::resolve(state, Some(&id), None).context("payer")?;
        let mut a = Account::load(state, customer)?;
        let mut removed = Vec::new();
        for sub in &subs {
            a.allocations(sub, &mut removed)?;
        }
        let changed = removed
            .iter()
            .map(|&i| a.book.blocks[i].unit.clone())
            .collect();
        a.delete_blocks(&removed)?;
        if a.book.blocks.is_empty() {
            // A zero opening quantity still schedules a renewal. Persist the
            // wakeup key so subsequent writes cannot enqueue duplicates.
            if !a.book.scheduled.is_empty() {
                a.save()?;
            }
            continue;
        }
        let mut next = Projection {
            grace_seconds,
            ..Projection::default()
        };
        for sub in &subs {
            a.charges(sub, metrics, &mut next.demands, &mut next.documents)?;
        }
        next.demands.sort();
        // Reports can arrive up to five minutes before occurrence.
        let future = events::for_stage(a.state, crate::runtime::Stage::Ledger)?
            .into_iter()
            .filter_map(|row| row["timestamp"].as_str()?.parse::<Instant>().ok())
            .filter(|t| *t > a.state.now())
            .min();
        if let Some(t) = future {
            a.schedule(&a.book.blocks[0].unit.clone(), t)?;
        }
        a.refresh(next, changed)?;
        a.save()?;
    }
    Ok(())
}

fn automatic(row: &Value) -> bool {
    row["entry_type"] == "credit_block_expiry" || !row["price_id"].is_null()
}

fn effective(row: &Value) -> Result<Instant> {
    Ok(serde_json::from_value(
        row.get("effective_date")
            .unwrap_or(&row["created_at"])
            .clone(),
    )?)
}

impl Account<'_> {
    /// Payment and funding voids change supply without changing rated demand.
    pub(super) fn funding_changed(&mut self) -> Result<()> {
        if self.book.projection.funds.is_empty() && self.book.projection.demands.is_empty() {
            return Ok(());
        }
        let next = Projection {
            demands: self.book.projection.demands.clone(),
            documents: self.book.projection.documents.clone(),
            grace_seconds: self.book.projection.grace_seconds,
            ..Projection::default()
        };
        self.refresh(next, BTreeSet::new())
    }

    fn refresh(&mut self, mut next: Projection, mut changed: BTreeSet<String>) -> Result<()> {
        let grace = TimeDelta::seconds(next.grace_seconds.into());
        let before = self.book.blocks.len();
        changed.extend(self.replay(&mut next, grace)?);
        for unit in changed {
            self.evaluate(&unit)?;
        }
        // An immediately funded purchase may cover residual arrears. Include
        // it in this write, without evaluating the threshold a second time.
        if self.book.blocks[before..].iter().any(|b| !b.pending) {
            self.replay(&mut next, grace)?;
        }
        for doc in next.documents.values_mut() {
            charges::settle(doc, &self.book.entries)?;
        }
        self.book.projection = next;
        Ok(())
    }

    // Paid, manual and transferred amounts have already been posted by
    // ORB-17. Add back only the replaceable deductions and residual expiries.
    fn capacity(&self) -> Result<BTreeMap<String, Fund>> {
        let mut funds = BTreeMap::new();
        for b in &self.book.blocks {
            if b.deleted
                || b.pending
                || b.funding.iter().any(|id| {
                    self.state
                        .resources
                        .get(&invoice_key(id))
                        .is_some_and(|v| v["status"] == "void")
                })
            {
                continue;
            }
            funds.insert(
                b.id.clone(),
                Fund {
                    from: b.activated.unwrap_or(b.effective).max(b.effective),
                    until: b.expiry,
                    capacity: b.balance,
                },
            );
        }
        for row in self.book.entries.iter().filter(|r| automatic(r)) {
            if let Some(f) = funds.get_mut(row["credit_block"]["id"].as_str().context("block")?) {
                f.capacity += decimal(&row["amount"])?;
            }
        }
        Ok(funds)
    }

    fn replay(&mut self, next: &mut Projection, grace: TimeDelta) -> Result<BTreeSet<String>> {
        let now = self.state.now();
        let old = &self.book.projection;
        next.funds = self.capacity()?;
        let mut first = old
            .demands
            .iter()
            .collect::<BTreeSet<_>>()
            .symmetric_difference(&next.demands.iter().collect())
            .map(|d| d.day)
            .min();
        for (id, f) in old.funds.iter().chain(&next.funds) {
            if old.funds.get(id) != next.funds.get(id) {
                first = Some(first.map_or(f.from, |t| t.min(f.from)));
            }
        }
        // A scheduled allocation can reach its cutoff with identical
        // capacity and demand. Post the remaining balance at that instant.
        for b in &self.book.blocks {
            if b.allocation.is_some()
                && b.balance > ZERO
                && let Some(t) = next.funds.get(&b.id).and_then(|f| f.until)
                && t <= now
            {
                first = Some(first.map_or(t, |prior| prior.min(t)));
            }
        }
        // Expiration can close a pending balance without any usage change.
        for i in 0..self.book.entries.len() {
            let row = &self.book.entries[i];
            if row["entry_type"] == "credit_block_expiry" && row.get("effective_date").is_none() {
                let t = effective(row)?;
                let unit = row["currency"].as_str().context("unit")?.to_owned();
                self.book.entries[i]["effective_date"] = json!(t);
                if now < t + grace {
                    self.book.entries[i]["entry_status"] = json!("pending");
                    self.schedule(&unit, t + grace)?;
                }
            } else if row["entry_status"] == "pending" {
                let t = effective(row)?;
                let cutoff = if row["entry_type"] == "credit_block_expiry" {
                    t
                } else {
                    self.calendar(t, 1, "day")?
                };
                if now >= cutoff + grace {
                    self.book.entries[i]["entry_status"] = json!("committed");
                }
            }
        }
        let Some(first) = first.filter(|t| *t <= now) else {
            return Ok(BTreeSet::new());
        };
        let mut prior = Vec::new();
        let mut available: BTreeMap<_, _> = next
            .funds
            .iter()
            .map(|(id, f)| (id.clone(), f.capacity))
            .collect();
        for row in std::mem::take(&mut self.book.entries) {
            if automatic(&row) {
                if effective(&row)? >= first {
                    prior.push(row);
                    continue;
                }
                if let Some(left) =
                    available.get_mut(row["credit_block"]["id"].as_str().context("block")?)
                {
                    *left -= decimal(&row["amount"])?;
                }
            }
            self.book.entries.push(row);
        }
        let mut days = BTreeMap::<Instant, Vec<&Demand>>::new();
        for d in next.demands.iter().filter(|d| d.day >= first) {
            days.entry(d.day).or_default().push(d);
        }
        for f in next.funds.values() {
            if let Some(t) = f.until.filter(|t| *t >= first && *t <= now) {
                days.entry(t).or_default();
            }
        }
        for (day, charges) in days {
            let mut totals = BTreeMap::<String, Decimal>::new();
            for b in &self.book.blocks {
                if let Some(f) = next.funds.get(&b.id)
                    && f.from <= day
                    && f.until.is_none_or(|t| t >= day)
                {
                    *totals.entry(b.unit.clone()).or_default() += available[&b.id];
                }
            }
            for (unit, debt) in &self.book.excess {
                *totals.entry(unit.clone()).or_default() -= debt;
            }
            for i in 0..self.book.blocks.len() {
                let b = &self.book.blocks[i];
                if b.expiry == Some(day)
                    && let Some(left) = available.get_mut(&b.id)
                    && *left > ZERO
                {
                    let take = std::mem::take(left);
                    let total = totals.entry(b.unit.clone()).or_default();
                    self.post(
                        i,
                        take,
                        total,
                        &mut prior,
                        PostingDate {
                            day,
                            cutoff: day + grace,
                            demand: None,
                        },
                    )?;
                }
            }
            for d in charges {
                let mut order = vec![];
                for (i, b) in self.book.blocks.iter().enumerate() {
                    if b.unit == d.unit
                        && next.funds.get(&b.id).is_some_and(|f| f.eligible(day))
                        && available[&b.id] > ZERO
                        && b.filters.iter().all(|filter| {
                            let hit = filter["values"]
                                .as_array()
                                .is_some_and(|ids| ids.iter().any(|v| *v == d.item));
                            filter["field"] == "item_id"
                                && hit == (filter["operator"] == "includes")
                        })
                    {
                        order.push((
                            b.filters.is_empty(),
                            b.expiry.unwrap_or(Instant::MAX_UTC),
                            b.basis.as_deref().unwrap_or("0").parse::<Decimal>()?,
                            b.created,
                            b.id.clone(),
                            i,
                        ));
                    }
                }
                order.sort_unstable();
                let mut remaining = d.amount;
                let cutoff = self.calendar(day, 1, "day")? + grace;
                for (.., id, i) in order {
                    let left = available.get_mut(&id).context("available")?;
                    let take = remaining.min(*left);
                    *left -= take;
                    remaining -= take;
                    self.post(
                        i,
                        take,
                        totals.entry(d.unit.clone()).or_default(),
                        &mut prior,
                        PostingDate {
                            day,
                            cutoff,
                            demand: Some(d),
                        },
                    )?;
                    if remaining == ZERO {
                        break;
                    }
                }
            }
        }
        self.book.superseded.extend(
            prior
                .into_iter()
                .filter(|r| r["entry_status"] == "committed"),
        );
        let mut changed = BTreeSet::new();
        for b in &mut self.book.blocks {
            if let Some(left) = available.get(&b.id)
                && b.balance != *left
            {
                ensure!(*left >= ZERO);
                b.balance = *left;
                changed.insert(b.unit.clone());
            }
        }
        Ok(changed)
    }

    fn post(
        &mut self,
        i: usize,
        take: Decimal,
        total: &mut Decimal,
        prior: &mut Vec<Value>,
        date: PostingDate,
    ) -> Result<()> {
        let b = &self.book.blocks[i];
        let unit = b.unit.clone();
        let reference = b.reference();
        let start = *total;
        *total -= take;
        let mut extra = match date.demand {
            Some(d) => {
                json!({"entry_type":"decrement","price_id":d.price,"invoice_id":d.invoice,"event_id":null})
            }
            None => json!({"entry_type":"credit_block_expiry"}),
        };
        let pending = self.state.now() < date.cutoff;
        if pending {
            self.schedule(&unit, date.cutoff)?;
        }
        if let Some(pos) = prior.iter().position(|r| {
            r["credit_block"] == reference
                && r["price_id"] == extra["price_id"]
                && r["invoice_id"] == extra["invoice_id"]
                && effective(r).ok() == Some(date.day)
                && r["amount"] == number(take)
                && r["starting_balance"] == number(start)
                && r["ending_balance"] == number(*total)
        }) {
            self.book.entries.push(prior.remove(pos));
        } else {
            extra["effective_date"] = json!(date.day);
            extra["ending_balance"] = number(*total);
            if pending {
                extra["entry_status"] = json!("pending");
            }
            self.entry(&unit, reference, take, start, credits::AUTOMATIC, extra)?;
        }
        Ok(())
    }
}

struct PostingDate<'a> {
    day: Instant,
    cutoff: Instant,
    demand: Option<&'a Demand>,
}
