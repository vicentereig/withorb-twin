//! SQLite scope-local configuration and crossing history. Management and the
//! scheduled evaluator share one representation and one transactional publisher.
mod evaluate;
mod licenses;
mod management;
pub mod producers;
use crate::{
    customers,
    rating::{self, Amount, decimal},
    runtime::{Instant, State},
    subscriptions::{self, Subscription},
    webhooks,
};
use anyhow::{Context, Result, ensure};
pub use management::register;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

const PREFIX: &str = "alerts.config.";
type Providers = BTreeMap<String, Value>;
type Histories = BTreeMap<String, Instances>;
type Window = (Instant, Instant);

fn array(v: &Value) -> &[Value] {
    v.as_array().map_or(&[], Vec::as_slice)
}
fn time(v: &Value) -> Result<Instant> {
    Ok(v.as_str().context("timestamp")?.parse()?)
}
fn text(n: &Amount) -> String {
    rating::display(n)
        .trim_end_matches('0')
        .trim_end_matches('.')
        .to_owned()
}
fn unit(name: &str) -> Value {
    json!({"id":name,"name":name,"symbol":null,"display_name":null})
}
fn customer(state: &State, sub: &Subscription) -> Option<Value> {
    customers::resolve(state, sub.customer["id"].as_str(), None)
}
fn all(state: &State) -> Result<Vec<Alert>> {
    state
        .resources
        .iter()
        .filter(|(k, v)| k.starts_with(PREFIX) && v["deleted_at"].is_null())
        .map(|(_, v)| Ok(serde_json::from_value(v.clone())?))
        .collect()
}

#[derive(Default, Serialize, Deserialize)]
struct Instances {
    disabled: BTreeSet<String>,
    reached: BTreeSet<String>,
}

#[derive(Default, Serialize, Deserialize)]
struct Alert {
    wire: Value,
    // Copies have independent management IDs and thresholds. Only the original
    // owns the subscription exclusions and period crossings for the series.
    #[serde(skip_serializing_if = "Option::is_none")]
    origin: Option<String>,
    #[serde(flatten)]
    instances: Instances,
    #[serde(default)]
    inherited: BTreeMap<String, Instant>,
    previous: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    observed: Option<String>,
    deleted_at: Option<Instant>,
}

/// Called once in the catalog publication transaction, never on a draft save
/// or default change. Each candidate price retains its ID and phase.
pub fn publish_version(
    state: &mut State,
    plan: &Value,
    base: usize,
    retained: &[&Value],
) -> Result<()> {
    let version = base.to_string();
    for source in all(state)? {
        let v = &source.wire;
        if v["plan"]["id"] != plan["id"]
            || v["plan"]["plan_version"] != version
            || !source.price_scoped()
        {
            continue;
        }
        for price in retained {
            if price["price_type"] != "usage_price"
                || price["currency"] != v["currency"]
                || !rating::matches_filters(price, &v["price_filters"])?
            {
                continue;
            }
            let mut wire = v.clone();
            wire["id"] = json!(state.allocate("alert")?);
            wire["created_at"] = json!(state.now());
            wire["plan"] = plan_reference(plan, base + 1);
            Alert {
                wire,
                origin: Some(source.owner()?.to_owned()),
                ..Default::default()
            }
            .save(state)?;
            break;
        }
    }
    Ok(())
}

fn plan_reference(info: &Value, version: impl ToString) -> Value {
    json!({"id":info["id"],"name":info["name"],"external_plan_id":info["external_plan_id"],"plan_version":version.to_string()})
}

impl Alert {
    fn owner(&self) -> Result<&str> {
        self.origin
            .as_deref()
            .or_else(|| self.wire["id"].as_str())
            .context("configuration")
    }
    fn price_scoped(&self) -> bool {
        !self.wire["plan"].is_null() && !array(&self.wire["price_filters"]).is_empty()
    }
    fn matches_version(&self, sub: &Subscription, at: Instant) -> bool {
        let target = &self.wire["plan"];
        let plan = sub.assignments[sub.index(at)].plan_at(at);
        plan["id"] == target["id"]
            && target["plan_version"]
                .as_str()
                .and_then(|v| v.parse::<u64>().ok())
                .is_some_and(|v| plan["version"] == v)
    }
    fn save(&self, state: &mut State) -> Result<()> {
        let id = self.wire["id"].as_str().context("configuration")?;
        state
            .resources
            .insert(format!("{PREFIX}{id}"), serde_json::to_value(self)?);
        Ok(())
    }
    fn view(&self, disabled: bool) -> Value {
        let mut v = self.wire.clone();
        if disabled {
            v["enabled"] = json!(false);
        }
        v
    }
    fn applies(&self, sub: &Subscription, at: Instant) -> bool {
        let v = &self.wire;
        let metric = &v["metric"]["id"];
        if !metric.is_null()
            && !sub.intervals.iter().any(|p| {
                p.contains(at.max(sub.start())) && p.price["billable_metric"]["id"] == *metric
            })
        {
            return false;
        }
        if v["subscription"]["id"] == sub.id {
            return true;
        }
        // Use the effective version for this window, including the closed
        // invoice during grace. Scheduling a migration alone changes nothing.
        if self.price_scoped() {
            return self.matches_version(sub, at.max(sub.start()));
        }
        self.inherited
            .get(&sub.id)
            .is_some_and(|start| *start <= at.max(sub.start()))
    }
    // A migration can replace the visible version at exactly the instant of
    // creation. Remember the first committed match, including disabled rules.
    fn inherit(&mut self, sub: &Subscription, now: Instant) {
        if self.wire["plan"].is_null()
            || self.price_scoped()
            || self.inherited.contains_key(&sub.id)
        {
            return;
        }
        let at = now.max(sub.start());
        if self.matches_version(sub, at) {
            self.inherited.insert(sub.id.clone(), at);
        }
    }
    fn dump(&self, disabled: bool) -> Value {
        fn strings(v: &mut Value, key: &str) {
            for item in v.as_array_mut().into_iter().flatten() {
                item[key] = json!(item[key].to_string());
            }
        }
        let mut v = self.view(disabled);
        strings(&mut v["thresholds"], "value");
        strings(&mut v["balance_alert_status"], "threshold_value");
        for o in v["threshold_overrides"]
            .as_array_mut()
            .into_iter()
            .flatten()
        {
            strings(&mut o["thresholds"], "value");
        }
        v
    }
}

impl Instances {
    fn cross(
        &mut self,
        sub: &Subscription,
        window: Window,
        group: &[String],
        amount: &Amount,
        thresholds: &Value,
    ) -> Result<Option<Amount>> {
        let mut highest = None;
        for t in array(thresholds) {
            let limit = decimal(&t["value"])?;
            if &limit <= amount
                && self.reached.insert(serde_json::to_string(&(
                    &sub.id,
                    window.0,
                    group,
                    text(&limit),
                ))?)
            {
                highest = Some(
                    highest.map_or_else(|| limit.clone(), |old: Amount| old.max(limit.clone())),
                );
            }
        }
        Ok(highest)
    }
}

fn subscription_event(
    state: &mut State,
    sub: &Subscription,
    kind: &str,
    properties: Value,
) -> Result<()> {
    let simple = matches!(
        kind,
        "alert_disabled"
            | "grouped_cost_exceeded"
            | "invoicing_threshold_exceeded"
            | "license_balance_threshold_reached"
            | "license_allocation_reset"
    );
    let mut resource = sub.render(customer(state, sub).context("payer")?, state.now(), simple)?;
    if simple {
        resource.as_object_mut().unwrap().retain(|k, _| {
            matches!(
                k.as_str(),
                "id" | "status" | "start_date" | "end_date" | "customer" | "plan"
            )
        });
    }
    webhooks::publish(
        state,
        &sub.id,
        &format!("subscription.{kind}"),
        json!({"subscription":resource,"properties":properties}),
    )?;
    Ok(())
}

/// Call after ledger and invoice reconciliation on writes and clock wakes.
/// This pass never requests a purchase, line mutation or invoice issuance.
pub fn reconcile(
    state: &mut State,
    providers: &Providers,
    grace: &BTreeMap<String, u32>,
) -> Result<()> {
    if state.is_queued() {
        return state.observe_alerts(None);
    }
    evaluate_all(state, providers, grace, None)
}

/// Record each committed edge, including a recovery while evaluation is
/// paused. Never derive the starting balance from a later ledger snapshot.
pub(crate) fn observe(state: &mut State) -> Result<serde_json::Map<String, Value>> {
    let mut changes = serde_json::Map::new();
    let mut subscription = false;
    for mut a in all(state)? {
        if a.wire["customer"].is_null() {
            subscription = true;
            continue;
        }
        let next = text(&evaluate::total(state, &a)?);
        let prior = a.observed.as_ref().or(a.previous.as_ref()).unwrap_or(&next);
        if prior != &next {
            changes.insert(
                a.owner()?.to_owned(),
                json!({"from":prior, "to":next, "enabled":a.wire["enabled"]}),
            );
            a.observed = Some(next);
            a.save(state)?;
        }
    }
    if subscription {
        changes.insert("subscriptions".into(), Value::Bool(true));
    }
    Ok(changes)
}

pub(crate) fn evaluate_observed(
    state: &mut State,
    runtime: &crate::runtime::Runtime,
    changes: &Value,
) -> Result<()> {
    evaluate_all(
        state,
        runtime.providers(),
        runtime.grace_seconds(),
        Some(changes),
    )
}

fn evaluate_all(
    state: &mut State,
    providers: &Providers,
    grace: &BTreeMap<String, u32>,
    changes: Option<&Value>,
) -> Result<()> {
    let mut alerts = all(state)?;
    if alerts.is_empty() {
        return Ok(());
    }
    let mut histories = Histories::new();
    for a in &mut alerts {
        if a.origin.is_none() {
            histories.insert(a.owner()?.to_owned(), std::mem::take(&mut a.instances));
        }
        if !a.wire["customer"].is_null() {
            if let Some(changes) = changes {
                if let Some(change) = changes.get(a.owner()?) {
                    a.previous = Some(change["from"].as_str().context("prior balance")?.into());
                    evaluate::apply(state, a, decimal(&change["to"])?, change["enabled"] == true)?;
                }
            } else {
                evaluate::balance(state, a)?;
            }
        }
    }
    let ids: Vec<_> = state
        .resources
        .keys()
        .filter_map(|k| k.strip_prefix(subscriptions::PREFIX).map(str::to_owned))
        .collect();
    for sid in ids {
        let Some(sub) = subscriptions::load(state, &sid)? else {
            continue;
        };
        for a in &mut alerts {
            a.inherit(&sub, state.now());
        }
        evaluate::subscription(
            state,
            &sub,
            &mut alerts,
            &mut histories,
            providers,
            grace.get("reports").copied().unwrap_or(43200),
        )?;
    }
    for mut a in alerts {
        if a.origin.is_none() {
            a.instances = histories.remove(a.owner()?).context("alert history")?;
        }
        a.save(state)?;
    }
    Ok(())
}

/// Private synthetic fixture. The public create enums intentionally exclude
/// license thresholds. Percentages are measured as allocation consumed.
pub(crate) fn seed_license(
    state: &mut State,
    sid: &str,
    kind: &str,
    currency: &str,
    percentages: &[u8],
) -> Result<String> {
    let sub = subscriptions::load(state, sid)?.context("subscription")?;
    ensure!(licenses::pool(state, &sub, kind, currency, state.now()).is_some());
    ensure!(
        !percentages.is_empty()
            && percentages.iter().all(|n| (1..=100).contains(n))
            && percentages.iter().collect::<BTreeSet<_>>().len() == percentages.len()
    );
    ensure!(
        !all(state)?
            .iter()
            .any(|a| a.wire["subscription"]["id"] == sid
                && a.wire["license_type"]["id"] == kind
                && a.wire["currency"] == currency)
    );
    let id = state.allocate("alert")?;
    let thresholds: Vec<_> = percentages.iter().map(|n| json!({"value":n})).collect();
    let wire = json!({"id":id,"created_at":state.now(),"type":"license_balance_threshold_reached","enabled":true,
        "currency":currency,"metric":null,"customer":null,"plan":null,"subscription":{"id":sid},"license_type":{"id":kind},"thresholds":thresholds});
    Alert {
        wire,
        ..Default::default()
    }
    .save(state)?;
    Ok(id)
}
