use super::{
    lookup,
    parser::Parameters,
    query::{Expr, Query, Row},
};
use crate::{
    customers, events,
    http::{Input, Reply, json, problem, validation},
    runtime::{Instant, State},
    subscriptions::{self, Calendar, Interval, UsageTimeline},
};
use anyhow::{Context, Result, ensure};
use chrono::DateTime;
use rust_decimal::Decimal;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

type Window = (Instant, Instant);

fn utc(text: &str) -> Result<Instant> {
    ensure!(text.ends_with('Z') || text.ends_with("+00:00"));
    if let Some((_, tail)) = text.split_once('.') {
        ensure!(
            tail.bytes()
                .take_while(u8::is_ascii_digit)
                .skip(9)
                .all(|b| b == b'0')
        );
    }
    let at = DateTime::parse_from_rfc3339(text)?;
    ensure!(at.timestamp_subsec_nanos() < 1_000_000_000);
    Ok(at.to_utc())
}

// Private fixture intervals use the same eligibility rules as live schedules.
fn timeline(
    providers: &BTreeMap<String, Value>,
    state: &State,
    id: &str,
) -> Result<Option<UsageTimeline>> {
    if let Some(terms) = subscriptions::usage(state, id)? {
        return Ok(Some(terms));
    }
    let Some(seed) = providers
        .get("metrics")
        .and_then(|p| p["timelines"].get(id))
    else {
        return Ok(None);
    };
    let Some(owner) = customers::resolve(
        state,
        seed["customer_id"].as_str(),
        seed["external_customer_id"].as_str(),
    ) else {
        return Ok(None);
    };
    let zone = owner["timezone"].as_str().unwrap_or("UTC");
    let start: Instant = serde_json::from_value(seed["start"].clone())?;
    let end: Instant = serde_json::from_value(seed["end"].clone())?;
    let mut prices = vec![];
    for (i, p) in seed["prices"]
        .as_array()
        .context("prices")?
        .iter()
        .enumerate()
    {
        let lo = p
            .get("start")
            .cloned()
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or(start);
        let hi = p
            .get("end")
            .cloned()
            .map(serde_json::from_value)
            .transpose()?
            .unwrap_or(end);
        let mut price = p.clone();
        price["billable_metric"] = json!({"id":p["billable_metric_id"]});
        prices.push(Interval {
            id: format!("seed_{i}"),
            start: lo,
            end: Some(hi),
            trial: false,
            custom_day: false,
            price_interval_id: None,
            anchor: Calendar::new(zone)?.anchor(lo, &Value::Null, false)?,
            price,
            options: p.clone(),
            adjustment: Value::Null,
            transitions: vec![],
        });
    }
    Ok(Some(UsageTimeline {
        owner: owner["id"].as_str().context("owner")?.into(),
        zone: zone.into(),
        current_period: (start..end).contains(&state.now()).then_some((start, end)),
        prices,
    }))
}

pub(super) fn handle(input: &Input, state: &mut State) -> Result<Reply> {
    let Some(terms) = timeline(input.providers, state, &input.params["subscription_id"])? else {
        return Ok(problem(404, "resource-not-found", "Subscription not found"));
    };
    if let Some(age) = input.headers.get("orb-cache-max-age-seconds")
        && age
            .to_str()
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .is_none()
    {
        return Ok(validation("Orb-Cache-Max-Age-Seconds"));
    }
    let events = events::effective(state)?;
    let Ok(data) = project(input, state, &terms, &events) else {
        return Ok(validation("usage parameters or metric expression"));
    };
    let mut reply = json(200, json!({"data":data}));
    // Fresh recomputation also satisfies a zero maximum tolerated age.
    if input
        .headers
        .get("orb-cache-control")
        .is_some_and(|v| v == "cache")
    {
        reply = reply.header("orb-cache-updated-at", &state.now().to_rfc3339());
    }
    Ok(reply)
}

fn windows(input: &Input, terms: &UsageTimeline) -> Result<(Window, Vec<Window>)> {
    let bounds = match (input.param("timeframe_start"), input.param("timeframe_end")) {
        (None, None) => terms.current_period.context("current period")?,
        (Some(a), Some(b)) => (utc(a)?, utc(b)?),
        _ => anyhow::bail!("both bounds required"),
    };
    let (mut start, end) = bounds;
    ensure!(start < end);
    let calendar = Calendar::new(&terms.zone)?;
    let mut windows = vec![];
    while start < end {
        ensure!(windows.len() < 3660);
        let stop = if input.param("granularity") == Some("day") {
            calendar.days(start, 1)?.min(end)
        } else {
            end
        };
        ensure!(start < stop);
        windows.push((start, stop));
        start = stop;
    }
    Ok((bounds, windows))
}

fn dimensions<'a>(input: &'a Input) -> Result<Vec<(&'a str, &'a str)>> {
    let mut dims: Vec<(&str, &str)> = vec![];
    for prefix in ["first", "second"] {
        match (
            input.param(&format!("{prefix}_dimension_key")),
            input.param(&format!("{prefix}_dimension_value")),
        ) {
            (None, None) => {}
            (Some(k), Some(v)) => {
                ensure!(
                    !k.trim().is_empty()
                        && (prefix == "first" || (!dims.is_empty() && dims[0].0 != k))
                );
                dims.push((k, v));
            }
            _ => anyhow::bail!("missing dimension"),
        }
    }
    Ok(dims)
}

// Preserve the two coordinate positions even when a config contains a null.
fn matrix_keys(price: &Value) -> Result<[Option<&str>; 2]> {
    let model = price["model_type"].as_str().unwrap_or("matrix");
    let config = &price[format!("{model}_config")];
    Ok(match model {
        "matrix" | "matrix_with_allocation" | "tiered_matrix_with_allocation" => [
            config["dimensions"][0].as_str(),
            config["dimensions"][1].as_str(),
        ],
        "matrix_with_display_name" | "grouped_tiered_matrix" => {
            [config["dimension"].as_str(), None]
        }
        "matrix_with_threshold_discounts"
        | "scalable_matrix_with_unit_pricing"
        | "scalable_matrix_with_tiered_pricing" => [
            config["first_dimension"].as_str(),
            config["second_dimension"].as_str(),
        ],
        _ => anyhow::bail!("matrix price required"),
    })
}

fn price_dimensions<'a>(state: &'a State, p: &'a Interval) -> Result<Vec<(&'a str, &'a Value)>> {
    let cfg = &p.price["dimensional_price_configuration"];
    if cfg.is_null() {
        return Ok(vec![]);
    }
    let id = cfg["dimensional_price_group_id"]
        .as_str()
        .context("group")?;
    let keys = state.resources.get("catalog").context("catalog")?["groups"][id]["dimensions"]
        .as_array()
        .context("dimensions")?;
    let values = cfg["dimension_values"].as_array().context("values")?;
    ensure!(keys.len() == values.len());
    keys.iter()
        .zip(values)
        .map(|(k, v)| Ok((k.as_str().context("key")?, v)))
        .collect()
}

// The usage endpoint's group_by always names a literal event property.
fn group_label(key: &str, row: &Row) -> Option<String> {
    match &row.event["properties"][key] {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        v => Some(v.to_string()),
    }
}

struct Partition {
    query: Query,
    // Use the effective report index. Additive backfills can reuse a key.
    groups: BTreeMap<Option<String>, BTreeSet<usize>>,
}

type Partitions<'a> = BTreeMap<Parameters<'a>, Partition>;

struct Selection<'a> {
    metric: Option<&'a str>,
    group: Option<&'a str>,
    dims: &'a [(&'a str, &'a str)],
    require_match: bool,
}

// Both the HTTP projection and threshold evaluation measure a metric over
// the union of eligible reports for each parameter set. Price intervals can
// overlap, and even non-additive queries must run on the whole union.
fn partitions<'a>(
    state: &'a State,
    providers: &'a BTreeMap<String, Value>,
    terms: &'a UsageTimeline,
    rows: &[Row],
    (start, end): Window,
    Selection {
        metric,
        group,
        dims,
        require_match,
    }: Selection,
) -> Result<BTreeMap<&'a str, Partitions<'a>>> {
    let mut candidates = BTreeMap::<&str, Vec<usize>>::new();
    for (i, row) in rows.iter().enumerate() {
        for price in terms.eligible(&row.customer, row.at) {
            candidates.entry(&price.id).or_default().push(i);
        }
    }
    let mut metrics = BTreeMap::<&str, Partitions>::new();
    for p in &terms.prices {
        if p.start >= end || p.end.is_some_and(|t| t <= start) {
            continue;
        }
        let id = p.price["billable_metric"]["id"]
            .as_str()
            .context("metric")?;
        if metric.is_some_and(|selected| selected != id) {
            continue;
        }
        let def = super::definition(state, providers, id).context("metric definition")?;
        ensure!(matches!(
            def["status"].as_str(),
            Some("active" | "archived")
        ));
        // Validate every interval before sharing a query, including when
        // an explicit override resolves to the same value as the default.
        let params = Query::resolve_parameters(
            &def["parameter_definitions"],
            &p.options["metric_parameter_overrides"],
        )?;
        let part = match metrics.entry(id).or_default().entry(params) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let query =
                    Query::parse_resolved(def["sql"].as_str().context("sql")?, entry.key())?;
                entry.insert(Partition {
                    query,
                    groups: BTreeMap::new(),
                })
            }
        };
        if let Some(g) = group {
            ensure!(part.query.decomposable() || p.price["invoice_grouping_key"] == g);
        }
        if !dims.is_empty() {
            let keys = matrix_keys(&p.price)?;
            for (i, &(key, _)) in dims.iter().enumerate() {
                ensure!(keys[i] == Some(key));
            }
        }
        let filter = p.options["filter"].as_str().map(Expr::parse).transpose()?;
        let required = price_dimensions(state, p)?;
        for &i in candidates.get(p.id.as_str()).into_iter().flatten() {
            let row = &rows[i];
            if !required
                .iter()
                .all(|&(k, v)| &row.event["properties"][k] == v)
            {
                continue;
            }
            if let Some(f) = &filter
                && !f.matches(row)?
            {
                continue;
            }
            if require_match && !part.query.matches(row)? {
                continue;
            }
            let label = if let Some(g) = group {
                let Some(label) = group_label(g, row) else {
                    continue;
                };
                Some(label)
            } else {
                None
            };
            part.groups.entry(label).or_default().insert(i);
        }
    }
    Ok(metrics)
}

fn quantity(
    parts: &Partitions<'_>,
    rows: &[Row],
    label: &Option<String>,
    (lo, hi): Window,
) -> Result<Decimal> {
    let mut qty = Decimal::ZERO;
    for part in parts.values() {
        let scoped = part
            .groups
            .get(label)
            .into_iter()
            .flatten()
            .map(|&i| &rows[i])
            .filter(|r| (lo..hi).contains(&r.at))
            .collect::<Vec<_>>();
        qty = qty
            .checked_add(part.query.quantity(&scoped)?)
            .context("usage overflow")?;
    }
    Ok(qty)
}

pub(crate) fn metric_quantity(
    state: &State,
    providers: &BTreeMap<String, Value>,
    terms: &UsageTimeline,
    rows: &[Row],
    window: Window,
    id: &str,
) -> Result<Option<Decimal>> {
    // Legacy catalog fixtures can link a price without a query definition.
    // A missing definition or an empty match must not trigger a zero alert.
    if super::definition(state, providers, id).is_none() {
        return Ok(None);
    }
    let selection = Selection {
        metric: Some(id),
        group: None,
        dims: &[],
        require_match: true,
    };
    let metrics = partitions(state, providers, terms, rows, window, selection)?;
    let Some(parts) = metrics.get(id) else {
        return Ok(None);
    };
    if parts.values().all(|part| part.groups.is_empty()) {
        return Ok(None);
    }
    quantity(parts, rows, &None, window).map(Some)
}

fn project(
    input: &Input,
    state: &State,
    terms: &UsageTimeline,
    events: &[&Value],
) -> Result<Vec<Value>> {
    let ((start, end), windows) = windows(input, terms)?;
    let mode = input.param("view_mode").unwrap_or("cumulative");
    let metric = input.param("billable_metric_id");
    let group = input.param("group_by");
    let dims = dimensions(input)?;
    ensure!(metric.is_some() == (group.is_some() || !dims.is_empty()));
    ensure!(
        metric.is_none_or(|k| !k.trim().is_empty()) && group.is_none_or(|k| !k.trim().is_empty())
    );
    let mut rows = vec![];
    for &event in events {
        let Some(customer) = events::customer(state, event) else {
            continue;
        };
        let row = Row::new(event, customer["id"].as_str().context("customer")?.into())?;
        if (start..end).contains(&row.at)
            && dims.iter().all(|&(key, v)| event["properties"][key] == v)
        {
            rows.push(row);
        }
    }
    let selection = Selection {
        metric,
        group,
        dims: &dims,
        require_match: group.is_some(),
    };
    let metrics = partitions(
        state,
        input.providers,
        terms,
        &rows,
        (start, end),
        selection,
    )?;
    let mut data = vec![];
    ensure!(metric.is_none() || !metrics.is_empty());
    for (id, parts) in metrics {
        let def = lookup(input, state, id).unwrap();
        let mut labels: BTreeSet<_> = parts
            .values()
            .flat_map(|p| p.groups.keys().cloned())
            .collect();
        if group.is_none() {
            labels.insert(None);
        }
        for label in labels {
            let mut usage = vec![];
            for &(a, b) in &windows {
                let lo = if mode == "cumulative" { start } else { a };
                let qty = quantity(&parts, &rows, &label, (lo, b))?;
                let quantity = qty.normalize().to_string().parse::<serde_json::Number>()?;
                usage.push(json!({"timeframe_start":a,"timeframe_end":b,"quantity":quantity}));
            }
            let mut record = json!({"billable_metric":{"id":id,"name":def["name"]},"usage":usage,"view_mode":mode});
            if let Some(value) = label {
                record["metric_group"] = json!({"property_key":group,"property_value":value});
            }
            data.push(record);
        }
    }
    Ok(data)
}

// Same default cumulative selection, windows and quantity as GET /usage.
// A failed expression is unknown and must never be shown as zero.
pub(crate) fn current_meters(
    state: &State,
    providers: &BTreeMap<String, Value>,
    id: &str,
    events: &[&Value],
) -> Result<Vec<Value>> {
    let Some(terms) = timeline(providers, state, id)? else {
        return Ok(vec![]);
    };
    let Some((start, end)) = terms.current_period else {
        return Ok(vec![]);
    };
    let mut rows = vec![];
    for &event in events {
        if let Some(c) = events::customer(state, event) {
            let row = Row::new(event, c["id"].as_str().context("customer")?.into())?;
            if (start..end).contains(&row.at) {
                rows.push(row);
            }
        }
    }
    let ids: BTreeSet<_> = terms
        .prices
        .iter()
        .filter(|p| p.start < end && p.end.is_none_or(|t| t > start))
        .filter_map(|p| p.price["billable_metric"]["id"].as_str())
        .collect();
    let mut projected = vec![];
    for metric in ids {
        let selection = Selection {
            metric: Some(metric),
            group: None,
            dims: &[],
            require_match: false,
        };
        let qty = partitions(state, providers, &terms, &rows, (start, end), selection)
            .and_then(|m| quantity(m.get(metric).context("metric")?, &rows, &None, (start, end)))
            .ok()
            .map(|d| d.normalize().to_string());
        let def = super::definition(state, providers, metric).unwrap_or(&Value::Null);
        projected.push(json!({"type":"meter","id":format!("{id}/{metric}"),"metric_id":metric,
            "customer_id":terms.owner,"subscription_id":id,"name":def["name"],
            "quantity":qty,"confirmed":qty.is_some(),"unit":def["item"]["name"].as_str().unwrap_or("units"),
            "period_start":start,"period_end":end}));
    }
    Ok(projected)
}
