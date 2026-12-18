use super::*;
use crate::{
    events,
    metrics::{self, query::Row},
    subscriptions::Interval,
};
use chrono::TimeDelta;

pub(super) fn total(state: &State, a: &Alert) -> Result<Amount> {
    let id = a.wire["customer"]["id"].as_str().context("customer")?;
    let currency = a.wire["currency"].as_str().context("currency")?;
    let mut total = Amount::default();
    if let Some(book) = state.resources.get(&format!("ledger.book.{id}")) {
        for block in array(&book["blocks"]) {
            if block["unit"] == currency
                && block["deleted"] != true
                && block["pending"] != true
                && time(&block["effective"])? <= state.now()
                && (block["expiry"].is_null() || time(&block["expiry"])? > state.now())
            {
                total += decimal(&block["balance"])?;
            }
        }
    }
    Ok(total)
}

pub(super) fn balance(state: &mut State, a: &mut Alert) -> Result<()> {
    // Managing an alert must not consume an observation still in the queue.
    let total = if state.is_queued()
        && let Some(previous) = &a.previous
    {
        decimal(&json!(previous))?
    } else {
        total(state, a)?
    };
    apply(state, a, total, true)
}

pub(super) fn apply(state: &mut State, a: &mut Alert, total: Amount, enabled: bool) -> Result<()> {
    let v = &mut a.wire;
    let id = v["customer"]["id"].as_str().context("customer")?.to_owned();
    let Some(c) = customers::resolve(state, Some(&id), None) else {
        return Ok(());
    };
    let currency = v["currency"].as_str().context("currency")?.to_owned();
    let old = a
        .previous
        .replace(text(&total))
        .map(|s| decimal(&json!(s)))
        .transpose()?
        .unwrap_or_else(|| total.clone());
    let zero = Amount::default();
    let mut drop_at = None;
    let mut statuses = vec![];
    for t in array(&v["thresholds"]) {
        let n = decimal(&t["value"])?;
        statuses.push(json!({"threshold_value":t["value"],"in_alert":total<n}));
        // Strict downward edge. A single jump coalesces at the deepest drop.
        if old >= n && total < n && drop_at.as_ref().is_none_or(|x| &n < x) {
            drop_at = Some(n);
        }
    }
    let kind = v["type"].as_str().context("kind")?.to_owned();
    let fire = match kind.as_str() {
        "credit_balance_dropped" => drop_at.is_some(),
        "credit_balance_depleted" => old > zero && total == zero,
        "credit_balance_recovered" => old == zero && total > zero,
        _ => false,
    };
    if statuses.is_empty() {
        statuses.push(json!({"threshold_value":0,"in_alert":if kind=="credit_balance_recovered"{total>zero}else{total==zero}}));
    }
    v["balance_alert_status"] = json!(statuses);
    if fire && enabled && v["enabled"] == true {
        let mut properties =
            json!({"pricing_unit":unit(&currency),"alert_configuration":a.dump(false)});
        if let Some(t) = drop_at {
            properties["balance_threshold"] = json!(text(&t));
        }
        webhooks::publish(
            state,
            &id,
            &format!("customer.{kind}"),
            json!({"customer":c,"properties":properties}),
        )?;
    }
    Ok(())
}

pub(super) fn subscription(
    state: &mut State,
    sub: &Subscription,
    alerts: &mut [Alert],
    histories: &mut Histories,
    providers: &Providers,
    grace: u32,
) -> Result<()> {
    let now = state.now();
    let mut at = sub
        .end
        .and_then(|end| end.checked_sub_signed(TimeDelta::nanoseconds(1)))
        .map_or(now, |end| now.min(end));
    while let Some((lo, hi)) = sub.current_period(at)? {
        let (start, end) = sub.term(at, true)?;
        let w = (start.max(lo), end.min(hi));
        ensure!(w.0 <= at && at < w.1, "alert window");
        if now - w.1 >= TimeDelta::seconds(i64::from(grace)) {
            break;
        }
        for a in &mut *alerts {
            let instances = histories.get_mut(a.owner()?).context("alert history")?;
            if a.wire["enabled"] != true
                || instances.disabled.contains(&sub.id)
                || !a.applies(sub, at)
                || time(&a.wire["created_at"])? >= w.1
            {
                continue;
            }
            let kind = a.wire["type"].as_str().context("type")?.to_owned();
            if kind == "license_balance_threshold_reached" {
                continue;
            }
            let observations = rate(state, sub, w, &a.wire, providers)?;
            emit(state, sub, w, a, instances, &kind, observations)?;
        }
        licenses::evaluate(state, sub, at, alerts, histories, providers)?;
        if w.0 <= sub.start() {
            break;
        }
        at = w.0 - TimeDelta::nanoseconds(1);
    }
    Ok(())
}

type Groups = BTreeMap<Vec<String>, Amount>;
fn group(v: &Value, row: &Row) -> Option<Vec<String>> {
    array(&v["grouping_keys"])
        .iter()
        .map(|k| {
            let val = &row.event["properties"][k.as_str()?];
            match val {
                Value::String(s) => Some(s.clone()),
                Value::Bool(_) | Value::Number(_) => Some(val.to_string()),
                _ => None,
            }
        })
        .collect()
}
fn overlaps(p: &Interval, w: Window) -> bool {
    p.start < w.1 && p.end.is_none_or(|end| end > w.0)
}
fn rate(
    state: &State,
    sub: &Subscription,
    w: Window,
    v: &Value,
    providers: &Providers,
) -> Result<Groups> {
    let net = v["type"] == "cost_exceeded" && v["grouping_keys"].is_null();
    if net {
        let amount = crate::invoices::alert_total(state, sub, providers, w)?;
        return Ok(Groups::from([(vec![], amount)]));
    }
    let timeline = sub.usage(state.now())?;
    let mut rows = vec![];
    for event in events::for_stage(state, crate::runtime::Stage::Alert)? {
        if let Some(c) = events::customer(state, event) {
            let row = Row::new(event, c["id"].as_str().context("customer")?.into())?;
            if row.at >= w.0 && row.at < w.1 && row.at <= state.now() {
                rows.push(row);
            }
        }
    }
    let mut totals = Groups::new();
    if v["type"] == "usage_exceeded" {
        let id = v["metric"]["id"].as_str().context("metric")?;
        if let Some(qty) = metrics::metric_quantity(state, providers, &timeline, &rows, w, id)? {
            totals.insert(
                vec![],
                Amount::new(
                    qty.mantissa().into(),
                    num_bigint::BigInt::from(10).pow(qty.scale()),
                ),
            );
        }
        return Ok(totals);
    }

    // Spend and grouped cost sum each price before invoice discounts,
    // including the usage charges on a trial invoice.
    rows.sort_by_key(|r| r.at);
    for p in &timeline.prices {
        if !overlaps(p, w) {
            continue;
        }
        let price = &p.price;
        if price["currency"] != v["currency"]
            || !rating::matches_filters(price, &v["price_filters"])?
        {
            continue;
        }
        let id = price["billable_metric"]["id"].as_str().context("metric")?;
        let Some(metric) = metrics::definition(state, providers, id) else {
            continue;
        };
        let evaluator = rating::Usage::new(state, price, metric, &p.options)?;
        let mut groups: BTreeMap<Vec<String>, Vec<&Row>> = BTreeMap::new();
        for r in &rows {
            if timeline.eligible(&r.customer, r.at).any(|i| i.id == p.id)
                && evaluator.matches(r)?
                && let Some(key) = group(v, r)
            {
                groups.entry(key).or_default().push(r);
            }
        }
        for (key, reports) in groups {
            let (_, amount) = evaluator.aggregate(price, &reports)?;
            *totals.entry(key).or_default() += amount;
        }
    }
    Ok(totals)
}

fn thresholds(v: &Value, key: &[String]) -> Value {
    let keys = array(&v["grouping_keys"]);
    for o in array(&v["threshold_overrides"]) {
        let selected = o["group_keys"].as_array().map_or(keys, Vec::as_slice);
        if selected
            .iter()
            .zip(array(&o["group_values"]))
            .all(|(k, val)| {
                keys.iter()
                    .position(|x| x == k)
                    .is_some_and(|i| key[i] == *val)
            })
        {
            return o["thresholds"].clone();
        }
    }
    v["thresholds"].clone()
}

fn emit(
    state: &mut State,
    sub: &Subscription,
    w: Window,
    a: &mut Alert,
    instances: &mut Instances,
    kind: &str,
    observations: Groups,
) -> Result<()> {
    let grouped = !a.wire["grouping_keys"].is_null();
    if grouped && observations.len() > 1000 {
        if a.wire["plan"].is_null() {
            a.wire["enabled"] = json!(false);
        } else {
            instances.disabled.insert(sub.id.clone());
        }
        return subscription_event(
            state,
            sub,
            "alert_disabled",
            json!({"alert_configuration":a.dump(true),
            "reason":"system_cardinality_limit","cardinality":observations.len(),"cardinality_limit":1000}),
        );
    }
    let mut properties =
        json!({"alert_configuration":a.dump(false),"timeframe_start":w.0,"timeframe_end":w.1});
    let mut groups = vec![];
    for (key, n) in observations {
        let limits = thresholds(&a.wire, &key);
        let Some(t) = instances.cross(sub, w, &key, &n, &limits)? else {
            continue;
        };
        if grouped {
            groups.push(
                json!({"group_values":key,"amount_threshold":text(&t),"evaluated_amount":text(&n)}),
            );
        } else {
            if kind == "usage_exceeded" {
                properties["billable_metric_id"] = a.wire["metric"]["id"].clone();
                properties["quantity_threshold"] = serde_json::from_str(&text(&t))?;
                properties["evaluated_quantity"] = serde_json::from_str(&text(&n))?;
            } else {
                properties["amount_threshold"] = json!(text(&t));
                properties["evaluated_amount"] = json!(text(&n));
            }
            return subscription_event(state, sub, kind, properties);
        }
    }
    if !groups.is_empty() {
        properties["groups"] = json!(groups);
        properties["grouping_keys"] = a.wire["grouping_keys"].clone();
        subscription_event(state, sub, "grouped_cost_exceeded", properties)?;
    }
    Ok(())
}
