use super::*;
use crate::{
    events,
    http::{self, Input, Reply, Routes},
    metrics::{
        self,
        query::{Expr, Query, Row, Scalar},
    },
    runtime::{Instant, State},
    subscriptions::{Anchor, Calendar, Cycle},
};
use chrono::TimeDelta;
use hyper::Method;
use serde_json::json;
use std::collections::BTreeMap;

pub fn register(routes: &mut Routes) -> Result<()> {
    for path in [
        "/prices/evaluate",
        "/prices/{price_id}/evaluate",
        "/prices/evaluate_preview_events",
    ] {
        routes.add(Method::POST, path, handle)?;
    }
    Ok(())
}

#[derive(Debug)]
struct Missing;
impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Price or customer not found")
    }
}
impl std::error::Error for Missing {}

fn handle(input: &Input, state: &mut State) -> Result<Reply> {
    Ok(match evaluate(input, state) {
        Ok(data) => http::json(200, json!({"data":data})),
        Err(err) if err.is::<Missing>() => {
            http::problem(404, "resource-not-found", "Price or customer not found")
        }
        Err(err) if err.is::<Unsupported>() => {
            http::problem(400, "constraint-violation", "Unsupported rating rule")
        }
        Err(_) => http::validation("price evaluation"),
    })
}

pub(super) fn metric_id(price: &Value) -> Option<&str> {
    price["billable_metric_id"]
        .as_str()
        .or_else(|| price["billable_metric"]["id"].as_str())
}

fn dimensions<'a>(state: &'a State, p: &'a Value) -> Result<Vec<(&'a str, &'a Value)>> {
    let d = &p["dimensional_price_configuration"];
    if d.is_null() {
        return Ok(vec![]);
    }
    let groups = state.resources.get("catalog").context("catalog")?["groups"]
        .as_object()
        .context("groups")?;
    let group = match (
        d["dimensional_price_group_id"].as_str(),
        d["external_dimensional_price_group_id"].as_str(),
    ) {
        (Some(id), None) => groups.get(id),
        (None, Some(alias)) => groups
            .values()
            .find(|g| g["external_dimensional_price_group_id"] == alias),
        _ => None,
    }
    .context("dimensional price group")?;
    let keys = list(&group["dimensions"])?;
    let values = list(&d["dimension_values"])?;
    ensure!(metric_id(p) == group["billable_metric_id"].as_str() && keys.len() == values.len());
    keys.iter()
        .zip(values)
        .map(|(k, v)| Ok((k.as_str().context("dimension")?, v)))
        .collect()
}

pub(crate) fn number(n: &Amount) -> Result<Value> {
    if n.is_integer() {
        return Ok(Value::Number(n.to_integer().to_string().parse()?));
    }
    Ok(Value::Number(display(n).trim_end_matches('0').parse()?))
}

fn scalar(v: Scalar) -> Result<Value> {
    Ok(match v {
        Scalar::Null => Value::Null,
        Scalar::Text(s) => json!(s),
        Scalar::Bool(b) => json!(b),
        Scalar::Num(n) => Value::Number(n.normalize().to_string().parse()?),
    })
}

pub(super) fn cycle(p: &Value) -> Result<Option<Cycle>> {
    Ok(Some(match key(p, "cadence")? {
        "one_time" => return Ok(None),
        "monthly" => Cycle::Months(1),
        "quarterly" => Cycle::Months(3),
        "semi_annual" => Cycle::Months(6),
        "annual" => Cycle::Months(12),
        "custom" => Cycle::from_config(&p["billing_cycle_configuration"])?,
        _ => bail!("cadence"),
    }))
}

pub(crate) struct Usage<'a> {
    query: Query,
    filter: Option<Expr>,
    dimensions: Vec<(&'a str, &'a Value)>,
    required_rate_key: Option<&'a str>,
}
impl<'a> Usage<'a> {
    pub(crate) fn new(
        state: &'a State,
        p: &'a Value,
        metric: &Value,
        options: &Value,
    ) -> Result<Self> {
        ensure!(metric_id(p).is_some() && metric_id(p) == metric["id"].as_str());
        let output = &p["event_output_config"];
        let required_rate_key =
            if p["model_type"] == "event_output" && output["default_unit_rate"].is_null() {
                Some(key(output, "unit_rating_key")?)
            } else {
                None
            };
        Ok(Self {
            query: Query::parse(
                key(metric, "sql")?,
                &metric["parameter_definitions"],
                &options["metric_parameter_overrides"],
            )?,
            filter: options["filter"].as_str().map(Expr::parse).transpose()?,
            dimensions: dimensions(state, p)?,
            required_rate_key,
        })
    }
    pub(crate) fn aggregate(&self, price: &Value, matched: &[&Row]) -> Result<(Amount, Amount)> {
        models::aggregate(price, &self.query, matched)
    }
    pub(crate) fn matches(&self, row: &Row) -> Result<bool> {
        // An unrated report must not create a group or enter the metric.
        if self
            .required_rate_key
            .is_some_and(|k| models::prop(row, k).is_null())
        {
            return Ok(false);
        }
        Ok(self
            .dimensions
            .iter()
            .all(|(k, v)| row.event["properties"][*k] == **v)
            && self.filter.as_ref().map_or(Ok(true), |f| f.matches(row))?
            && self.query.matches(row)?)
    }
}

/// Price one service period of already attributed, time-scoped rows. Apply
/// interval parameters, dimensional restrictions and the metric's own SQL.
pub fn rate_usage(
    state: &State,
    p: &Value,
    metric: &Value,
    options: &Value,
    rows: &[&Row],
) -> Result<(Amount, Amount)> {
    let usage = Usage::new(state, p, metric, options)?;
    let mut matched = vec![];
    for &row in rows {
        if usage.matches(row)? {
            matched.push(row);
        }
    }
    usage.aggregate(p, &matched)
}

struct Evaluation<'a> {
    state: &'a State,
    rows: Vec<Row<'a>>,
    calendar: Calendar,
    anchor: Anchor,
    start: Instant,
}

impl Evaluation<'_> {
    fn groups(&self, p: &Value, options: &Value, metric: Option<&Value>) -> Result<Vec<Value>> {
        let cycle = cycle(p)?;
        let keys = options["grouping_keys"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|k| Expr::parse(k.as_str().context("group")?))
            .collect::<Result<Vec<_>>>()?;
        let Some(metric) = metric else {
            ensure!(
                keys.is_empty()
                    && options["filter"].is_null()
                    && options["metric_parameter_overrides"].is_null()
                    && p["dimensional_price_configuration"].is_null()
            );
            let q = default_decimal(&p["fixed_price_quantity"], one())?;
            return Ok(vec![
                json!({"grouping_values":[],"quantity":number(&q)?,"amount":display(&rate(p,&q)?)}),
            ]);
        };
        ensure!(p["fixed_price_quantity"].is_null() && p["billed_in_advance"] != true);
        let usage = Usage::new(self.state, p, metric, options)?;
        let mut groups = BTreeMap::<Vec<Scalar>, BTreeMap<Instant, Vec<&Row>>>::new();
        if keys.is_empty() {
            groups.entry(vec![]).or_default();
        }
        for row in &self.rows {
            if !usage.matches(row)? {
                continue;
            }
            let key = keys
                .iter()
                .map(|k| k.scalar(row))
                .collect::<Result<Vec<_>>>()?;
            if key.contains(&Scalar::Null) {
                continue;
            }
            let start = match cycle {
                Some(c) => self.calendar.period(self.anchor, c, row.at)?.0,
                None => self.start,
            };
            groups
                .entry(key)
                .or_default()
                .entry(start)
                .or_default()
                .push(row);
            ensure!(groups.len() <= 1000);
        }
        let mut result = vec![];
        if groups.is_empty() {
            // Validate the selected model even when no grouping key matched.
            models::aggregate(p, &usage.query, &[])?;
        }
        for (group, mut periods) in groups {
            if periods.is_empty() {
                periods.insert(self.start, vec![]);
            }
            let mut quantity = zero();
            let mut amount = zero();
            for rows in periods.values() {
                let (q, a) = models::aggregate(p, &usage.query, rows)?;
                quantity += q;
                amount += a;
            }
            let values = group.into_iter().map(scalar).collect::<Result<Vec<_>>>()?;
            result.push(json!({"grouping_values":values,"quantity":number(&quantity)?,"amount":display(&amount)}));
        }
        Ok(result)
    }
}

fn price<'a>(state: &'a State, options: &'a Value, path: Option<&str>) -> Result<&'a Value> {
    let id = path.or_else(|| options["price_id"].as_str());
    let alias = options["external_price_id"].as_str();
    let inline = options["price"].as_object();
    ensure!(
        [id.is_some(), alias.is_some(), inline.is_some()]
            .into_iter()
            .filter(|v| *v)
            .count()
            == 1
    );
    if inline.is_some() {
        let p = &options["price"];
        ensure!((p["cadence"] == "custom") != p["billing_cycle_configuration"].is_null());
        if !p["invoicing_cycle_configuration"].is_null() {
            Cycle::from_config(&p["invoicing_cycle_configuration"])?;
        }
        return Ok(p);
    }
    let prices = state.resources.get("catalog").context(Missing)?["prices"]
        .as_object()
        .context(Missing)?;
    let record = if let Some(id) = id {
        prices.get(id)
    } else {
        prices
            .values()
            .find(|p| p["row"]["external_price_id"].as_str() == alias)
    };
    Ok(&record.context(Missing)?["row"])
}

fn evaluate(input: &Input, state: &State) -> Result<Vec<Value>> {
    let body = input.body.as_ref().context("body")?;
    let preview = input.operation == "evaluate-preview-events";
    let path = input.params.get("price_id").map(String::as_str);
    let start = events::instant(key(body, "timeframe_start")?).context("start")?;
    let end = events::instant(key(body, "timeframe_end")?).context("end")?;
    ensure!(start < end && (preview || state.now() - start <= TimeDelta::days(100)));
    ensure!(body["customer_id"].is_string() != body["external_customer_id"].is_string());
    ensure!(!preview || body["customer_id"].is_string());
    let customer = events::customer(state, body).context(Missing)?;
    let id = key(&customer, "id")?;
    let calendar = Calendar::new(customer["timezone"].as_str().unwrap_or("UTC"))?;
    let anchor = calendar.anchor(start, &Value::Null, true)?;
    let events = if preview {
        list(&body["events"])?.iter().collect()
    } else {
        events::for_stage(state, crate::runtime::Stage::Rating)?
    };
    let mut rows = vec![];
    for event in events {
        if preview {
            ensure!(
                events::occurrence(event).is_some() && !key(event, "event_name")?.trim().is_empty()
            );
            ensure!(
                event["properties"]
                    .as_object()
                    .context("properties")?
                    .values()
                    .all(events::scalar)
            );
            ensure!(event["customer_id"].is_null() || event["external_customer_id"].is_null());
        }
        let inherit =
            preview && event["customer_id"].is_null() && event["external_customer_id"].is_null();
        if !inherit && !events::customer(state, event).is_some_and(|c| c["id"] == id) {
            continue;
        }
        let row = Row::new(event, id.to_owned())?;
        if (start..end).contains(&row.at) {
            rows.push(row);
        }
    }
    let context = Evaluation {
        state,
        rows,
        calendar,
        anchor,
        start,
    };
    let requests = if path.is_some() {
        std::slice::from_ref(body)
    } else {
        list(&body["price_evaluations"])?
    };
    let mut data = vec![];
    let mut count = 0;
    for (index, options) in requests.iter().enumerate() {
        let p = price(state, options, path)?;
        let metric = metric_id(p)
            .map(|id| metrics::lookup(input, state, id).context("metric"))
            .transpose()?;
        let inline = options["price"].is_object();
        if inline {
            let item = key(p, "item_id")?;
            if let Some(m) = metric {
                ensure!(m["status"] == "active" && m["item"]["id"] == item);
                ensure!(p["license_type_id"].is_null() || p["model_type"] == "unit");
            } else {
                ensure!(
                    state
                        .resources
                        .get("catalog")
                        .and_then(|c| c["items"].get(item))
                        .is_some()
                );
            }
        }
        let groups = context.groups(p, options, metric)?;
        if path.is_some() {
            return Ok(groups);
        }
        count += groups.len();
        ensure!(count <= 1000);
        data.push(
            json!({"currency":p["currency"],"price_groups":groups,"price_id":p["id"],
            "external_price_id":if inline{&Value::Null}else{&p["external_price_id"]},
            "inline_price_index":inline.then_some(index)}),
        );
    }
    Ok(data)
}

#[derive(Debug)]
pub struct Installment {
    pub start: Instant,
    pub end: Instant,
    pub cumulative_quantity: Amount,
    pub cumulative_amount: Amount,
    pub amount: Amount,
}

/// Rate an attributed usage interval from its start through an exclusive
/// cutoff. Recompute the metric over each prefix (including DISTINCT) and
/// subtract the previous amount only within the same billing cycle.
pub fn installments(
    state: &State,
    interval: &crate::subscriptions::Interval,
    metric: &Value,
    calendar: &Calendar,
    rows: &[&Row],
    through: Instant,
) -> Result<Vec<Installment>> {
    let price = &interval.price;
    let billing = cycle(price)?;
    let config = &price["invoicing_cycle_configuration"];
    let invoice = if config.is_null() {
        None
    } else {
        Some(Cycle::from_config(config)?)
    };
    let mut start = interval.start;
    let stop = interval.end.unwrap_or(through).min(through);
    let mut cuts = vec![];
    while start < stop {
        let end = match billing {
            Some(c) => calendar.period(interval.anchor, c, start)?.1.min(stop),
            None => stop,
        };
        let mut previous = zero();
        let mut lo = start;
        while lo < end {
            ensure!(cuts.len() < 3660);
            let hi = match invoice {
                Some(c) => calendar.period(interval.anchor, c, lo)?.1.min(end),
                None => end,
            };
            ensure!(hi > lo);
            let prefix: Vec<_> = rows
                .iter()
                .copied()
                .filter(|r| (start..hi).contains(&r.at))
                .collect();
            let (q, total) = rate_usage(state, price, metric, &interval.options, &prefix)?;
            cuts.push(Installment {
                start: lo,
                end: hi,
                cumulative_quantity: q,
                cumulative_amount: total.clone(),
                amount: &total - previous,
            });
            previous = total;
            lo = hi;
        }
        ensure!(end > start);
        start = end;
    }
    Ok(cuts)
}
