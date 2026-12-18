use super::*;
use crate::{
    licenses::{period, through},
    subscriptions::Calendar,
};

pub(super) fn pool<'a>(
    state: &'a State,
    sub: &Subscription,
    kind: &str,
    currency: &str,
    at: Instant,
) -> Option<&'a Value> {
    let p = sub
        .intervals
        .iter()
        .find(|p| p.contains(at) && p.fixed() && p.price["license_type"]["id"] == kind)?;
    let id = p.price["id"].as_str()?;
    array(&state.resources.get("catalog")?["prices"][id]["allocation"])
        .iter()
        .find(|a| a["currency"] == currency)
}

pub(super) fn evaluate(
    state: &mut State,
    sub: &Subscription,
    at: Instant,
    alerts: &[Alert],
    histories: &mut Histories,
    providers: &Providers,
) -> Result<()> {
    let mut resets = BTreeMap::<Window, Vec<Value>>::new();
    for a in alerts.iter().filter(|a| {
        a.wire["type"] == "license_balance_threshold_reached"
            && a.wire["enabled"] == true
            && a.wire["subscription"]["id"] == sub.id
    }) {
        let kind = a.wire["license_type"]["id"]
            .as_str()
            .context("license type")?
            .to_owned();
        let currency = a.wire["currency"].as_str().context("unit")?.to_owned();
        let Some(pool) = pool(state, sub, &kind, &currency, at) else {
            continue;
        };
        let fee = sub
            .intervals
            .iter()
            .find(|p| p.fixed() && p.contains(at) && p.price["license_type"]["id"] == kind)
            .context("fee")?;
        let w = period(&Calendar::new(&sub.zone)?, fee, at)?;
        let created = time(&a.wire["created_at"])?;
        if created >= w.1 {
            continue;
        }
        let granted = decimal(&pool["amount"])?;
        if granted == Amount::default() {
            continue;
        }
        let instances = histories.get_mut(a.owner()?).context("alert history")?;
        if created < w.0 && w.1 > state.now() && instances.reached.insert(format!("reset:{}", w.0))
        {
            resets.entry(w).or_default().push(json!({"license_type_id":kind,"pricing_unit_id":currency,"allocation_amount":text(&granted)}));
        }
        let mut totals = BTreeMap::<String, Amount>::new();
        let definitions = providers
            .get("metrics")
            .map_or(&Value::Null, |m| &m["definitions"]);
        let end = state
            .now()
            .checked_add_signed(chrono::TimeDelta::nanoseconds(1))
            .context("clock")?
            .min(w.1);
        for c in through(state, sub, definitions, end, crate::runtime::Stage::Alert)? {
            if c.period_start == w.0
                && c.eligible
                && let Some(id) = c.license_id
                && sub.intervals.iter().any(|p| {
                    p.id == c.interval_id
                        && p.price["currency"] == currency
                        && p.price["license_type"]["id"] == kind
                })
            {
                *totals.entry(id).or_default() += c.covered;
            }
        }
        let mut fired = vec![];
        let limits = a.wire["thresholds"].clone();
        if let Some(seats) = state
            .resources
            .get(&format!("licenses.subscription.{}", sub.id))
        {
            for seat in array(seats) {
                let Some(consumed) = seat["id"].as_str().and_then(|id| totals.get(id)) else {
                    continue;
                };
                let percentage = consumed * Amount::from_integer(100.into()) / &granted;
                let identity = [seat["id"].as_str().context("seat")?.to_owned()];
                if let Some(n) = instances.cross(sub, w, &identity, &percentage, &limits)? {
                    fired.push(json!({"license_type_id":kind,"external_license_id":seat["external"],"threshold_percentage":text(&n)}));
                }
            }
        }
        if !fired.is_empty() {
            subscription_event(
                state,
                sub,
                "license_balance_threshold_reached",
                json!({"alert_configuration":a.dump(false),"timeframe_start":w.0,"timeframe_end":w.1,"licenses":fired}),
            )?;
        }
    }
    for (w, resets) in resets {
        subscription_event(
            state,
            sub,
            "license_allocation_reset",
            json!({"timeframe_start":w.0,"timeframe_end":w.1,"reset_allocations":resets}),
        )?;
    }
    Ok(())
}
