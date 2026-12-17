use super::*;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Seat {
    pub id: String,
    pub sub: String,
    pub kind: String,
    pub external: String,
    pub created: Instant,
    pub start: Instant,
    pub end: Option<Instant>,
}

pub(super) fn occupants(state: &State, sub: &Subscription) -> Result<Vec<Seat>> {
    Ok(state
        .resources
        .get(&format!("{SEATS}{}", sub.id))
        .cloned()
        .map(serde_json::from_value)
        .transpose()?
        .unwrap_or_default())
}

pub(super) fn fee(p: &Interval) -> Option<&str> {
    if !p.fixed() {
        return None;
    }
    p.price["license_type"]["id"].as_str()
}

impl Seat {
    pub fn contains(&self, at: Instant) -> bool {
        self.start <= at && self.end.is_none_or(|end| at < end)
    }
    pub fn status(&self, now: Instant) -> &'static str {
        if self.contains(now) {
            "active"
        } else {
            "inactive"
        }
    }
    pub fn wire(&self, now: Instant) -> Value {
        json!({"id":self.id,"subscription_id":self.sub,"license_type_id":self.kind,
            "external_license_id":self.external,"start_date":self.start,"end_date":self.end,"status":self.status(now)})
    }
    // A replacement may carry the same entitlement forward without a gap.
    pub fn effective_end(&self, sub: &Subscription) -> Option<Instant> {
        let mut until = self.start;
        for p in &sub.intervals {
            if fee(p) != Some(&self.kind) || !p.contains(until) {
                continue;
            }
            let Some(end) = p.end else { return self.end };
            if self.end.is_some_and(|t| t <= end) {
                return self.end;
            }
            until = end;
        }
        Some(until)
    }
}

fn capacity(p: &Interval, at: Instant) -> Result<u64> {
    let q = p
        .transitions
        .iter()
        .rev()
        .find(|t| t.effective_date <= at)
        .map_or_else(|| p.quantity(), |t| t.quantity.clone());
    subscriptions::whole_number(&q)
}

// Evaluate the final batch on every boundary, including scheduled quantity
// cuts. A simultaneous departing occupant frees its seat before arrivals.
fn overbooked(sub: &Subscription, rows: &[Seat]) -> Result<BTreeSet<String>> {
    let mut invalid = BTreeSet::new();
    for p in &sub.intervals {
        let Some(kind) = fee(p) else { continue };
        let mut changes = BTreeMap::<Instant, Vec<(&Seat, bool)>>::new();
        changes.entry(p.start).or_default();
        for t in &p.transitions {
            changes.entry(t.effective_date).or_default();
        }
        for r in rows.iter().filter(|r| r.kind == kind) {
            let at = r.start.max(p.start);
            if !p.contains(at) {
                continue;
            }
            let end = r.effective_end(sub);
            if end.is_some_and(|t| t <= at) {
                continue;
            }
            changes.entry(at).or_default().push((r, true));
            if let Some(end) = end.filter(|t| p.contains(*t)) {
                changes.entry(end).or_default().push((r, false));
            }
        }
        let mut active = BTreeMap::new();
        for (at, mut changes) in changes {
            // A terms edit can bridge a fee gap and extend an old occupant
            // into a replacement's window, even with ample seat capacity.
            changes.sort_unstable_by_key(|(_, add)| *add);
            for (seat, add) in changes {
                if add {
                    ensure!(
                        active.insert(&seat.external, &seat.id).is_none(),
                        "overlapping external license windows"
                    );
                } else {
                    active.remove(&seat.external);
                }
            }
            if active.len() as u64 > capacity(p, at)? {
                invalid.extend(active.values().copied().cloned());
            }
        }
    }
    Ok(invalid)
}

pub(crate) fn validate_terms(state: &State, sub: &Subscription) -> Result<()> {
    for p in sub.intervals.iter().filter(|p| fee(p).is_some()) {
        subscriptions::whole_number(&p.quantity())?;
        for q in &sub.intervals {
            if p.id == q.id || q.price.is_null() || !p.overlaps(q) {
                continue;
            }
            ensure!(
                fee(q).is_none()
                    && (q.fixed()
                        || q.price["price_type"] == "usage_price"
                            && q.price["model_type"] == "unit"
                            && q.price["invoice_grouping_key"].is_null()),
                "license terms"
            );
        }
    }
    ensure!(
        overbooked(sub, &occupants(state, sub)?)?.is_empty(),
        "license capacity"
    );
    Ok(())
}

fn date(cal: &Calendar, v: &Value, default: Instant) -> Result<Instant> {
    v.as_str().map(|s| cal.parse(s)).unwrap_or(Ok(default))
}

struct Schedule<'a> {
    sub: &'a Subscription,
    cal: Calendar,
    now: Instant,
    today: Instant,
    tomorrow: Instant,
}

impl Schedule<'_> {
    // Match the read model without persisting a cutoff that a later fee
    // edit or cancellation reversal could remove.
    fn response(&self, mut seat: Seat) -> Value {
        seat.end = seat.effective_end(self.sub);
        seat.wire(self.now)
    }

    fn insert(
        &self,
        state: &mut State,
        rows: &mut Vec<Seat>,
        op: &Value,
        start: Instant,
        end: Option<Instant>,
    ) -> Result<Seat> {
        let kind = op["license_type_id"].as_str().context("type")?;
        let external = op["external_license_id"].as_str().context("external")?;
        ensure!(!external.trim().is_empty() && end.is_none_or(|t| start < t));
        ensure!(
            self.sub
                .intervals
                .iter()
                .any(|p| fee(p) == Some(kind) && p.contains(start))
        );
        let row = Seat {
            id: state.allocate("lic")?,
            sub: self.sub.id.clone(),
            kind: kind.into(),
            external: external.into(),
            created: self.now,
            start,
            end,
        };
        let until = row.effective_end(self.sub);
        ensure!(!rows.iter().any(|r| r.kind == kind
            && r.external == external
            && until.is_none_or(|e| r.start < e)
            && r.effective_end(self.sub).is_none_or(|e| e > start)));
        rows.push(row.clone());
        Ok(row)
    }

    // Work on just the windows for one (license type, external ID).
    fn set(
        &self,
        state: &mut State,
        rows: &mut Vec<Seat>,
        op: &Value,
    ) -> Result<(&'static str, Option<Seat>)> {
        let active = op["active"].as_bool().context("active")?;
        let mut at = date(&self.cal, &op["date"], self.today)?;
        if !active {
            at = at.max(self.tomorrow);
        }
        let kind = op["license_type_id"].as_str().context("type")?;
        let external = op["external_license_id"].as_str().context("external")?;
        ensure!(
            !external.trim().is_empty() && self.sub.intervals.iter().any(|p| fee(p) == Some(kind))
        );
        // Past state changes cannot silently remove actual history. A
        // repeated activation in a completed window is already satisfied.
        if active && rows.iter().any(|r| r.start > at && r.start <= self.now) {
            let existing = rows
                .iter()
                .find(|r| r.start <= at && r.effective_end(self.sub).is_none_or(|end| at < end))
                .context("later history")?;
            return Ok(("unchanged", Some(existing.clone())));
        }
        let before = rows.len();
        rows.retain(|r| r.start < at || (active && r.start == at));
        let cancelled = before != rows.len();
        if let Some(r) = rows
            .iter_mut()
            .find(|r| r.start <= at && r.effective_end(self.sub).is_none_or(|end| at < end))
        {
            let result = if active {
                if r.end.is_some_and(|end| end <= self.now) {
                    "unchanged"
                } else if r.end.take().is_some() || cancelled {
                    "reactivated"
                } else {
                    "unchanged"
                }
            } else {
                r.end = Some(at);
                "deactivated"
            };
            return Ok((result, Some(r.clone())));
        }
        let previous = rows.iter().max_by_key(|r| r.start).cloned();
        if !active {
            return Ok(if cancelled {
                ("deactivated", None)
            } else {
                ("unchanged", previous)
            });
        }
        let result = if previous.is_some() {
            "reactivated"
        } else {
            "created"
        };
        Ok((result, Some(self.insert(state, rows, op, at, None)?)))
    }

    fn bulk(
        &self,
        input: &Input,
        state: &mut State,
        rows: &mut Vec<Seat>,
        body: &Value,
    ) -> Result<Reply> {
        let ops = body["operations"].as_array().context("operations")?;
        if ops.len() > 100 {
            return Ok(validation("operations"));
        }
        let mut errors = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut results = vec![];
        for (index, op) in ops.iter().enumerate() {
            if input.invalid_operations.contains(&index) {
                errors.insert(index, "invalid operation");
                continue;
            }
            let key = (
                op["license_type_id"].as_str(),
                op["external_license_id"].as_str(),
            );
            if !seen.insert(key) {
                errors.insert(index, "duplicate license");
                continue;
            }
            // Supersession removes scheduled starts. Publish it to the
            // capacity sweep only if the replacement itself is valid.
            let same = |r: &Seat| key == (Some(r.kind.as_str()), Some(r.external.as_str()));
            let mut proposed = rows.iter().filter(|r| same(r)).cloned().collect();
            match self.set(state, &mut proposed, op) {
                Ok((result, r)) => {
                    if result != "unchanged" {
                        rows.retain(|r| !same(r));
                        rows.extend(proposed);
                    }
                    results.push((index, result, r));
                }
                Err(_) => {
                    errors.insert(index, "invalid license or date");
                }
            }
        }
        let full = overbooked(self.sub, rows)?;
        let mut data = vec![];
        for (index, result, r) in results {
            if matches!(result, "created" | "reactivated")
                && r.as_ref().is_some_and(|s| full.contains(&s.id))
            {
                errors.insert(index, "insufficient provisioned seats");
            }
            let op = &ops[index];
            data.push(json!({"result":result,"license_type_id":op["license_type_id"],
                "external_license_id":op["external_license_id"],"license":r.map(|r|self.response(r))}));
        }
        if !errors.is_empty() {
            let mut reply = validation("operations");
            reply.body["validation_errors"]=Value::Array(errors.into_iter().map(|(index,reason)|
                json!({"index":index,"field":format!("operations[{index}]"),"message":reason})).collect());
            return Ok(reply);
        }
        Ok(http::json(200, json!({"data":data})))
    }
}

pub(super) fn change(
    input: &Input,
    state: &mut State,
    sub: &Subscription,
    rows: &mut Vec<Seat>,
    body: &Value,
) -> Result<Reply> {
    let cal = Calendar::new(&sub.zone)?;
    let now = state.now();
    let schedule = Schedule {
        sub,
        now,
        today: cal.days(now, 0)?,
        tomorrow: cal.days(now, 1)?,
        cal,
    };
    if input.operation == "bulk-set-license-state" {
        return schedule.bulk(input, state, rows, body);
    }
    let end = body["end_date"]
        .as_str()
        .map(|s| schedule.cal.parse(s))
        .transpose();
    let Ok(end) = end else {
        return Ok(validation("end_date"));
    };
    if input.operation == "deactivate-license" {
        let r = rows
            .iter_mut()
            .find(|r| r.id == input.params["license_id"])
            .context("license")?;
        let at = end.unwrap_or(schedule.tomorrow);
        if at <= r.start || r.end.is_some_and(|end| at > end) {
            return Ok(validation("end_date"));
        }
        r.end = Some(at);
        return Ok(http::json(200, schedule.response(r.clone())));
    }
    let Ok(start) = date(&schedule.cal, &body["start_date"], schedule.today) else {
        return Ok(validation("start_date"));
    };
    let Ok(r) = schedule.insert(state, rows, body, start, end) else {
        return Ok(validation("license"));
    };
    if !overbooked(sub, rows)?.is_empty() {
        return Ok(validation("fixed_price_quantity"));
    }
    Ok(http::json(201, schedule.response(r)))
}
