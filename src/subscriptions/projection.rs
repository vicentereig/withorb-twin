use super::*;

pub fn plan_ref(plan: &Value) -> Value {
    if plan.is_null() {
        return Value::Null;
    }
    json!({"id":plan["id"],"external_plan_id":plan["external_plan_id"],"name":plan["name"],"billing_entity_id":plan["billing_entity_id"]})
}
impl Subscription {
    pub fn schedule(&self, i: usize) -> Value {
        let a = &self.assignments[i];
        json!({"id":a.id,"created_at":a.created_at,"plan":plan_ref(&a.plan),"start_date":a.start,"end_date":self.until(i)})
    }
    pub fn render(&self, customer: Value, now: Instant, summary: bool) -> Result<Value> {
        let active = self.active(now);
        let a = &self.assignments[self.index(now)];
        let phase = self.phase(now);
        let status = if active {
            "active"
        } else if self.end == Some(self.start()) || now >= self.start() {
            "ended"
        } else {
            "upcoming"
        };
        let mut row = json!({"id":self.id,"name":self.name,"metadata":self.metadata,"created_at":self.created_at,
            "customer":{"id":customer["id"],"external_customer_id":customer["external_customer_id"]},
            "plan":plan_ref(&a.plan),"status":status,"start_date":self.start(),"end_date":self.end});
        if summary {
            return Ok(row);
        }
        row["customer"] = customer;
        row["plan"] = a.plan_at(now).clone();
        row.as_object_mut()
            .unwrap()
            .extend(a.settings.as_object().unwrap().clone());
        if row["auto_issuance"].is_null() {
            row["auto_issuance"] =
                json!(row["customer"]["auto_issuance"].as_bool().unwrap_or(true));
        }
        let current = self.current_period(now)?;
        row["current_billing_period_start_date"] = json!(current.map(|p| p.0));
        row["current_billing_period_end_date"] = json!(current.map(|p| p.1));
        row["trial_info"] = json!({"end_date":a.trial_end});
        row["active_plan_phase_order"] = if active {
            phase.order.clone()
        } else {
            Value::Null
        };
        row["billing_cycle_day"] = json!(phase.anchor.day);
        row["billing_cycle_anchor_configuration"] = json!(phase.anchor);
        row["billing_entity_id"] = self.billing_entity_id.clone();
        row["pending_subscription_change"] = Value::Null;
        row["redeemed_coupon"] = Value::Null;
        for k in [
            "discount_intervals",
            "minimum_intervals",
            "maximum_intervals",
        ] {
            row[k] = json!([])
        }
        let cal = Calendar::new(&self.zone)?;
        let mut prices = vec![];
        let mut adjustments = vec![];
        let mut quantities = vec![];
        for p in &self.intervals {
            if !p.adjustment.is_null() {
                if !p.options["coupon_id"].is_null() && p.contains(now) {
                    row["redeemed_coupon"] = json!({"coupon_id":p.options["coupon_id"],"start_date":p.start,"end_date":p.end});
                }
                let targets: Vec<_> = self
                    .intervals
                    .iter()
                    .filter(|q| p.applies(q))
                    .map(|q| &q.id)
                    .collect();
                adjustments.push(json!({"id":p.id,"start_date":p.start,"end_date":p.end,"adjustment":p.adjustment,"applies_to_price_interval_ids":targets}));
                let def = &p.adjustment;
                let mut legacy = json!({"start_date":p.start,"end_date":p.end,"filters":def["filters"],"applies_to_price_interval_ids":targets});
                let kind = def["adjustment_type"].as_str().context("adjustment")?;
                let key = if let Some(discount) = kind.strip_suffix("_discount") {
                    legacy["discount_type"] = json!(discount);
                    let field = if discount == "tiered_percentage" {
                        "tiers"
                    } else {
                        kind
                    };
                    legacy[field] = def[field].clone();
                    "discount_intervals".to_string()
                } else {
                    let amount = format!("{kind}_amount");
                    legacy[&amount] = def[&amount].clone();
                    format!("{kind}_intervals")
                };
                row[key].as_array_mut().context("adjustment")?.push(legacy);
                continue;
            }
            let (start, end) = if !p.contains(now) {
                (None, None)
            } else if p.price["cadence"] == "one_time" {
                (Some(p.start), p.end)
            } else {
                let (s, e) = cal.period(
                    p.anchor,
                    Cycle::from_config(&p.price["billing_cycle_configuration"])?,
                    now,
                )?;
                (Some(s.max(p.start)), Some(p.end.map_or(e, |t| t.min(e))))
            };
            let mut item = p.options.clone();
            let mut changes = vec![];
            if p.fixed() {
                let mut qty = p.quantity();
                let mut at = p.start;
                for change in &p.transitions {
                    if at < change.effective_date {
                        quantities.push(json!({"price_id":p.price["id"],"start_date":at,"end_date":change.effective_date,"quantity":qty}));
                    }
                    qty = change.quantity.clone();
                    at = change.effective_date;
                    changes
                        .push(json!({"price_id":p.price["id"],"effective_date":at,"quantity":qty}));
                }
                quantities.push(json!({"price_id":p.price["id"],"start_date":at,"end_date":p.end,"quantity":qty}));
            }
            item.as_object_mut().unwrap().extend(json!({"id":p.id,"start_date":p.start,"end_date":p.end,"billing_cycle_day":p.anchor.day,
                "price":p.price,"current_billing_period_start_date":start,"current_billing_period_end_date":end,
                "fixed_fee_quantity_transitions":p.fixed().then_some(changes)}).as_object().unwrap().clone());
            prices.push(item);
        }
        row["price_intervals"] = Value::Array(prices);
        row["fixed_fee_quantity_schedule"] = Value::Array(quantities);
        row["adjustment_intervals"] = Value::Array(adjustments);
        Ok(row)
    }
}
