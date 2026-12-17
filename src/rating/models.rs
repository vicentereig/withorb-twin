use super::*;
use crate::metrics::query::{Query, Row, Scalar};
use serde_json::json;
use std::collections::BTreeMap;

pub(super) fn tiers(rows: &Value, q: &Amount, percentage: bool) -> Result<Amount> {
    let rows = list(rows)?;
    ensure!(!percentage || rows.len() >= 2);
    let (lo, hi, rate) = if percentage {
        ("lower_bound", "upper_bound", "percentage")
    } else {
        ("first_unit", "last_unit", "unit_amount")
    };
    let mut lower = zero();
    let mut subtotal = zero();
    for (i, t) in rows.iter().enumerate() {
        ensure!(decimal(&t[lo])? == lower && t[hi].is_null() == (i + 1 == rows.len()));
        let upper = default_decimal(&t[hi], q.clone())?;
        ensure!(t[hi].is_null() || upper > lower);
        let unit = decimal(&t[rate])?;
        ensure!(!percentage || unit <= one());
        subtotal += (q.min(&upper) - &lower).max(zero()) * unit;
        lower = upper;
    }
    Ok(subtotal)
}

fn bulk(rows: &Value, q: &Amount) -> Result<Amount> {
    let rows = list(rows)?;
    let mut lower = zero();
    let mut result = None;
    for (i, t) in rows.iter().enumerate() {
        let end = &t["maximum_units"];
        ensure!(end.is_null() == (i + 1 == rows.len()));
        let upper = default_decimal(end, q.clone())?;
        ensure!(end.is_null() || upper > lower);
        let unit = decimal(&t["unit_amount"])?;
        if q <= &upper {
            result.get_or_insert(q * unit);
        }
        lower = upper;
    }
    result.context("uncovered bulk quantity")
}

// Lower-bound ladders use quantities even for packages. Charge once per
// package after rounding the entire quantity up.
fn ladder(rows: &[Value], q: &Amount, size: Option<&Value>) -> Result<Amount> {
    let p = match size {
        Some(v) => decimal(v)?,
        None => one(),
    };
    ensure!(p >= one() && p.is_integer() && !rows.is_empty());
    let packages = if size.is_some() {
        (q / &p).ceil()
    } else {
        q.clone()
    };
    let mut total = zero();
    let mut previous = None;
    for (i, t) in rows.iter().enumerate() {
        let start = decimal(&t["tier_lower_bound"])? / &p;
        if let Some((lower, rate)) = previous {
            ensure!(start > lower);
            total += (packages.clone().min(start.clone()) - lower).max(zero()) * rate;
        } else {
            ensure!(start == zero());
        }
        ensure!(size.is_none() || start.is_integer());
        let rate = decimal(
            &t[if size.is_some() {
                "per_unit"
            } else {
                "unit_amount"
            }],
        )?;
        if i + 1 == rows.len() {
            total += (&packages - &start).max(zero()) * &rate;
        }
        previous = Some((start, rate));
    }
    Ok(total)
}

/// One aggregated quantity for one billing period. Event-dependent models
/// require rate_usage so that their partitions cannot be lost.
pub fn rate(price: &Value, q: &Amount) -> Result<Amount> {
    ensure!(q >= &zero());
    let model = key(price, "model_type")?;
    let c = &price[format!("{model}_config")];
    Ok(match model {
        "unit" => q * decimal(&c["unit_amount"])? * default_decimal(&c["scaling_factor"], one())?,
        "unit_with_percent" => {
            q * decimal(&c["unit_amount"])? * decimal(&c["percent"])? / BigInt::from(100)
        }
        "tiered" => tiers(&c["tiers"], q, false)?,
        "bulk" => bulk(&c["tiers"], q)?,
        "package" | "package_with_allocation" => {
            let p = decimal(&c["package_size"])?;
            ensure!(p >= one() && p.is_integer());
            let allocation = if model == "package" {
                zero()
            } else {
                decimal(&c["allocation"])?
            };
            ((q - allocation).max(zero()) / p).ceil() * decimal(&c["package_amount"])?
        }
        "tiered_package" => ladder(list(&c["tiers"])?, q, Some(&c["package_size"]))?,
        _ => bail!(Unsupported("model or missing event context")),
    })
}

/// Private fixture function from the capped tiers guide. No code loading or
/// public model discriminator. Highest qualifying minimum wins.
pub fn capped_tiers(rows: &Value, q: &Amount) -> Result<Amount> {
    ensure!(q >= &zero());
    let mut table = BTreeMap::new();
    for t in list(rows)? {
        ensure!(
            table
                .insert(
                    decimal(&t["min"])?,
                    (decimal(&t["unit_price"])?, decimal(&t["max_total"])?)
                )
                .is_none()
        );
    }
    Ok(table
        .range(..=q.clone())
        .next_back()
        .map_or_else(zero, |(_, (r, cap))| (q * r).min(cap.clone())))
}

pub(super) fn prop<'a>(r: &Row<'a>, k: &str) -> &'a Value {
    match k {
        "event_name" | "idempotency_key" => &r.event[k],
        _ => &r.event["properties"][k],
    }
}

fn matrix(c: &Value, values: &[Value]) -> Result<Amount> {
    let mut matches = c["matrix_values"]
        .as_array()
        .context("cells")?
        .iter()
        .filter(|cell| {
            cell["dimension_values"].as_array().is_some_and(|dims| {
                dims.first() == values.first()
                    && dims.get(1).unwrap_or(&Value::Null) == values.get(1).unwrap_or(&Value::Null)
            })
        });
    if let Some(cell) = matches.next() {
        ensure!(matches.next().is_none());
        Ok(decimal(&cell["unit_amount"])? * default_decimal(&cell["scaling_factor"], one())?)
    } else {
        Ok(decimal(&c["default_unit_amount"])? * default_decimal(&c["scaling_factor"], one())?)
    }
}

fn multiplier(v: &Value) -> Amount {
    if v.is_number()
        && let Ok(n) = decimal(v)
        && n <= Amount::from_integer(1000.into())
        && (&n * BigInt::from(10).pow(12)).is_integer()
    {
        return n;
    }
    one()
}

fn keys<'a>(model: &str, c: &'a Value) -> Result<Vec<&'a str>> {
    let mut keys = vec![];
    match model {
        "matrix" | "daily_credit_allowance" => {
            if model == "daily_credit_allowance" {
                keys.push(key(c, "event_day_property")?);
            }
            let dims = list(&c["dimensions"])?;
            ensure!(dims.len() <= 2);
            keys.push(dims[0].as_str().context("dimension")?);
            if let Some(k) = dims.get(1).and_then(Value::as_str) {
                keys.push(k);
            }
        }
        "grouped_tiered_matrix" | "matrix_with_display_name" => keys.push(key(c, "dimension")?),
        "unit_with_multiplier" => {
            keys.extend([key(c, "multiplier_key")?, key(c, "display_name_key")?])
        }
        "grouped_tiered"
        | "grouped_tiered_package"
        | "grouped_allocation"
        | "cumulative_grouped_allocation"
        | "metered_allowance"
        | "grouped_with_min_max_thresholds"
        | "grouped_with_prorated_minimum" => keys.push(key(c, "grouping_key")?),
        "scalable_matrix_with_unit_pricing" => {
            keys.push(key(c, "first_dimension")?);
            if let Some(k) = c["second_dimension"].as_str() {
                keys.push(k);
            }
            if let Some(k) = c["grouping_key"].as_str() {
                keys.push(k);
            }
        }
        _ => bail!(Unsupported("unresolved model rules")),
    }
    Ok(keys)
}

fn quantity(query: &Query, rows: &[&Row]) -> Result<Amount> {
    let n = query.quantity(rows)?;
    ensure!(!n.is_sign_negative() || n.is_zero());
    Ok(Amount::new(
        n.mantissa().into(),
        BigInt::from(10).pow(n.scale()),
    ))
}

fn filtered_bulk(c: &Value, query: &Query, rows: &[&Row]) -> Result<(Amount, Amount)> {
    let all = quantity(query, rows)?;
    let filters = list(&c["filters"])?;
    let filtered: Vec<_> = rows
        .iter()
        .copied()
        .filter(|r| {
            filters
                .iter()
                .all(|f| prop(r, f["property_key"].as_str().unwrap_or("")) == &f["property_value"])
        })
        .collect();
    let q = quantity(query, &filtered)?;
    let mut table = BTreeMap::new();
    for t in list(&c["tiers"])? {
        ensure!(
            table
                .insert(
                    default_decimal(&t["tier_lower_bound"], zero())?,
                    decimal(&t["unit_amount"])?
                )
                .is_none()
        );
    }
    let (_, unit) = table.range(..=all).next_back().context("tier")?;
    let amount = &q * unit;
    Ok((q, amount))
}

fn event_output(c: &Value, query: &Query, rows: &[&Row]) -> Result<(Amount, Amount)> {
    let rate_key = key(c, "unit_rating_key")?;
    let grouping_key = c["grouping_key"].as_str();
    // A non-additive metric must run once per effective rate. Keep the
    // original event untouched for SQL expressions and caller grouping.
    let mut buckets = BTreeMap::<(Amount, Option<Scalar>), Vec<&Row>>::new();
    for row in rows {
        let value = prop(row, rate_key);
        let rate = decimal(if value.is_null() {
            &c["default_unit_rate"]
        } else {
            value
        })?;
        let group = grouping_key
            .map(|k| Scalar::parse(prop(row, k)))
            .transpose()?;
        buckets.entry((rate, group)).or_default().push(row);
    }
    let mut count = zero();
    let mut total = zero();
    for ((rate, _), group) in buckets {
        let q = quantity(query, &group)?;
        total += &q * rate;
        count += q;
    }
    Ok((count, total))
}

pub(super) fn aggregate(price: &Value, query: &Query, rows: &[&Row]) -> Result<(Amount, Amount)> {
    let model = key(price, "model_type")?;
    let c = &price[format!("{model}_config")];
    if c["prorate"] == true {
        bail!(Unsupported("model-specific proration"));
    }
    match model {
        "unit"
        | "unit_with_percent"
        | "package"
        | "package_with_allocation"
        | "tiered"
        | "tiered_package"
        | "bulk" => {
            let q = quantity(query, rows)?;
            let amount = rate(price, &q)?;
            return Ok((q, amount));
        }
        "bulk_with_filters" => return filtered_bulk(c, query, rows),
        "event_output" => return event_output(c, query, rows),
        _ => {}
    }
    let keys = keys(model, c)?;
    let mut buckets = BTreeMap::<Vec<Scalar>, (Vec<Value>, Vec<&Row>)>::new();
    for row in rows {
        let mut values: Vec<_> = keys.iter().map(|k| prop(row, k).clone()).collect();
        if model == "metered_allowance"
            && values[0] != c["consumption_grouping_value"]
            && values[0] != c["allowance_grouping_value"]
        {
            continue;
        }
        if model == "unit_with_multiplier" {
            let m = multiplier(&values[0]);
            values[0] = json!(display(&m));
            if values[1].is_null() {
                values[1] = if m == one() {
                    c["default_display_name"].clone()
                } else {
                    json!(format!("{}× rate", display(&m)))
                };
            }
        }
        // Cumulative allocations depend on typed group order (2 before 10).
        let group = values
            .iter()
            .map(Scalar::parse)
            .collect::<Result<Vec<_>>>()?;
        buckets
            .entry(group)
            .or_insert_with(|| (values, vec![]))
            .1
            .push(row);
    }
    let mut total = zero();
    let mut count = zero();
    let mut days = BTreeMap::<Scalar, Amount>::new();
    let mut allowance = zero();
    for (coordinates, (values, group)) in buckets {
        let x = &values[0];
        let q = quantity(query, &group)?;
        let amount = match model {
            "matrix" => &q * matrix(c, &values)?,
            "daily_credit_allowance" => {
                ensure!(!x.is_null());
                // Use the same typed day as the cell key, even for 1 vs 1.0.
                *days.entry(coordinates[0].clone()).or_default() += &q * matrix(c, &values[1..])?;
                zero()
            }
            "matrix_with_display_name" => {
                let cell = list(&c["unit_amounts"])?
                    .iter()
                    .find(|t| t["dimension_value"] == *x)
                    .context(Unsupported("unmapped matrix dimension"))?;
                &q * decimal(&cell["unit_amount"])?
            }
            "scalable_matrix_with_unit_pricing" => {
                let second = if c["second_dimension"].is_null() {
                    &Value::Null
                } else {
                    &values[1]
                };
                let cell = list(&c["matrix_scaling_factors"])?
                    .iter()
                    .find(|t| {
                        t["first_dimension_value"] == *x && t["second_dimension_value"] == *second
                    })
                    .context(Unsupported("unmapped scaling factor"))?;
                &q * decimal(&cell["scaling_factor"])? * decimal(&c["unit_price"])?
            }
            "grouped_tiered_matrix" => {
                let tiers: Vec<_> = list(&c["tiers"])?
                    .iter()
                    .filter(|t| t["dimension_value"] == *x)
                    .cloned()
                    .collect();
                if tiers.is_empty() {
                    &q * decimal(&c["default_unit_amount"])?
                } else {
                    ladder(&tiers, &q, None)?
                }
            }
            "grouped_tiered" | "grouped_tiered_package" => {
                ladder(list(&c["tiers"])?, &q, c.get("package_size"))?
            }
            "grouped_allocation" => {
                (&q - decimal(&c["allocation"])?).max(zero()) * decimal(&c["overage_unit_rate"])?
            }
            "cumulative_grouped_allocation" => {
                let pool = decimal(&c["cumulative_allocation"])?;
                let increment = (&count + &q - &pool).max(zero()) - (&count - pool).max(zero());
                increment.max(&q - decimal(&c["group_allocation"])?) * decimal(&c["unit_amount"])?
            }
            "grouped_with_min_max_thresholds" => {
                let min = decimal(&c["minimum_charge"])?;
                let max = decimal(&c["maximum_charge"])?;
                ensure!(min <= max);
                (&q * decimal(&c["per_unit_rate"])?).max(min).min(max)
            }
            "grouped_with_prorated_minimum" => {
                (&q * decimal(&c["unit_rate"])?).max(decimal(&c["minimum"])?)
            }
            "unit_with_multiplier" => &q * decimal(&c["unit_amount"])? * decimal(x)?,
            "metered_allowance" => {
                if x == &c["allowance_grouping_value"] {
                    allowance += q;
                    continue;
                }
                &q * decimal(&c["unit_amount"])?
            }
            _ => bail!(Unsupported("model")),
        };
        total += amount;
        count += q;
    }
    for day in days.into_values() {
        total += (day - decimal(&c["daily_allowance"])?).max(zero());
    }
    if model == "metered_allowance" {
        total = (total - allowance * decimal(&c["unit_amount"])?).max(zero());
    }
    Ok((count, total))
}

/// Resolve dependencies and currency before calling. Only the floor is
/// proratable. The pinned creation variants cannot name upstream prices.
pub fn percent_composite(config: &Value, upstream: &[Amount], served: &Amount) -> Result<Amount> {
    let percent = decimal(&config["percent"])?;
    ensure!(percent > zero() && percent <= one() && served >= &zero() && served <= &one());
    let mut floor = default_decimal(&config["minimum_amount"], zero())?;
    if config["prorated"] == true {
        floor *= served;
    }
    let fee = (upstream.iter().sum::<Amount>() * percent).max(floor.clone());
    if config["maximum_amount"].is_null() {
        return Ok(fee);
    }
    let cap = decimal(&config["maximum_amount"])?;
    ensure!(cap >= floor);
    Ok(fee.min(cap))
}
