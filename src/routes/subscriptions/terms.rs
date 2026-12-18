use super::*;
type References = BTreeMap<String, String>;

impl Command<'_, '_> {
    pub(super) fn check_usage(&self, ids: &Value) -> Result<()> {
        for id in array(ids) {
            if self.customer["id"] != *id
                && !array(&self.customer["hierarchy"]["children"])
                    .iter()
                    .any(|c| c["id"] == *id)
            {
                return Err(Invalid("usage_customer_ids"));
            }
        }
        Ok(())
    }
    fn price_id(&self, w: &Value) -> Result<String> {
        match (w["price_id"].as_str(), w["external_price_id"].as_str()) {
            (Some(id), None) => Ok(id.to_string()),
            (None, Some(alias)) => self
                .book
                .price_by_alias(alias)
                .ok_or(Invalid("external_price_id")),
            _ => Err(Invalid("price_id")),
        }
    }
    pub(super) fn price(
        &mut self,
        w: &Value,
        currency: &str,
        refs: &mut References,
        reusable: &[Value],
    ) -> Result<Value> {
        let id = if !w["price"].is_null() || !w["allocation_price"].is_null() {
            if !w["price_id"].is_null() || !w["external_price_id"].is_null() {
                return Err(Invalid("price_id"));
            }
            self.book
                .inline(self.input, self.state, w, currency, refs)?
        } else {
            let id = self.price_id(w)?;
            let p = self.book.prices.get(&id).ok_or(Invalid("price_id"))?;
            if p.archived_at.is_some()
                || !(p.addon || p.subscription_addon || reusable.iter().any(|v| v["id"] == id))
            {
                return Err(Invalid("price_id"));
            }
            id
        };
        let mut row = self.book.prices[&id].row.clone();
        if row["currency"] != currency
            && row["conversion_rate"].is_null()
            && row["conversion_rate_config"].is_null()
        {
            return Err(Invalid("currency"));
        }
        row["plan_phase_order"] = w["plan_phase_order"].clone();
        row["replaces_price_id"] = w["replaces_price_id"].clone();
        Ok(row)
    }

    pub(super) fn assign(
        &mut self,
        s: &mut Subscription,
        body: &Value,
        start: Instant,
        plan: Value,
        definitions: &[Value],
    ) -> Result<()> {
        self.check_usage(&body["usage_customer_ids"])?;
        let config = &body["billing_cycle_anchor_configuration"];
        let alignment = if body["align_billing_with_plan_change_date"] == true {
            "plan_change_date"
        } else {
            body["billing_cycle_alignment"]
                .as_str()
                .unwrap_or("unchanged")
        };
        let mut anchor =
            if !s.assignments.is_empty() && alignment == "unchanged" && config.is_null() {
                s.phase(start).anchor
            } else {
                self.cal
                    .anchor(
                        start,
                        config,
                        body["align_billing_with_subscription_start_date"] == true
                            || alignment == "plan_change_date",
                    )
                    .map_err(|_| Invalid("billing_cycle_anchor_configuration"))?
            };
        let days = match optional_whole_number(body, "trial_duration_days")? {
            Some(days) => days,
            None => optional_whole_number(&plan["trial_config"], "trial_period")?.unwrap_or(0),
        };
        let trial = if days > 0 && !s.assignments.iter().any(|a| a.trial_end.is_some()) {
            let end = self
                .cal
                .days(start, days)
                .map_err(|_| Invalid("trial_duration_days"))?;
            if s.end.is_some_and(|e| end > e) {
                return Err(Invalid("trial_duration_days"));
            }
            Some(end)
        } else {
            None
        };
        let mut phases = vec![];
        let initial = optional_whole_number(body, "initial_phase_order")?.unwrap_or(1);
        let mut at = trial.unwrap_or(start);
        if definitions.is_empty() {
            if !body["initial_phase_order"].is_null() {
                return Err(Invalid("initial_phase_order"));
            }
            phases.push(Phase {
                order: Value::Null,
                start: at,
                anchor,
            });
        } else {
            if initial == 0 || initial > definitions.len() as u64 {
                return Err(Invalid("initial_phase_order"));
            }
            for def in &definitions[initial as usize - 1..] {
                if def["align_billing_with_phase_start_date"] == true {
                    anchor = self.cal.anchor(at, &Value::Null, true)?
                }
                phases.push(Phase {
                    order: def["order"].clone(),
                    start: at,
                    anchor,
                });
                if !def["duration"].is_null() {
                    at = self
                        .cal
                        .phase_end(anchor, def, at)
                        .map_err(|_| Invalid("duration"))?;
                }
            }
        }
        let mut refs = References::new();
        let mut prices: Vec<_> = array(&plan["prices"])
            .iter()
            .map(|p| (p.clone(), Value::Null))
            .collect();
        let mut adjustments: Vec<_> = array(&plan["adjustments"])
            .iter()
            .map(|a| (a.clone(), Value::Null))
            .collect();
        for w in array(&body["remove_prices"]) {
            let id = self.price_id(w)?;
            let i = prices
                .iter()
                .position(|(p, _)| {
                    p["id"] == id
                        && (w["plan_phase_order"].is_null()
                            || w["plan_phase_order"] == p["plan_phase_order"])
                })
                .ok_or(Invalid("price_id"))?;
            prices.remove(i);
        }
        for w in array(&body["replace_prices"]) {
            let (old, options) = prices
                .iter_mut()
                .find(|(p, _)| p["id"] == w["replaces_price_id"])
                .ok_or(Invalid("replaces_price_id"))?;
            let phase = old["plan_phase_order"].clone();
            if !w["plan_phase_order"].is_null() && w["plan_phase_order"] != phase {
                return Err(Invalid("plan_phase_order"));
            }
            if w["fixed_price_quantity"].is_null() {
                let mut row = self.price(w, &s.currency, &mut refs, &[])?;
                row["plan_phase_order"] = phase;
                refs.insert(
                    required(old, "id")?.to_owned(),
                    required(&row, "id")?.to_owned(),
                );
                *old = row;
            } else {
                if ["price_id", "external_price_id", "price", "allocation_price"]
                    .iter()
                    .any(|k| !w[*k].is_null())
                {
                    return Err(Invalid("fixed_price_quantity"));
                }
                fixed_quantity(old, w)?;
            }
            *options = w.clone();
        }
        for w in array(&body["price_overrides"]) {
            let (price, opts) = prices
                .iter_mut()
                .find(|(p, _)| p["id"] == w["id"])
                .ok_or(Invalid("price_overrides"))?;
            legacy(price, w)?;
            adjustments.retain(|(a, _)| !overridden(a, price, w));
            *opts = w.clone();
        }
        for w in array(&body["add_prices"]) {
            check_phase(definitions, w)?;
            prices.push((self.price(w, &s.currency, &mut refs, &[])?, w.clone()));
        }
        for w in array(&body["remove_adjustments"]) {
            let i = adjustments
                .iter()
                .position(|(a, _)| a["id"] == w["adjustment_id"])
                .ok_or(Invalid("adjustment_id"))?;
            adjustments.remove(i);
        }
        for (a, _) in &mut adjustments {
            adjustments::remap(a, &refs);
        }
        for w in array(&body["replace_adjustments"]) {
            let (old, opts) = adjustments
                .iter_mut()
                .find(|(a, _)| a["id"] == w["replaces_adjustment_id"])
                .ok_or(Invalid("replaces_adjustment_id"))?;
            let mut new = w.clone();
            new["plan_phase_order"] = old["plan_phase_order"].clone();
            *old = self.book.adjustment(self.state, &new, &refs)?;
            *opts = new;
        }
        for w in array(&body["add_adjustments"]) {
            check_phase(definitions, w)?;
            adjustments.push((self.book.adjustment(self.state, w, &refs)?, w.clone()));
        }
        for (i, phase) in phases.iter().enumerate() {
            let end = phases.get(i + 1).map(|p| p.start);
            for (p, w) in prices
                .iter()
                .filter(|(p, _)| p["plan_phase_order"] == phase.order)
            {
                let (lo, hi) = bounds(&self.cal, w, phase.start, end)?;
                let mut row =
                    intervals::window(self.state, lo, hi, phase.anchor, p.clone(), Value::Null)?;
                row.options["filter"] = body["filter"].clone();
                row.options["usage_customer_ids"] = body["usage_customer_ids"].clone();
                row.options["metric_parameter_overrides"] = w["metric_parameter_overrides"].clone();
                if let Some(t) = trial
                    && i == 0
                    && p["price_type"] == "usage_price"
                    && w["start_date"].is_null()
                {
                    let mut free = row.clone();
                    free.id = self.state.allocate("pi")?;
                    free.trial = true;
                    free.start = start;
                    free.end = Some(t);
                    s.intervals.push(free);
                }
                self.limits(s, &row, w)?;
                s.intervals.push(row);
            }
            for (a, w) in adjustments
                .iter()
                .filter(|(a, _)| a["plan_phase_order"] == phase.order)
            {
                let (lo, hi) = bounds(&self.cal, w, phase.start, end)?;
                intervals::targets(
                    a,
                    &prices
                        .iter()
                        .filter(|(p, _)| p["plan_phase_order"] == phase.order)
                        .map(|(p, _)| &p["id"])
                        .collect::<Vec<_>>(),
                )?;
                s.intervals.push(intervals::window(
                    self.state,
                    lo,
                    hi,
                    phase.anchor,
                    Value::Null,
                    a.clone(),
                )?);
            }
        }
        let mut overrides = json!({});
        // A custom or unchanged anchor is pinned. Only date-relative policies
        // need to be reapplied when a trial shifts this assignment.
        if config.is_null() && alignment != "unchanged" {
            overrides["billing_cycle_alignment"] = json!(alignment);
        }
        overrides["aligned_phases"] = json!(
            definitions
                .iter()
                .filter(|d| d["align_billing_with_phase_start_date"] == true)
                .map(|d| &d["order"])
                .collect::<Vec<_>>()
        );
        for k in [
            "add_prices",
            "remove_prices",
            "replace_prices",
            "add_adjustments",
            "remove_adjustments",
            "replace_adjustments",
            "price_overrides",
        ] {
            if let Some(v) = body.get(k) {
                overrides[k] = v.clone()
            }
        }
        // Same-instant replacement still inherits the existing anchor and
        // trial eligibility, but cannot leave a zero-length plan assignment.
        if s.assignments.last().is_some_and(|a| a.start == start) {
            s.assignments.pop();
        }
        s.assignments.push(Assignment {
            id: self.state.allocate("assignment")?,
            created_at: self.state.now(),
            start,
            settings: settings(body, &plan, self.customer)?,
            plan,
            phases,
            trial_end: trial,
            post_trial: vec![],
            versions: vec![],
            overrides,
        });
        if let Some(end) = s.end {
            changes::cut(s, end);
        }
        Ok(())
    }

    pub(super) fn limits(&mut self, s: &mut Subscription, row: &Interval, w: &Value) -> Result<()> {
        let mut defs = vec![];
        for kind in ["minimum", "maximum"] {
            let field = format!("{kind}_amount");
            if !w[&field].is_null() {
                let amount = w[&field]
                    .as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| w[&field].to_string());
                let mut def = json!({"adjustment_type":kind,"currency":s.currency,field:amount});
                if kind == "minimum" {
                    def["item_id"] = row.price["item"]["id"].clone()
                }
                defs.push(def)
            }
        }
        for discount in array(&w["discounts"])
            .iter()
            .chain(w.get("discount"))
            .filter(|d| !d.is_null())
        {
            let kind = match required(discount, "discount_type")? {
                "percentage" => "percentage_discount",
                "usage" => "usage_discount",
                "amount" => "amount_discount",
                _ => return Err(Invalid("discount_type")),
            };
            let mut def = json!({"adjustment_type":kind,"currency":s.currency});
            def[kind] = discount[kind].clone();
            if kind == "amount_discount" && def[kind].is_number() {
                def[kind] = json!(def[kind].to_string())
            } else if kind != "amount_discount" {
                if def[kind].is_string() {
                    let raw = prices::decimal(&def[kind])?;
                    def[kind] = Value::Number(raw.parse().map_err(|_| Invalid("discount"))?);
                }
                if !def[kind].is_number() {
                    return Err(Invalid("discount"));
                }
            }
            defs.push(def)
        }
        for mut d in defs {
            d["is_invoice_level"] = json!(false);
            d["applies_to_price_ids"] = json!([row.price["id"]]);
            let a = self.book.adjustment(
                self.state,
                &json!({"adjustment":d,"plan_phase_order":row.price["plan_phase_order"]}),
                &References::new(),
            )?;
            let mut limit =
                intervals::window(self.state, row.start, row.end, row.anchor, Value::Null, a)?;
            limit.price_interval_id = Some(row.id.clone());
            s.intervals.push(limit);
        }
        Ok(())
    }
}
// Legacy overrides only supersede the corresponding price-level default.
// Presence is significant: null clears it, a value builds a replacement in limits().
fn overridden(a: &Value, price: &Value, w: &Value) -> bool {
    let field = match a["adjustment_type"].as_str() {
        Some("minimum") => "minimum_amount",
        Some("maximum") => "maximum_amount",
        Some(kind) if kind.ends_with("_discount") => "discount",
        _ => return false,
    };
    w.get(field).is_some()
        && a["is_invoice_level"] == false
        && a["plan_phase_order"] == price["plan_phase_order"]
        && array(&a["filters"]).iter().any(|f| {
            f["field"] == "price_id"
                && f["operator"] == "includes"
                && matches!(array(&f["values"]), [id] if *id == price["id"])
        })
}
fn check_phase(defs: &[Value], w: &Value) -> Result<()> {
    if defs.is_empty() && w["plan_phase_order"].is_null()
        || defs.iter().any(|d| d["order"] == w["plan_phase_order"])
    {
        Ok(())
    } else {
        Err(Invalid("plan_phase_order"))
    }
}
fn bounds(
    cal: &Calendar,
    w: &Value,
    start: Instant,
    end: Option<Instant>,
) -> Result<(Instant, Option<Instant>)> {
    let lo = if w["start_date"].is_null() {
        start
    } else {
        parse(cal, &w["start_date"])?
    };
    let hi = if w["end_date"].is_null() {
        end
    } else {
        Some(parse(cal, &w["end_date"])?)
    };
    if lo < start || hi.is_some_and(|t| t <= lo || end.is_some_and(|e| t > e)) {
        return Err(Invalid("start_date"));
    }
    Ok((lo, hi))
}
fn fixed_quantity(row: &mut Value, w: &Value) -> Result<()> {
    if row["price_type"] != "fixed_price"
        || !w["fixed_price_quantity"].as_f64().is_some_and(|n| n >= 0.)
    {
        return Err(Invalid("fixed_price_quantity"));
    }
    row["fixed_price_quantity"] = w["fixed_price_quantity"].clone();
    Ok(())
}
fn legacy(price: &mut Value, w: &Value) -> Result<()> {
    let config = format!("{}_config", required(price, "model_type")?);
    if !w["model_type"].is_null() && price["model_type"] != w["model_type"] {
        return Err(Invalid("model_type"));
    }
    for (key, v) in w.as_object().ok_or(Invalid("price_overrides"))? {
        match key.as_str() {
            "id" | "model_type" | "discount" | "minimum_amount" | "maximum_amount" => {}
            "fixed_price_quantity" => fixed_quantity(price, w)?,
            "conversion_rate" if v.is_number() => price[key] = v.clone(),
            k if k == config && v.is_object() && price["model_type"] == w["model_type"] => {
                if k == "unit_config" {
                    prices::decimal(&v["unit_amount"])?;
                }
                price[key] = v.clone();
            }
            _ => return Err(Invalid("price_overrides")),
        }
    }
    Ok(())
}
