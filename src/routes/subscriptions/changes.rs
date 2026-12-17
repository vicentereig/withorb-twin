use super::*;
use chrono::TimeDelta;

// Truncation is intentionally lossy. Only endpoints still touching the
// boundary can be extended when the corresponding action is unscheduled.
pub(super) fn cut(s: &mut Subscription, at: Instant) {
    let start = s.start();
    let keep = s.assignments.partition_point(|a| a.start < at).max(1);
    let next = s.assignments.get(keep).map(|a| a.start);
    s.assignments.truncate(keep);
    if let Some(a) = s.assignments.last_mut() {
        a.versions.retain(|v| v.at < at);
        if let Some(trial) = a.trial_end.filter(|t| *t >= at) {
            // A switch or cancellation can leave no paid days. Keep only the
            // opening rows, never rows from a replacement plan at the same time.
            if at > start && next != Some(trial) && a.post_trial.is_empty() {
                a.post_trial = s
                    .intervals
                    .iter()
                    .filter(|p| p.start == trial && !p.trial)
                    .cloned()
                    .collect();
            }
            a.trial_end = Some(at);
            a.phases[0].start = at;
        }
        a.phases
            .truncate(a.phases.partition_point(|p| p.start < at).max(1));
    }
    // Independent redemptions follow a subscription across plan switches.
    // The coupon module re-bounds them against any new cancellation.
    s.intervals.retain(|p| {
        p.start < at || (!p.options["coupon_id"].is_null() && p.options["assignment"].is_null())
    });
    for p in &mut s.intervals {
        if p.end.is_none_or(|t| t > at) {
            p.end = Some(at)
        }
        p.transitions.retain(|t| t.effective_date < at);
    }
}
fn restore_paid(s: &mut Subscription, i: usize, start: Instant, end: Option<Instant>) {
    let anchor = s.assignments[i].phases[0].anchor;
    for mut p in s.assignments[i].post_trial.drain(..) {
        p.inherit_anchor(anchor);
        p.start = start;
        p.end = end;
        p.transitions.clear();
        s.intervals.push(p);
    }
}
fn extend(s: &mut Subscription, at: Instant, end: Option<Instant>) {
    for p in &mut s.intervals {
        if p.end == Some(at) && !p.trial {
            p.end = end
        }
    }
    let i = s.index(at);
    restore_paid(s, i, at, end);
}
fn shifted(at: Instant, delta: TimeDelta) -> Result<Instant> {
    at.checked_add_signed(delta).ok_or(Invalid("date"))
}
impl Command<'_, '_> {
    pub(super) fn change(&mut self, s: &mut Subscription, body: &Value) -> Result<()> {
        let now = self.state.now();
        let i = s.index(now);
        match self.input.operation {
            "unschedule-cancellation" => {
                let at = s.end.filter(|_| s.active(now)).ok_or(Invalid("end_date"))?;
                extend(s, at, None);
                s.end = None;
            }
            "unschedule-plan-change" => {
                let at = s.assignments.get(i + 1).ok_or(Invalid("plan_id"))?.start;
                cut(s, at);
                extend(s, at, s.end);
            }
            "trigger-phase" => self.phase(s, body)?,
            "update-trial" => self.trial(s, body)?,
            "cancel-subscription" | "schedule-plan-change" => {
                let cancel = self.input.operation == "cancel-subscription";
                let (key, date) = if cancel {
                    ("cancel_option", "cancellation_date")
                } else {
                    ("change_option", "change_date")
                };
                if s.end.is_some_and(|e| e <= now || e == s.start()) {
                    return Err(Invalid("end_date"));
                }
                let at = match (body[key].as_str(), body[date].is_null()) {
                    (Some("immediate"), true) if cancel => now.max(s.start()),
                    (Some("immediate"), true) => now,
                    (Some("requested_date"), false) => parse(&self.cal, &body[date])?,
                    (Some("end_of_subscription_term"), true) => s.term(now, false)?.1,
                    _ => return Err(Invalid(date)),
                };
                if at < s.start()
                    || s.end.is_some_and(|end| at > end)
                    || now < s.start() && cancel && body[key] != "immediate"
                {
                    return Err(Invalid(date));
                }
                cut(s, at);
                if cancel {
                    s.end = Some(at);
                } else {
                    let (plan, defs) = self.book.subscription_plan(body)?;
                    if plan["invoicing_currency"] != s.currency {
                        return Err(Invalid("currency"));
                    }
                    s.end = None;
                    self.assign(s, body, at, plan, &defs)?;
                }
            }
            _ => return Err(Invalid("operation")),
        }
        Ok(())
    }
    fn trial(&self, s: &mut Subscription, body: &Value) -> Result<()> {
        let now = self.state.now();
        let i = s.index(now);
        let a = &s.assignments[i];
        let old = a.trial_end.ok_or(Invalid("trial_end_date"))?;
        let new = if body["trial_end_date"] == "immediate" {
            now
        } else {
            parse(&self.cal, &body["trial_end_date"])?
        };
        let until = s.until(i);
        if new < a.start || until.is_some_and(|end| new > end) {
            return Err(Invalid("trial_end_date"));
        }
        let shift = body["shift"] == true;
        let delta = new - old;
        let entry = a.start;
        let move_at = |t| {
            if t == old || shift && t > old {
                shifted(t, delta)
            } else {
                Ok(t)
            }
        };
        let last = if shift { s.assignments.len() } else { i + 1 };
        for a in &mut s.assignments[i..last] {
            let mut anchor = a.phases[0].anchor;
            if a.start > entry {
                a.start = move_at(a.start)?;
                if let Some(alignment) = a.overrides["billing_cycle_alignment"].as_str() {
                    anchor =
                        self.cal
                            .anchor(a.start, &Value::Null, alignment == "plan_change_date")?;
                }
            }
            // Recompute from the local effective date, carrying the result
            // forward until another phase requests its own alignment.
            for phase in &mut a.phases {
                phase.start = move_at(phase.start)?;
                if array(&a.overrides["aligned_phases"]).contains(&phase.order) {
                    anchor = self.cal.anchor(phase.start, &Value::Null, true)?;
                }
                phase.anchor = anchor;
            }
            if a.phases.windows(2).any(|p| p[0].start >= p[1].start) {
                return Err(Invalid("trial_end_date"));
            }
        }
        s.assignments[i].trial_end = (new != entry).then_some(new);
        for index in 0..s.intervals.len() {
            let start = s.intervals[index].start;
            if start < entry || !shift && until.is_some_and(|end| start >= end) {
                continue;
            }
            let moved = move_at(start)?;
            let anchor = s.phase(moved).anchor;
            let p = &mut s.intervals[index];
            p.start = moved;
            p.inherit_anchor(anchor);
            p.end = p.end.map(move_at).transpose()?;
            if shift {
                for t in &mut p.transitions {
                    t.effective_date = move_at(t.effective_date)?;
                }
            }
        }
        if shift {
            s.end = s.end.map(move_at).transpose()?
        } else if until == Some(old) && new < old {
            restore_paid(s, i, new, until);
        } else if until == Some(new) && old < new {
            // A later edit can shorten this trial again.
            s.assignments[i].post_trial = s
                .intervals
                .iter()
                .filter(|p| !p.trial && p.start == new && p.end == Some(new))
                .cloned()
                .collect();
        }
        s.intervals.retain(|p| p.end != Some(p.start));
        Ok(())
    }
    fn phase(&self, s: &mut Subscription, body: &Value) -> Result<()> {
        let now = self.state.now();
        let i = s.index(now);
        let at = if body["effective_date"].is_null() {
            self.cal.days(now, 0)?
        } else {
            parse(&self.cal, &body["effective_date"])?
        };
        let until = s.until(i);
        let a = &mut s.assignments[i];
        if at < a.phases[0].start || until.is_some_and(|t| at >= t) {
            return Err(Invalid("effective_date"));
        }
        let next = a.phases.partition_point(|p| p.start <= now).max(1);
        let old = a.phases.get(next).ok_or(Invalid("phase"))?.start;
        if at < a.phases[next - 1].start || at > old {
            return Err(Invalid("effective_date"));
        }
        let mut moves = BTreeMap::new();
        let mut new = at;
        let mut anchor = a.phases[next - 1].anchor;
        for phase in &mut a.phases[next..] {
            let def = array(&a.plan["plan_phases"])
                .iter()
                .find(|f| f["order"] == phase.order)
                .ok_or(Invalid("phase"))?;
            // Alignment flags are retained privately on the assignment.
            if array(&a.overrides["aligned_phases"]).contains(&phase.order) {
                anchor = self.cal.anchor(new, &Value::Null, true)?;
            }
            phase.anchor = anchor;
            moves.insert(phase.start, new);
            phase.start = new;
            if !def["duration"].is_null() {
                new = self.cal.phase_end(phase.anchor, def, new)?;
            }
        }
        for p in s
            .intervals
            .iter_mut()
            .filter(|p| p.start >= a.start && until.is_none_or(|t| p.start < t))
        {
            if let Some(t) = moves.get(&p.start) {
                p.start = *t;
                p.options["usage_customer_ids"] = Value::Null;
            }
            if p.start >= at {
                p.inherit_anchor(a.phase(p.start).anchor);
            }
            if let Some(t) = p.end.and_then(|end| moves.get(&end)) {
                p.end = Some(*t)
            }
        }
        s.intervals.retain(|p| p.end != Some(p.start));
        Ok(())
    }
}
