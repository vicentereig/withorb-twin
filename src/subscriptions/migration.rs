//! Migration batches are scheduled on the scoped virtual clock. Each row
//! builds its own candidate timeline and commits only after validation.
use super::*;
use crate::runtime::JobKind;
use anyhow::{bail, ensure};
use billing::{Billing, Offline};

pub const MIGRATION: &str = "terms.migration.";

fn array(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}

fn selected(s: &Subscription, job: &Value, at: Instant) -> bool {
    let b = &job["body"];
    let a = &s.assignments[s.index(at)];
    let plan = a.plan_at(at);
    if plan["id"] != job["info"]["plan_id"] || s.end.is_some_and(|e| e <= at || e == s.start()) {
        return false;
    }
    if let Some(ids) = b["included_subscription_ids"].as_array() {
        return ids.iter().any(|id| id == &s.id);
    }
    let status = if s.active(at) { "active" } else { "upcoming" };
    b["statuses"]
        .as_array()
        .map_or(status == "active", |list| list.iter().any(|v| v == status))
        && b["plan_version_numbers"]
            .as_array()
            .is_none_or(|list| list.contains(&plan["version"]))
        && b["in_trial"]
            .as_bool()
            .is_none_or(|yes| yes == (s.active(at) && a.trial_end.is_some_and(|t| at < t)))
        && !array(&b["excluded_subscription_ids"])
            .iter()
            .any(|v| v == &s.id)
}

fn timing(s: &Subscription, job: &Value, at: Instant) -> Result<Instant> {
    let cal = Calendar::new(&s.zone)?;
    let i = s.index(at);
    let entry = s.assignments[i].start;
    let now = at.max(entry);
    let date = match job["body"]["effective_time"].as_str() {
        Some("immediately") => now,
        Some("requested_date") => {
            cal.parse(job["body"]["effective_date"].as_str().context("date")?)?
        }
        Some("start_of_term") => s.term(now, false)?.0,
        Some("end_of_term") => s.term(now, false)?.1,
        Some("start_of_invoice" | "end_of_invoice") => {
            let mut periods = vec![];
            for p in s.intervals.iter().filter(|p| {
                p.contains(now) && !p.price.is_null() && p.price["cadence"] != "one_time"
            }) {
                let cycle = Cycle::from_config(&p.price["billing_cycle_configuration"])?;
                periods.push(cal.period(p.anchor, cycle, now)?);
            }
            if periods.is_empty() {
                periods.push(s.term(now, true)?);
            }
            if job["body"]["effective_time"] == "start_of_invoice" {
                periods.iter().map(|p| p.0).max().unwrap()
            } else {
                periods.iter().map(|p| p.1).chain(s.until(i)).min().unwrap()
            }
        }
        _ => bail!("timing"),
    };
    Ok(date.max(entry))
}

fn subscriptions(state: &State, job: &Value) -> Result<Vec<Subscription>> {
    let at = serde_json::from_value(job["created_at"].clone())?;
    let mut result = vec![];
    for key in state.resources.keys() {
        if let Some(id) = key.strip_prefix(PREFIX)
            && let Some(s) = load(state, id)?
            && s.created_at <= at
            && selected(&s, job, at)
        {
            result.push(s);
        }
    }
    Ok(result)
}

fn contains(plan: &Value, field: &str, def: &Value) -> bool {
    array(&plan[field])
        .iter()
        .any(|q| q["id"] == def["id"] && q["plan_phase_order"] == def["plan_phase_order"])
}

/// Return the source of the requested delta and the plan to display. The
/// displayed version may cover a gap. The pinned jobs retain the original
/// adjacent deltas even when a later version takes effect first.
fn delta<'a>(
    state: &State,
    a: &'a Assignment,
    cut: Instant,
    job: &'a Value,
) -> Result<Option<(&'a Value, &'a Value)>> {
    let active = a.plan_at(cut);
    let target = &job["plan"];
    let number = target["version"].as_u64().context("version")?;
    if active["version"] == number {
        return Ok(None);
    }
    let mut base = &a.plan;
    let mut applied = Vec::new();
    for version in &a.versions {
        let prior = state
            .resources
            .get(&format!("{MIGRATION}{}", version.migration))
            .context("missing migration history")?;
        let n = prior["plan"]["version"].as_u64().context("version")?;
        if version.at > cut {
            if n == number {
                return Ok(None);
            }
        } else if n <= base["version"].as_u64().context("version")? {
            // Returning to the original (or an older) pin resets the baseline.
            base = &prior["plan"];
            applied.clear();
        } else {
            applied.push(prior);
        }
    }
    if number <= base["version"].as_u64().context("version")? {
        return Ok(Some((active, target)));
    }
    if applied.iter().any(|j| j["plan"]["version"] == number) {
        return Ok(None);
    }
    let previous = &job["previous"];
    for field in ["prices", "adjustments"] {
        for def in array(&previous[field]) {
            if contains(target, field, def) {
                continue;
            }
            // Check plan lineage, independent of subscription overrides. A
            // local removal must stay removed when its plan price is replaced.
            let mut present = contains(base, field, def);
            for prior in &applied {
                let added = contains(&prior["plan"], field, def);
                if added != contains(&prior["previous"], field, def) {
                    present = added;
                }
            }
            ensure!(present, "missing prerequisite");
        }
    }
    let display = if active["version"].as_u64() > Some(number) {
        active
    } else {
        target
    };
    Ok(Some((previous, display)))
}

/// Pin the candidate set and timing at submission. The worker rechecks
/// assignment identity and locks after grace before changing any terms.
pub fn prepare(state: &State, job: &mut Value) -> Result<()> {
    let at = serde_json::from_value(job["created_at"].clone())?;
    let mut candidates = serde_json::Map::new();
    for s in subscriptions(state, job)? {
        let cut = timing(&s, job, at)?;
        let a = &s.assignments[s.index(at)];
        delta(state, a, cut, job)?;
        candidates.insert(s.id.clone(), json!({"assignment":a.id,"cut":cut}));
    }
    job["candidates"] = Value::Object(candidates);
    Ok(())
}

pub(crate) fn process(
    state: &mut State,
    id: &str,
    runtime: &crate::runtime::Runtime,
) -> Result<()> {
    let key = format!("{MIGRATION}{id}");
    let mut job = state.resources.remove(&key).context("migration")?;
    let now = state.now();
    let at = serde_json::from_value(job["created_at"].clone())?;
    if job["info"]["status"] == "not_started" {
        let mut rows = vec![];
        for sid in job["candidates"].as_object().context("candidates")?.keys() {
            let Some(s) = load(state, sid)? else { continue };
            let Some(c) = customers::resolve(state, s.customer["id"].as_str(), None) else {
                continue;
            };
            rows.push(
                json!({"id":s.id,"subscription_id":s.id,"created_at":s.created_at,
                "customer":{"id":c["id"],"external_customer_id":c["external_customer_id"]},
                "status":"scheduling","effective_date":null,"failure_reason":null}),
            );
        }
        job["rows"] = json!(rows);
        job["info"]["started_at"] = json!(now);
        job["info"]["status"] = json!("in_progress");
        crate::alerts::producers::migration(state, &job, "started")?;
    } else if job["info"]["status"] == "in_progress"
        && let Some(i) = array(&job["rows"])
            .iter()
            .position(|r| r["status"] == "scheduling")
    {
        let sid = job["rows"][i]["id"]
            .as_str()
            .context("subscription")?
            .to_owned();
        let mut candidate: State = serde_json::from_slice(&serde_json::to_vec(state)?)?;
        let outcome = apply(&mut candidate, &sid, &job, at, runtime);
        if outcome.is_ok() {
            *state = candidate;
        }
        let row = &mut job["rows"][i];
        match outcome {
            Ok(Some(cut)) => {
                row["status"] = json!(if cut > now { "scheduled" } else { "completed" });
                row["effective_date"] = json!(cut);
            }
            Ok(None) => row["status"] = json!("skipped"),
            Err(e) => {
                row["status"] = json!("failed");
                row["failure_reason"] = json!(e.to_string());
            }
        }
    }
    if job["info"]["status"] == "in_progress" {
        if array(&job["rows"])
            .iter()
            .any(|v| v["status"] == "scheduling")
        {
            state.schedule(now, -10, id, None, JobKind::Migration)?;
        } else {
            let failed = array(&job["rows"]).iter().any(|v| v["status"] == "failed");
            job["info"]["status"] = json!(if failed { "action_needed" } else { "completed" });
            job["info"]["ended_at"] = json!(now);
            crate::alerts::producers::migration(state, &job, "completed")?;
        }
    }
    state.resources.insert(key, job);
    Ok(())
}

fn apply(
    state: &mut State,
    id: &str,
    job: &Value,
    at: Instant,
    runtime: &crate::runtime::Runtime,
) -> Result<Option<Instant>> {
    let Some(original) = load(state, id)? else {
        return Ok(None);
    };
    let mut s = original.clone();
    let i = s.index(at);
    let cut: Instant = serde_json::from_value(job["candidates"][id]["cut"].clone())?;
    let until = s.until(i);
    let a = &s.assignments[i];
    let target = &job["plan"];
    let active = a.plan_at(cut);
    if pending_id(state, id).is_some()
        || job["candidates"][id]["assignment"] != a.id
        || active["id"] != target["id"]
        || until.is_some_and(|t| t <= cut)
    {
        return Ok(None);
    }
    let Some((source, display)) = delta(state, a, cut, job)? else {
        return Ok(None);
    };
    let cal = Calendar::new(&s.zone)?;
    let fixed_cut = if job["body"]["effective_time"] == "immediately" {
        cal.days(cut, 0)?.max(a.start)
    } else {
        cut
    };
    let allowed = job["body"]["allow_invoice_credit_or_void"] != false;
    let customer =
        customers::resolve(state, s.customer["id"].as_str(), None).context("inactive customer")?;
    let mut owners = vec![customer["id"].clone()];
    owners.extend(
        array(&customer["hierarchy"]["children"])
            .iter()
            .map(|c| c["id"].clone()),
    );
    let mut add = vec![];
    let mut changed = vec![];
    let mut correction = false;
    for (field, replaces) in [
        ("prices", "replaces_price_id"),
        ("adjustments", "replaces_adjustment_id"),
    ] {
        let prices = field == "prices";
        let old = array(&source[field]);
        let new = array(&target[field]);
        for def in old {
            let same = new
                .iter()
                .find(|q| q["id"] == def["id"] && q["plan_phase_order"] == def["plan_phase_order"]);
            if same.is_some_and(|q| prices || q == def) {
                continue;
            }
            let replacement = same.or_else(|| {
                new.iter()
                    .find(|q| q[replaces] == def["id"] || def[replaces] == q["id"])
            });
            if prices
                && array(&a.overrides["price_overrides"])
                    .iter()
                    .any(|w| w["id"] == def["id"])
            {
                continue;
            }
            for p in &mut s.intervals {
                let current = if prices { &p.price } else { &p.adjustment };
                if current["id"] != def["id"]
                    || p.start < a.start
                    || until.is_some_and(|t| p.start >= t)
                {
                    continue;
                }
                let boundary = if p.fixed() { fixed_cut } else { cut };
                if p.end.is_some_and(|t| t <= boundary) {
                    continue;
                }
                if prices {
                    changed.push(def["id"].clone());
                    if p.fixed()
                        && p.price["billing_mode"] == "in_advance"
                        && p.start <= state.now()
                        && fixture::quantity(p, boundary.max(p.start))
                            .as_f64()
                            .is_some_and(|q| q > 0.0)
                        && p.price["unit_config"]["unit_amount"]
                            .as_str()
                            .and_then(|v| v.parse::<rust_decimal::Decimal>().ok())
                            .is_none_or(|v| !v.is_zero())
                    {
                        let cycle = Cycle::from_config(&p.price["billing_cycle_configuration"])?;
                        let (lo, _) = cal.period(p.anchor, cycle, boundary)?;
                        let charged = lo.max(p.start);
                        let free = original.intervals.iter().any(|a| {
                            a.adjustment["percentage_discount"].as_f64() == Some(1.0)
                                && a.applies(p)
                                && a.contains(charged)
                        });
                        let issued = fixture::issued_fee(state, id, p, boundary.max(p.start))?
                            .or_else(|| a.settings["auto_issuance"].as_bool())
                            .or_else(|| customer["auto_issuance"].as_bool())
                            .unwrap_or(true);
                        correction |= issued
                            && !free
                            && (boundary <= state.now() || lo < boundary && lo <= state.now());
                    }
                }
                if let Some(next) = replacement {
                    let mut q = p.clone();
                    q.start = q.start.max(boundary);
                    q.id = state.allocate(if prices { "pi" } else { "ai" })?;
                    if prices {
                        q.price = next.clone();
                        if q.fixed() && p.fixed() {
                            let qty = p
                                .transitions
                                .iter()
                                .rev()
                                .find(|t| t.effective_date < q.start)
                                .map_or_else(|| p.quantity(), |t| t.quantity.clone());
                            q.price["fixed_price_quantity"] = qty;
                        }
                        q.transitions.retain(|t| t.effective_date >= q.start);
                    } else {
                        q.adjustment = next.clone()
                    }
                    add.push(q);
                }
                if prices && !p.fixed() || p.price["billing_mode"] == "in_arrear" {
                    p.options["can_defer_billing"] =
                        json!(job["body"]["can_defer_billing"] == true);
                }
                p.end = Some(boundary);
                p.transitions.retain(|t| t.effective_date < boundary);
            }
        }
        // Replacement rows are introduced only by splitting existing windows.
        // A missing source window represents a local override or removal.
        for def in new {
            if old.iter().any(|q| {
                q["id"] == def["id"] || def[replaces] == q["id"] || q[replaces] == def["id"]
            }) {
                continue;
            }
            let boundary = if def["price_type"] == "fixed_price" {
                fixed_cut
            } else {
                cut
            };
            for (n, phase) in a
                .phases
                .iter()
                .enumerate()
                .filter(|(_, p)| p.order == def["plan_phase_order"])
            {
                let end = a.phases.get(n + 1).map(|p| p.start).or(until);
                let start = phase.start.max(boundary);
                if end.is_some_and(|t| t <= start) {
                    continue;
                }
                let mut options = json!({"can_defer_billing":false,"filter":null,"metric_parameter_overrides":null,"usage_customer_ids":null});
                if prices && def["price_type"] == "usage_price" {
                    options["usage_customer_ids"] = json!(owners)
                }
                add.push(Interval {
                    id: state.allocate(if prices { "pi" } else { "ai" })?,
                    start,
                    end,
                    anchor: phase.anchor,
                    custom_day: false,
                    trial: false,
                    price: if prices { def.clone() } else { Value::Null },
                    adjustment: if prices { Value::Null } else { def.clone() },
                    price_interval_id: None,
                    options,
                    transitions: vec![],
                });
            }
        }
    }
    for p in &s.intervals {
        if !p.adjustment.is_null()
            && p.end.is_none_or(|t| t > cut)
            && until.is_none_or(|t| p.start < t)
            && !array(&source["adjustments"])
                .iter()
                .any(|d| d["id"] == p.adjustment["id"])
            && array(&p.adjustment["applies_to_price_ids"])
                .iter()
                .any(|id| changed.contains(id))
        {
            bail!("Subscription adjustment targets a modified price")
        }
    }
    ensure!(
        allowed || !correction,
        "Advance fee requires an invoice credit or void"
    );
    let plan = display.clone();
    let forward = active["version"].as_u64() < target["version"].as_u64();
    s.intervals
        .retain(|p| p.end.is_none_or(|end| p.start < end));
    s.intervals.extend(add);
    validate(&mut s).map_err(|field| anyhow::anyhow!("Invalid {field}"))?;
    let versions = &mut s.assignments[i].versions;
    // A lower-numbered independent delta scheduled later must not
    // roll the public plan back when it eventually becomes effective.
    if forward {
        for v in versions
            .iter_mut()
            .filter(|v| v.at > cut && v.plan["version"].as_u64() < target["version"].as_u64())
        {
            v.plan = target.clone();
        }
    }
    versions.push(Version {
        at: cut,
        plan,
        migration: job["info"]["id"].as_str().context("migration")?.to_owned(),
    });
    versions.sort_by_key(|v| v.at);
    Offline(&job["billing"]).reconcile(state, Some(&original), &s, allowed)?;
    let response = s.render(customer, state.now(), false)?;
    let diff = crate::invoices::InvoiceDiff::project(
        state,
        Some(&original),
        &s,
        &response,
        &crate::invoices::Config::runtime(runtime),
        allowed,
    )?;
    diff.apply(state)?;
    crate::alerts::producers::terms(state, Some(&original), &s)?;
    state.resources.insert(format!("{PREFIX}{id}"), json!(s));
    Ok(Some(cut))
}
