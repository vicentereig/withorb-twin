//! Reconcile the desired period lines against durable grant identities.
//! A shortened interval keeps its last period. Assignment changes and
//! cancellation separately cap the lifetime of every outstanding grant.
use super::*;
use crate::subscriptions::{Calendar, Cycle, Interval, Subscription, whole_number};

/// Validate the allocation and return its exact numeric wire quantity.
/// Customer currency is fixed by the subscription's plan.
pub fn validate_allocation(a: &Value, currency: &str) -> Result<Value> {
    let unit = a["currency"].as_str().context("allocation currency")?;
    ensure!(!unit.trim().is_empty() && unit.len() <= 255);
    ensure!(unit == currency || !customers::is_currency(unit));
    let amount = positive(&a["amount"])?;
    if !a["per_unit_cost_basis"].is_null() {
        ensure!(decimal(&a["per_unit_cost_basis"])? >= ZERO);
    }
    let custom = &a["custom_expiration"];
    if !custom.is_null() {
        ensure!(whole_number(&custom["duration"])? > 0 && a["expires_at_end_of_cadence"].is_null());
    }
    Ok(number(amount))
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Source {
    pub subscription: String,
    pub interval: String,
    pub wire: Value,
    // Keep an expiration_change target independent of a reversible plan cutoff.
    #[serde(default)]
    pub transfer_expiry: Option<Instant>,
    retired: bool,
}

// Older snapshots used a float for the catalog wire quantity. Recover the
// exact string only for unchanged intervals. Replacements keep the price ID.
fn opening(state: &State, p: &Interval) -> Result<Decimal> {
    let quantity = p.quantity();
    if let Some(id) = p.price["id"].as_str()
        && let Some(catalog) = state.resources.get("catalog")
        && let Some(price) = catalog["prices"].get(id)
        && price["row"]["fixed_price_quantity"] == quantity
        && !price["allocation"]["amount"].is_null()
    {
        return positive(&price["allocation"]["amount"]);
    }
    let amount = decimal(&quantity)?;
    ensure!(amount >= ZERO);
    Ok(amount)
}

struct Period {
    start: Instant,
    next: Option<Instant>,
    amount: Decimal,
}

// Include one future period, even if its quantity is zero.
fn periods(cal: &Calendar, p: &Interval, base: Decimal, now: Instant) -> Result<Vec<Period>> {
    let mut result = Vec::new();
    let mut start = p.start;
    while p.contains(start) {
        let amount = p
            .transitions
            .iter()
            .rev()
            .find(|t| t.effective_date <= start)
            .map_or(Ok(base), |t| decimal(&t.quantity))?;
        let next = if p.price["cadence"] == "one_time" {
            None
        } else {
            let cycle = Cycle::from_config(&p.price["billing_cycle_configuration"])?;
            Some(cal.period(p.anchor, cycle, start)?.1)
        };
        result.push(Period {
            start,
            next,
            amount,
        });
        let Some(t) = next else { break };
        ensure!(t > start);
        if start > now {
            break;
        }
        start = t;
    }
    Ok(result)
}

// Check the proposed terms before staging and again at apply. An issued or
// paid grant survives exactly when its interval, start and amount survive.
// Transfers share their root's funding, so only inspect the root.
pub(crate) fn validate_allocation_terms(
    state: &State,
    sub: &Subscription,
    allow_corrections: bool,
) -> Result<()> {
    let mut wanted = BTreeSet::new();
    let cal = Calendar::new(&sub.zone)?;
    for p in sub
        .intervals
        .iter()
        .filter(|p| !p.price["credit_allocation"].is_null())
    {
        let base = opening(state, p)?;
        for t in &p.transitions {
            ensure!(decimal(&t.quantity)? >= ZERO);
        }
        if !allow_corrections {
            for period in periods(&cal, p, base, state.now())? {
                wanted.insert((p.id.as_str(), period.start, period.amount));
            }
        }
    }
    if allow_corrections {
        return Ok(());
    }
    let owner = sub.customer["id"].as_str().context("allocation owner")?;
    if let Some(book) = state.resources.get(&format!("ledger.book.{owner}")) {
        let blocks: Vec<Block> = serde_json::from_value(book["blocks"].clone())?;
        for b in blocks {
            let Some(a) = b.allocation else { continue };
            if a.subscription != sub.id
                || a.retired
                || b.deleted
                || b.origin.is_some()
                || wanted.contains(&(a.interval.as_str(), b.effective, b.initial))
            {
                continue;
            }
            for id in b.funding {
                let inv = state
                    .resources
                    .get(&invoice_key(&id))
                    .context("allocation invoice")?;
                ensure!(
                    inv["status"] == "draft" || inv["status"] == "void",
                    "Allocation requires an invoice credit or void"
                );
            }
        }
    }
    Ok(())
}

impl Account<'_> {
    pub(super) fn allocations(
        &mut self,
        sub: &Subscription,
        removed: &mut Vec<usize>,
    ) -> Result<()> {
        let now = self.state.now();
        let cal = Calendar::new(&sub.zone)?;
        let mut wanted = BTreeSet::new();
        for p in sub
            .intervals
            .iter()
            .filter(|p| !p.price["credit_allocation"].is_null())
        {
            let price = &p.price;
            let mut wire = price["credit_allocation"].clone();
            wire["item_id"] = price["item"]["id"].clone();
            let unit = wire["currency"].as_str().context("allocation currency")?;
            self.validate_unit(unit)?;
            let basis = &price["unit_config"]["unit_amount"];
            let cost = decimal(basis)?;
            ensure!(cost >= ZERO);
            let stop = sub.until(sub.index(p.start));
            for Period {
                start,
                next,
                amount,
            } in periods(&cal, p, opening(self.state, p)?, now)?
            {
                let custom = &wire["custom_expiration"];
                let expiry = if !custom.is_null() {
                    let n = whole_number(&custom["duration"])?;
                    ensure!(n > 0);
                    Some(if custom["duration_unit"] == "month" {
                        cal.months(start, n.try_into()?)?
                    } else {
                        cal.days(start, n)?
                    })
                } else if wire["allows_rollover"] == false {
                    next
                } else {
                    None
                };
                let expiry = expiry.into_iter().chain(stop).min();
                let existing = self.book.blocks.iter().position(|b| {
                    b.origin.is_none()
                        && b.effective == start
                        && b.allocation.as_ref().is_some_and(|a| {
                            !a.retired && a.subscription == sub.id && a.interval == p.id
                        })
                });
                if amount == ZERO {
                    // Even a skipped renewal must arrange the next lookahead.
                    self.schedule(unit, start)?;
                } else if let Some(i) = existing.filter(|&i| {
                    let b = &self.book.blocks[i];
                    b.deleted
                        || b.initial == amount
                        || (start > now && b.balance + amount >= b.initial)
                }) {
                    if !self.book.blocks[i].deleted && self.book.blocks[i].initial != amount {
                        self.resize_scheduled(i, amount, cost)?;
                    }
                    let b = &mut self.book.blocks[i];
                    wanted.insert(b.id.clone());
                    // A direct deletion remains a tombstone for this period.
                    if !b.deleted && b.expiry != expiry {
                        b.expiry = expiry;
                        if let Some(t) = expiry {
                            self.schedule(unit, t)?;
                        }
                    }
                } else {
                    let mut body = json!({"effective_date":start,"expiry_date":expiry,"per_unit_cost_basis":basis,
                        "metadata":price["metadata"],"filters":wire["filters"]});
                    if cost > ZERO {
                        body["invoice_settings"] = json!({"price":price,"item_id":wire["item_id"],
                            "auto_collection":false,"net_terms":0,"end":next.unwrap_or(start)});
                    }
                    // Already effective grants and reductions below reserved
                    // transfers require a replacement, not an in-place edit.
                    let row = self.grant(
                        unit,
                        amount,
                        credits::Posting {
                            body: &body,
                            ..credits::AUTOMATIC
                        },
                        None,
                        Some(Source {
                            subscription: sub.id.clone(),
                            interval: p.id.clone(),
                            wire: wire.clone(),
                            transfer_expiry: None,
                            retired: false,
                        }),
                    )?;
                    wanted.insert(
                        row["credit_block"]["id"]
                            .as_str()
                            .context("grant")?
                            .to_owned(),
                    );
                }
            }
        }
        for i in 0..self.book.blocks.len() {
            let b = &mut self.book.blocks[i];
            let Some(a) = &mut b.allocation else { continue };
            if a.subscription != sub.id || a.retired || b.deleted {
                continue;
            }
            if wanted.contains(&b.id) {
                continue;
            }
            // Blocks are appended in creation order, with each parent before
            // its transfers. Keep descendants only if their root survived.
            if b.origin.as_ref().is_some_and(|id| wanted.contains(id)) {
                wanted.insert(b.id.clone());
                // Older snapshots stored only the current expiry.
                let target = *a
                    .transfer_expiry
                    .get_or_insert(b.expiry.context("transfer expiry")?);
                let stop = sub.until(sub.index(b.effective));
                let expiry = stop.map_or(target, |t| t.min(target));
                if b.expiry != Some(expiry) {
                    b.expiry = Some(expiry);
                    let unit = b.unit.clone();
                    self.schedule(&unit, expiry)?;
                }
                continue;
            }
            a.retired = true;
            if b.effective > now {
                let amount = b.balance;
                for id in std::mem::take(&mut b.funding) {
                    self.state.resources.remove(&invoice_key(&id));
                    self.state
                        .resources
                        .remove(&format!("ledger.purchase.{id}"));
                }
                if amount > ZERO {
                    self.void_block(i, amount, credits::AUTOMATIC)?;
                }
            } else {
                // A backdated cut removed this entire service line.
                removed.push(i);
            }
        }
        Ok(())
    }
}
