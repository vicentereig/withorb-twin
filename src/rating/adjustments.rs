use super::*;

/// Compile the two shortcut-only types as exclusions. A composite has no
/// filter type, so an inclusion list of the remaining types isn't equivalent.
pub fn price_type_filter(shortcut: &str) -> Result<Value> {
    let (operator, value) = match shortcut {
        "fixed" => ("excludes", "usage"),
        "in_arrears" => ("excludes", "fixed_in_advance"),
        t if is_filter_type(t) => ("includes", t),
        _ => bail!("price_type"),
    };
    Ok(serde_json::json!({"field":"price_type","operator":operator,"values":[value]}))
}

fn is_filter_type(value: &str) -> bool {
    matches!(value, "usage" | "fixed_in_advance" | "fixed_in_arrears")
}

/// PriceFilter.values is a generic string array in OpenAPI. Check its
/// field-specific domain even when no price would reach this filter.
pub fn validate_price_type_filters(filters: &Value) -> Result<()> {
    if filters.is_null() {
        return Ok(());
    }
    for filter in filters.as_array().context("filters")? {
        if filter["field"] == "price_type" {
            for value in filter["values"].as_array().context("filter values")? {
                ensure!(value.as_str().is_some_and(is_filter_type), "price_type");
            }
        }
    }
    Ok(())
}

fn fixed(price: &Value) -> bool {
    price["price_type"] == "fixed_price"
        || (price["price_type"].is_null() && evaluation::metric_id(price).is_none())
}

fn adjustment_type_for_price(price: &Value) -> Option<&'static str> {
    if fixed(price) {
        return Some(
            if price["billing_mode"] == "in_advance" || price["billed_in_advance"] == true {
                "fixed_in_advance"
            } else {
                "fixed_in_arrears"
            },
        );
    }
    let usage = price["price_type"].is_null() || price["price_type"] == "usage_price";
    (usage && evaluation::metric_id(price).is_some_and(|id| !id.is_empty())).then_some("usage")
}

// Subscription projections and rated lines must select the same prices.
// Absent attributes are outside the included set, including for metricless composites.
pub(crate) fn matches_filters(price: &Value, filters: &Value) -> Result<bool> {
    if filters.is_null() {
        return Ok(true);
    }
    for f in filters.as_array().context("filters")? {
        let value = match key(f, "field")? {
            "price_id" => price["id"].as_str(),
            "item_id" => price["item_id"]
                .as_str()
                .or_else(|| price["item"]["id"].as_str()),
            "currency" => price["currency"].as_str(),
            "price_type" => adjustment_type_for_price(price),
            "pricing_unit_id" => price["pricing_unit_id"]
                .as_str()
                .or_else(|| price["pricing_unit"]["id"].as_str()),
            _ => bail!(Unsupported("filter field")),
        };
        let includes = match key(f, "operator")? {
            "includes" => true,
            "excludes" => false,
            _ => bail!("operator"),
        };
        let values = f["values"].as_array().context("filter values")?;
        if value.is_some_and(|v| values.iter().any(|entry| entry == v)) != includes {
            return Ok(false);
        }
    }
    Ok(true)
}

#[derive(Clone, Debug)]
pub struct Line<'a> {
    pub price: &'a Value,
    pub quantity: Amount,
    pub subtotal: Amount,
    pub adjusted_subtotal: Amount,
    /// Ordered signed effects in the original pricing unit.
    pub effects: Vec<(String, Amount)>,
    pub served_fraction: Amount,
    remaining: Amount,
}
impl<'a> Line<'a> {
    pub fn new(price: &'a Value, quantity: Amount, subtotal: Amount) -> Self {
        Self {
            price,
            remaining: quantity.clone(),
            quantity,
            adjusted_subtotal: subtotal.clone(),
            subtotal,
            effects: vec![],
            served_fraction: one(),
        }
    }
    fn fixed(&self) -> bool {
        fixed(self.price)
    }
    fn prorates_subtotal(&self) -> bool {
        self.fixed()
            || self.price["unit_config"]["prorated"] == true
            || self.price["tiered_config"]["prorated"] == true
    }

    /// Apply the fraction of the actual service period once, before discounts.
    pub fn prorate(mut self, fraction: Amount) -> Result<Self> {
        ensure!(self.effects.is_empty() && self.served_fraction == one());
        ensure!(fraction >= zero() && fraction <= one());
        if self.prorates_subtotal() {
            self.subtotal *= &fraction;
            self.adjusted_subtotal = self.subtotal.clone();
        } else if fraction != one() && self.price["model_type"] == "grouped_with_prorated_minimum" {
            bail!(Unsupported("partial group minimum"));
        }
        self.served_fraction = fraction;
        Ok(self)
    }
    fn matches(&self, a: &Value, filters: &Value) -> Result<bool> {
        let p = self.price;
        let item = p["item_id"]
            .as_str()
            .map_or(&p["item"]["id"], |_| &p["item_id"]);
        if !a["currency"].is_null() && a["currency"] != p["currency"] {
            return Ok(false);
        }
        for (field, val) in [
            ("applies_to_price_ids", &p["id"]),
            ("applies_to_item_ids", item),
        ] {
            if let Some(ids) = a[field].as_array()
                && !ids.is_empty()
                && !ids.contains(val)
            {
                return Ok(false);
            }
        }
        matches_filters(p, filters)
    }
}

/// Apply a preselected invoice's adjustments. Pass terms already effective
/// on the invoice date (subscriptions::billing::applies_on_invoice).
pub fn adjust<'a>(lines: Vec<Line<'a>>, terms: &[Value]) -> Result<Vec<Line<'a>>> {
    let has_usage = lines.iter().any(|line| !line.fixed());
    adjust_on_invoice(lines, terms, has_usage)
}

/// A projection may rate just one interval or currency of a larger invoice.
/// The fixed-only exception depends on the entire bill, before targeting.
pub(crate) fn adjust_on_invoice<'a>(
    mut lines: Vec<Line<'a>>,
    terms: &[Value],
    has_usage: bool,
) -> Result<Vec<Line<'a>>> {
    let mut ordered = vec![];
    for a in terms {
        let kind = key(a, "adjustment_type")?;
        let order = match kind {
            "usage_discount" => 0,
            "amount_discount" => 1,
            "percentage_discount" => 2,
            "tiered_percentage_discount" => 3,
            "minimum" => 4,
            "maximum" => 5,
            _ => bail!(Unsupported("adjustment")),
        };
        ordered.push((
            a["is_invoice_level"].as_bool().unwrap_or(true),
            order,
            kind,
            a,
        ));
    }
    ordered.sort_by_key(|(invoice, order, ..)| (*invoice, *order));
    for (invoice, _, kind, a) in ordered {
        let shortcut;
        let filters = if let Some(t) = a["price_type"].as_str() {
            ensure!(a["filters"].is_null(), "filters");
            shortcut = Value::Array(vec![price_type_filter(t)?]);
            &shortcut
        } else {
            validate_price_type_filters(&a["filters"])?;
            &a["filters"]
        };
        let mut selected = vec![];
        for line in &mut lines {
            if line.matches(a, filters)? {
                selected.push(line);
            }
        }
        if selected.is_empty() || kind == "minimum" && !has_usage {
            continue;
        }
        ensure!(invoice || selected.len() == 1);
        let first = &selected[0];
        let fraction = first.served_fraction.clone();
        ensure!(fraction >= zero() && fraction <= one());
        if kind != "percentage_discount"
            && selected.iter().any(|l| {
                l.price["currency"] != first.price["currency"]
                    || l.price["billing_mode"] != first.price["billing_mode"]
                    || l.price["cadence"] != first.price["cadence"]
                    || l.price["billing_cycle_configuration"]
                        != first.price["billing_cycle_configuration"]
            })
        {
            bail!(Unsupported("mixed adjustment scope"));
        }
        if matches!(kind, "minimum" | "maximum")
            && selected.iter().any(|l| l.served_fraction != fraction)
        {
            bail!(Unsupported("mixed proration"));
        }
        let total: Amount = selected.iter().map(|l| &l.adjusted_subtotal).sum();
        if kind == "percentage_discount" {
            let mut pct = decimal(&a[kind])?;
            ensure!(pct <= one());
            // A filtered set of manual lines can be a net credit.
            if total <= zero() {
                pct = zero();
            }
            for l in selected {
                let effect = -(&l.adjusted_subtotal * &pct);
                l.adjusted_subtotal += &effect;
                l.effects.push((kind.into(), effect));
            }
            continue;
        }
        if kind == "amount_discount" {
            // Credits reduce eligible spend. Allocate the capped discount
            // only over charges so the credit stays intact.
            let discount = decimal(&a[kind])?.min(total.max(zero()));
            let charges: Amount = selected
                .iter()
                .map(|l| &l.adjusted_subtotal)
                .filter(|value| **value > zero())
                .sum();
            for l in selected {
                let effect = if l.adjusted_subtotal > zero() {
                    -(&discount * &l.adjusted_subtotal / &charges)
                } else {
                    zero()
                };
                l.adjusted_subtotal += &effect;
                l.effects.push((kind.into(), effect));
            }
            continue;
        }
        let delta = match kind {
            "usage_discount" => {
                let l = &mut selected[0];
                ensure!(!invoice && !l.fixed());
                l.remaining = (&l.remaining - decimal(&a[kind])?).max(zero());
                let mut rerated = rate(l.price, &l.remaining)?;
                if l.prorates_subtotal() {
                    rerated *= &l.served_fraction;
                }
                rerated - &total
            }
            "tiered_percentage_discount" => -models::tiers(&a["tiers"], &total, true)?,
            "minimum" => {
                let scale = if a["prorated"] == false {
                    one()
                } else {
                    fraction
                };
                (decimal(&a["minimum_amount"])? * scale - &total).max(zero())
            }
            "maximum" => (decimal(&a["maximum_amount"])? * fraction - &total).min(zero()),
            _ => unreachable!(),
        };
        let n = BigInt::from(selected.len());
        for l in selected {
            let effect = if kind == "minimum" || total == zero() {
                &delta / &n
            } else {
                &delta * &l.adjusted_subtotal / &total
            };
            l.adjusted_subtotal += &effect;
            l.effects.push((kind.into(), effect));
        }
    }
    Ok(lines)
}

/// Convert the residual after eligible shared credits, once, then subtract
/// only the largest cumulative prior partial in settlement currency.
pub fn convert(line: &Line, credits: &Amount, partials: &[Amount]) -> Result<Amount> {
    let p = line.price;
    ensure!(credits >= &zero() && credits <= &line.adjusted_subtotal);
    ensure!(
        credits == &zero() || (p["billing_mode"] != "in_advance" && p["billed_in_advance"] != true)
    );
    let residual = &line.adjusted_subtotal - credits;
    let c = &p["conversion_rate_config"];
    let amount = if c.is_null() {
        residual * default_decimal(&p["conversion_rate"], one())?
    } else {
        ensure!(p["conversion_rate"].is_null());
        match key(c, "conversion_rate_type")? {
            "unit" => residual * decimal(&c["unit_config"]["unit_amount"])?,
            "tiered" => models::tiers(&c["tiered_config"]["tiers"], &residual, false)?,
            _ => bail!(Unsupported("conversion")),
        }
    };
    Ok(amount - partials.iter().max().cloned().unwrap_or_default())
}
