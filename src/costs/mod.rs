//! Read a single SQLite snapshot. Calendar, attribution, rating and ledger
//! projections share definitions. No billing input is written by these reads.
mod cache;
mod daily;
mod grouped;
use crate::{
    customers, events,
    http::{self, Input, Reply, Routes},
    metrics::{self, query::Row},
    rating::{self, Amount, Usage, display},
    runtime::{Instant, State},
    subscriptions::{self, Calendar, Cycle, Interval, Subscription},
};
use anyhow::{Context, Result, ensure};
pub(crate) use cache::Cache;
pub(crate) use grouped::preview_contract;
use hyper::Method;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) const GROUPED: &str = "/subscriptions/{subscription_id}/grouped_costs";
type Window = (Instant, Instant);

pub fn register(routes: &mut Routes) -> Result<()> {
    for path in [
        "/subscriptions/{subscription_id}/costs",
        "/customers/{customer_id}/costs",
        "/customers/external_customer_id/{external_customer_id}/costs",
    ] {
        routes.add(Method::GET, path, handle)?;
    }
    routes.add(Method::POST, GROUPED, grouped::handle)
}

fn instant(text: &str) -> Result<Instant> {
    let at = text.parse::<Instant>()?;
    ensure!(at.timestamp_subsec_nanos() < 1_000_000_000);
    if let Some((_, tail)) = text.split_once('.') {
        ensure!(
            tail.bytes()
                .take_while(u8::is_ascii_digit)
                .skip(9)
                .all(|b| b == b'0')
        );
    }
    Ok(at)
}

fn period(sub: &Subscription, cal: &Calendar, at: Instant) -> Result<Window> {
    let a = &sub.assignments[sub.index(at)];
    if let Some(end) = a.trial_end.filter(|t| at < *t) {
        return Ok((a.start, end));
    }
    // The renewal term supplies assignment and phase cutoffs. Costs reset
    // at every regular invoice boundary, even inside that longer term.
    // Intersect both ends so a tie at renewal is independent of price order.
    let (mut start, mut end) = sub.current_period(at)?.context("active period")?;
    for p in sub
        .intervals
        .iter()
        .filter(|p| p.contains(at) && !p.price.is_null() && p.price["cadence"] != "one_time")
    {
        for config in [
            "billing_cycle_configuration",
            "invoicing_cycle_configuration",
        ] {
            if !p.price[config].is_null() {
                let (lo, hi) = cal.period(p.anchor, Cycle::from_config(&p.price[config])?, at)?;
                start = start.max(lo);
                end = end.min(hi);
            }
        }
    }
    Ok((start, end))
}

fn cycle(cal: &Calendar, p: &Interval, at: Instant, period: Window) -> Result<Window> {
    if p.trial || p.price["cadence"] == "one_time" {
        return Ok(period);
    }
    cal.period(
        p.anchor,
        Cycle::from_config(&p.price["billing_cycle_configuration"])?,
        at,
    )
}

fn selected(p: &Interval, currency: &str) -> bool {
    p.price["currency"]
        .as_str()
        .is_some_and(|unit| unit.eq_ignore_ascii_case(currency))
}

fn reports<'a>(state: &'a State, subs: &[Subscription]) -> Result<Vec<Row<'a>>> {
    let mut ids = BTreeSet::new();
    for sub in subs {
        ids.insert(sub.customer["id"].as_str().context("customer")?);
        for p in &sub.intervals {
            for id in p.options["usage_customer_ids"]
                .as_array()
                .into_iter()
                .flatten()
            {
                ids.insert(id.as_str().context("usage customer")?);
            }
        }
    }
    let mut rows = vec![];
    // Resolving a customer projects its hierarchy and gateway settings.
    // Reuse the ID only within this snapshot so an alias change on the next
    // request still changes attribution (and the cost cache revision).
    let mut resolved = BTreeMap::new();
    for event in events::for_stage(state, crate::runtime::Stage::Rating)? {
        let key = (
            event["customer_id"].as_str(),
            event["external_customer_id"].as_str(),
        );
        let owner = resolved.entry(key).or_insert_with(|| {
            let customer = events::customer(state, event)?;
            ids.get(customer["id"].as_str()?).copied()
        });
        if let Some(id) = *owner {
            rows.push(Row::new(event, id.to_owned())?);
        }
    }
    rows.sort_by_key(|r| r.at);
    Ok(rows)
}

fn usage<'a>(state: &'a State, input: &Input, p: &'a Interval) -> Result<Usage<'a>> {
    let id = p.price["billable_metric"]["id"]
        .as_str()
        .context("metric")?;
    let metric = metrics::lookup(input, state, id).context("metric definition")?;
    Usage::new(state, &p.price, metric, &p.options)
}

fn attributed(sub: &Subscription, p: &Interval, row: &Row) -> bool {
    p.options["usage_customer_ids"].as_array().map_or_else(
        || sub.customer["id"] == row.customer,
        |ids| ids.iter().any(|id| *id == row.customer),
    )
}

fn handle(input: &Input, state: &mut State) -> Result<Reply> {
    let missing = || http::problem(404, "resource-not-found", "Cost resource not found");
    let (owner, subs) = if let Some(id) = input.params.get("subscription_id") {
        let Some(sub) = subscriptions::load(state, id)? else {
            return Ok(missing());
        };
        (sub.customer.clone(), vec![sub])
    } else {
        let Some(customer) = customers::resolve(
            state,
            input.params.get("customer_id").map(String::as_str),
            input.params.get("external_customer_id").map(String::as_str),
        ) else {
            return Ok(missing());
        };
        let subs = state
            .resources
            .iter()
            .filter(|(k, v)| {
                k.starts_with(subscriptions::PREFIX)
                    && v["customer"]["id"] == customer["id"]
                    && v.get("assignments").is_some()
            })
            .map(|(_, v)| Subscription::from_record(v))
            .collect::<Result<Vec<_>>>()?;
        (customer, subs)
    };
    Ok(match read(input, state, &owner, &subs) {
        Ok(reply) => reply,
        Err(_) => http::validation("cost parameters or unsupported rating rule"),
    })
}

fn ranges(input: &Input, now: Instant, subs: &[Subscription]) -> Result<Vec<(usize, Window)>> {
    let mut result = vec![];
    match (input.param("timeframe_start"), input.param("timeframe_end")) {
        (Some(a), Some(b)) => {
            let (lo, hi) = (instant(a)?, instant(b)?);
            ensure!(lo < hi);
            for (i, s) in subs.iter().enumerate() {
                let start = lo.max(s.start());
                let end = hi.min(s.end.unwrap_or(hi));
                if start < end {
                    result.push((i, (start, end)));
                }
            }
        }
        (None, None) => {
            for (i, s) in subs.iter().enumerate().filter(|(_, s)| s.active(now)) {
                ensure!(
                    s.end.is_some() || input.params.contains_key("subscription_id"),
                    "bounds required"
                );
                result.push((i, period(s, &Calendar::new(&s.zone)?, now)?));
            }
            if result.is_empty()
                && let Some((end, i)) = subs
                    .iter()
                    .enumerate()
                    .filter_map(|(i, s)| Some((s.end?, i)))
                    .filter(|(end, i)| *end <= now && *end > subs[*i].start())
                    .max()
            {
                let at = end
                    .checked_sub_signed(chrono::TimeDelta::nanoseconds(1))
                    .context("end")?;
                let sub = &subs[i];
                if sub.active(at) {
                    result.push((i, period(sub, &Calendar::new(&sub.zone)?, at)?));
                }
            }
        }
        _ => anyhow::bail!("both bounds required"),
    }
    Ok(result)
}

#[derive(Clone, Copy)]
struct Options {
    minify: bool,
    nonzero: bool,
    periodic: bool,
}

fn read(input: &Input, state: &State, owner: &Value, subs: &[Subscription]) -> Result<Reply> {
    let enabled = |name| {
        input.flags.get(name) == Some(&true)
            || input
                .headers
                .get_all("orb-enable")
                .iter()
                .filter_map(|v| v.to_str().ok())
                .flat_map(|v| v.split(','))
                .any(|v| v == name)
    };
    let options = Options {
        minify: enabled("minified_costs"),
        nonzero: enabled("nonzero_price_costs"),
        periodic: input.param("view_mode") == Some("periodic"),
    };
    let windows = ranges(input, state.now(), subs)?;
    let currency = input
        .param("currency")
        .or_else(|| owner["currency"].as_str())
        .or_else(|| subs.first().map(|s| s.currency.as_str()))
        .unwrap_or("USD");
    ensure!(!currency.trim().is_empty());
    let rows = reports(state, subs)?;
    let snapshot = Snapshot {
        state,
        input,
        subs,
        rows,
        currency,
    };
    let (body, timestamp) = snapshot.cached(owner, &windows, options)?;
    let mut reply = http::json(200, body);
    if let Some(at) = timestamp {
        reply = reply.header("orb-cache-updated-at", &at.to_rfc3339());
    }
    let change = match (options.minify, options.nonzero) {
        (false, false) => "name=minified_costs,name=nonzero_price_costs",
        (false, true) => "name=minified_costs",
        (true, false) => "name=nonzero_price_costs",
        (true, true) => return Ok(reply),
    };
    Ok(reply.header("orb-change", change))
}

struct Snapshot<'a> {
    state: &'a State,
    input: &'a Input<'a>,
    subs: &'a [Subscription],
    rows: Vec<Row<'a>>,
    currency: &'a str,
}
