use super::*;

pub(super) fn window(
    state: &mut State,
    start: Instant,
    end: Option<Instant>,
    anchor: Anchor,
    price: Value,
    adjustment: Value,
) -> Result<Interval> {
    Ok(Interval {
        id: state.allocate(if price.is_null() { "ai" } else { "pi" })?,
        start,
        end,
        anchor,
        custom_day: false,
        trial: false,
        price,
        adjustment,
        price_interval_id: None,
        options: json!({"filter":null,"usage_customer_ids":null,"metric_parameter_overrides":null,"can_defer_billing":false}),
        transitions: vec![],
    })
}

pub(super) fn targets(a: &Value, prices: &[&Value]) -> Result<()> {
    // A reused adjustment or pinned plan can predate validation at creation.
    orb_twin::rating::validate_price_type_filters(&a["filters"]).map_err(|_| Invalid("filters"))?;
    for f in array(&a["filters"]) {
        if f["field"] == "price_id" && array(&f["values"]).iter().any(|id| !prices.contains(&id)) {
            return Err(Invalid("applies_to_price_ids"));
        }
    }
    Ok(())
}

impl Command<'_, '_> {
    fn date(&self, s: &Subscription, v: &Value) -> Result<Instant> {
        match v.as_str() {
            Some("start_of_term" | "end_of_term") => {
                let now = self.state.now();
                if !s.active(now) {
                    return Err(Invalid("start_date"));
                }
                let (lo, hi) = s.term(now, false)?;
                Ok(if v == "start_of_term" {
                    lo.max(s.start()).max(s.phase(now).start)
                } else {
                    hi
                })
            }
            _ => parse(&self.cal, v),
        }
    }
    fn dates(
        &self,
        s: &Subscription,
        w: &Value,
        old: Option<&Interval>,
    ) -> Result<(Instant, Option<Instant>)> {
        let start = match w.get("start_date") {
            Some(v) => self.date(s, v)?,
            None => old.ok_or(Invalid("start_date"))?.start,
        };
        let end = match w.get("end_date") {
            Some(v) if !v.is_null() => Some(self.date(s, v)?),
            None if old.is_some() => old.unwrap().end,
            _ => s.until(s.index(start)),
        };
        Ok((start, end))
    }
    fn options(&self, p: &mut Interval, w: &Value, body: &Value) -> Result<()> {
        self.check_usage(&w["usage_customer_ids"])?;
        for k in ["usage_customer_ids", "filter", "metric_parameter_overrides"] {
            if let Some(v) = w.get(k) {
                p.options[k] = v.clone();
            }
        }
        if let Some(v) = w["can_defer_billing"]
            .as_bool()
            .or(body["can_defer_billing"].as_bool())
        {
            p.options["can_defer_billing"] = json!(v)
        }
        if !w["billing_cycle_day"].is_null() {
            p.custom_day = true;
            p.anchor.day = w["billing_cycle_day"]
                .as_u64()
                .and_then(|d| d.try_into().ok())
                .ok_or(Invalid("billing_cycle_day"))?;
        }
        if let Some(transitions) = w.get("fixed_fee_quantity_transitions") {
            if !p.fixed() && !transitions.is_null() {
                return Err(Invalid("fixed_fee_quantity_transitions"));
            }
            p.transitions.clear();
            for t in array(transitions) {
                p.transitions.push(Transition {
                    effective_date: parse(&self.cal, &t["effective_date"])?,
                    quantity: t["quantity"].clone(),
                });
            }
            p.transitions.sort_by_key(|t| t.effective_date);
        } else {
            p.transitions.retain(|t| {
                t.effective_date >= p.start && p.end.is_none_or(|e| t.effective_date < e)
            });
        }
        Ok(())
    }
    pub(super) fn edit(&mut self, s: &mut Subscription, body: &Value) -> Result<()> {
        let mut refs = BTreeMap::new();
        // Evaluate relative dates against the pre-command timeline, even when
        // the first edit removes the longest cadence.
        let original = s.clone();
        for (kind, key) in [
            ("edit", "price_interval_id"),
            ("edit_adjustments", "adjustment_interval_id"),
        ] {
            for w in array(&body[kind]) {
                let i = s
                    .intervals
                    .iter()
                    .position(|p| {
                        w[key] == p.id && p.price.is_null() == (kind == "edit_adjustments")
                    })
                    .ok_or(Invalid(key))?;
                let row = &mut s.intervals[i];
                if row.trial || !row.options["coupon_id"].is_null() {
                    return Err(Invalid(key));
                }
                let (start, end) = self.dates(&original, w, Some(row))?;
                if end == Some(start) {
                    s.intervals.remove(i);
                    continue;
                }
                if original.index(start) != original.index(row.start) {
                    return Err(Invalid("start_date"));
                }
                let old = (row.start, row.end);
                row.start = start;
                row.end = end;
                if kind == "edit" {
                    self.options(row, w, body)?;
                    // A limit covering the entire price follows it. Keep
                    // independently edited adjustment windows intact.
                    for limit in s
                        .intervals
                        .iter_mut()
                        .filter(|p| p.price_interval_id.as_deref() == w[key].as_str())
                    {
                        if (limit.start, limit.end) == old {
                            limit.start = start;
                            limit.end = end;
                        }
                    }
                }
            }
        }
        for w in array(&body["add"]) {
            let (start, end) = self.dates(&original, w, None)?;
            let plan = s.assignments[s.index(start)].plan_at(start);
            let p = self.price(w, &s.currency, &mut refs, array(&plan["prices"]))?;
            let mut row = window(
                self.state,
                start,
                end,
                s.phase(start).anchor,
                p,
                Value::Null,
            )?;
            self.options(&mut row, w, body)?;
            self.limits(s, &row, w)?;
            s.intervals.push(row);
        }
        for w in array(&body["add_adjustments"]) {
            let (start, end) = self.dates(&original, w, None)?;
            let adjustment = match (w["adjustment_id"].as_str(), w["adjustment"].is_null()) {
                (Some(id), true) => self
                    .book
                    .adjustments
                    .get(id)
                    .cloned()
                    .ok_or(Invalid("adjustment_id"))?,
                (None, false) => self.book.adjustment(self.state, w, &refs)?,
                _ => return Err(Invalid("adjustment")),
            };
            let row = window(
                self.state,
                start,
                end,
                s.phase(start).anchor,
                Value::Null,
                adjustment,
            )?;
            let ids: Vec<_> = s
                .intervals
                .iter()
                .filter(|p| !p.price.is_null() && p.overlaps(&row))
                .map(|p| &p.price["id"])
                .collect();
            targets(&row.adjustment, &ids)?;
            s.intervals.push(row);
        }
        Ok(())
    }
    pub(super) fn quantity(&self, s: &mut Subscription, body: &Value) -> Result<()> {
        let now = self.state.now();
        let matches = |p: &Interval| p.fixed() && p.price["id"] == body["price_id"];
        if self.input.operation == "unschedule-fixed-fee-quantity" {
            let mut changed = false;
            for p in s.intervals.iter_mut().filter(|p| matches(p)) {
                let n = p.transitions.len();
                p.transitions.retain(|t| t.effective_date <= now);
                changed |= n != p.transitions.len();
            }
            return if changed {
                Ok(())
            } else {
                Err(Invalid("price_id"))
            };
        }
        if !s.active(now) || !s.intervals.iter().any(|p| matches(p) && p.contains(now)) {
            return Err(Invalid("price_id"));
        }
        let at = match (
            body["change_option"].as_str(),
            body["effective_date"].as_str(),
        ) {
            (Some("upcoming_invoice"), None) => s.term(now, true)?.1,
            (None | Some("immediate"), None) => now,
            (None | Some("effective_date"), Some(_)) => parse(&self.cal, &body["effective_date"])?,
            _ => return Err(Invalid("change_option")),
        };
        let row = s
            .intervals
            .iter_mut()
            .find(|p| matches(p) && p.contains(at))
            .ok_or(Invalid("effective_date"))?;
        row.transitions.retain(|t| t.effective_date != at);
        row.transitions.push(Transition {
            effective_date: at,
            quantity: body["quantity"].clone(),
        });
        row.transitions.sort_by_key(|t| t.effective_date);
        Ok(())
    }
}
