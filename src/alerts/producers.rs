//! Integration points for committed facts. No billing operations are invoked.
use super::*;

/// Call from the threshold decision with the actual increment (including
/// any closing credits), once per evaluated candidate, even if suppressed.
pub fn invoicing_threshold(
    state: &mut State,
    sub: &Subscription,
    invoice_id: &str,
    threshold: &Amount,
    evaluated: &Amount,
    created: bool,
) -> Result<()> {
    ensure!(*threshold > Amount::default() && evaluated >= threshold);
    if !created {
        // Rechecking a capped candidate on unrelated writes is not a new crossing.
        let key = format!("alerts.capped.{}", sub.id);
        let stamp = json!([invoice_id, text(threshold), text(evaluated)]);
        if state.resources.insert(key, stamp.clone()).as_ref() == Some(&stamp) {
            return Ok(());
        }
    }
    subscription_event(
        state,
        sub,
        "invoicing_threshold_exceeded",
        json!({
            "invoice_id":invoice_id,"invoicing_threshold":text(threshold),"evaluated_amount":text(evaluated),"threshold_invoice_created":created
        }),
    )
}

pub fn edited(
    state: &mut State,
    resource: &str,
    before: &Value,
    after: &Value,
    keys: &[&str],
) -> Result<()> {
    let mut previous = json!({});
    for &k in keys {
        if before[k] != after[k] {
            previous[k] = before[k].clone();
        }
    }
    if previous != json!({}) {
        webhooks::publish(
            state,
            after["id"].as_str().context("resource id")?,
            &format!("{resource}.edited"),
            json!({resource:after,"properties":{"previous_attributes":previous}}),
        )?;
    }
    Ok(())
}

fn plan_ref(plan: &Value) -> Value {
    json!({"id":plan["id"],"external_plan_id":plan["external_plan_id"],"name":plan["name"],"billing_entity_id":plan["billing_entity_id"]})
}
pub fn plan(state: &mut State, plan: &Value, action: &str, properties: Value) -> Result<()> {
    webhooks::publish(
        state,
        plan["id"].as_str().context("plan")?,
        &format!("plan.{action}"),
        json!({"plan":plan_ref(plan),"properties":properties}),
    )?;
    Ok(())
}

pub fn migration(state: &mut State, job: &Value, action: &str) -> Result<()> {
    let m = &job["info"];
    let rows = array(&job["rows"]);
    let sources = array(&job["body"]["plan_version_numbers"]);
    let mut props = json!({
        "source_version":if sources.len()==1 {sources[0].clone()} else {Value::Null},
        "target_version":m["target_plan_version_number"],
        "num_subscriptions_to_update":if m["started_at"].is_null(){None}else{Some(rows.len())}
    });
    if matches!(action, "completed" | "canceled") {
        for (field, statuses) in [
            ("migrated", &["scheduled", "completed"][..]),
            ("failed", &["failed"][..]),
            ("skipped", &["skipped"][..]),
        ] {
            props[format!("num_subscriptions_{field}")] = json!(
                rows.iter()
                    .filter(|r| statuses.contains(&r["status"].as_str().unwrap_or("")))
                    .count()
            );
        }
    }
    webhooks::publish(
        state,
        m["id"].as_str().context("migration")?,
        &format!("plan.migration_{action}"),
        json!({"plan":plan_ref(&job["plan"]),"migration":m,"properties":props}),
    )?;
    Ok(())
}

/// Only live commits reach this function. Pending edits and discarded dry runs
/// never supply a future wake or a durable notification.
pub fn terms(state: &mut State, old: Option<&Subscription>, s: &Subscription) -> Result<()> {
    let now = state.now();
    if let Some(old) = old {
        let c = customer(state, s).context("customer")?;
        edited(
            state,
            "subscription",
            &old.render(c.clone(), now, false)?,
            &s.render(c, now, false)?,
            &[
                "metadata",
                "default_invoice_memo",
                "auto_collection",
                "auto_issuance",
                "net_terms",
                "invoicing_threshold",
            ],
        )?;
        if let Some(end) = old
            .end
            .filter(|t| *t > now && old.end != s.end && s.end.is_none())
        {
            subscription_event(
                state,
                s,
                "cancellation_unscheduled",
                json!({"original_cancellation_date":end}),
            )?;
        }
        for p in s.intervals.iter().filter(|p| p.fixed()) {
            let Some(prev) = old.intervals.iter().find(|q| q.id == p.id) else {
                continue;
            };
            for t in &p.transitions {
                let prior = subscriptions::fixture::quantity(prev, t.effective_date);
                if prior != t.quantity
                    && !prev
                        .transitions
                        .iter()
                        .any(|q| q.effective_date == t.effective_date && q.quantity == t.quantity)
                {
                    subscription_event(
                        state,
                        s,
                        "fixed_fee_quantity_updated",
                        json!({"price_id":p.price["id"],"effective_date":t.effective_date,"old_quantity":prior,"new_quantity":t.quantity}),
                    )?;
                }
            }
        }
        for (index, a) in s.assignments.iter().enumerate() {
            if index > 0 && a.start > now && !old.assignments.iter().any(|b| b.id == a.id) {
                subscription_event(
                    state,
                    s,
                    "plan_change_scheduled",
                    json!({"previous_plan_id":s.assignments[index-1].plan["id"],"new_plan_id":a.plan["id"],"change_date":a.start}),
                )?;
            }
            for v in a.versions.iter().filter(|v| {
                v.at > now
                    && !old
                        .assignments
                        .iter()
                        .flat_map(|b| &b.versions)
                        .any(|q| q.migration == v.migration)
            }) {
                let previous = old.assignments[old.index(v.at)].plan_at(v.at);
                subscription_event(
                    state,
                    s,
                    "plan_version_change_scheduled",
                    json!({"effective_date":v.at,"previous_plan_version_number":previous["version"],"new_plan_version_number":v.plan["version"]}),
                )?;
            }
        }
    } else {
        subscription_event(state, s, "created", json!({}))?;
    }
    if let Some(end) = s
        .end
        .filter(|t| *t > now && old.and_then(|b| b.end) != s.end)
    {
        subscription_event(
            state,
            s,
            "cancellation_scheduled",
            json!({"cancellation_date":end}),
        )?;
    }
    for a in &s.assignments {
        for at in [Some(a.start), a.trial_end]
            .into_iter()
            .flatten()
            .chain(a.versions.iter().map(|v| v.at))
        {
            state.wake_invoice(at)?;
        }
    }
    if let Some(end) = s.end {
        state.wake_invoice(end)?;
    }
    Ok(())
}

/// Compare effective facts at each virtual boundary, independently of when
/// the change was scheduled. The small cursor is part of the SQLite checkpoint.
pub(crate) fn lifecycle(state: &mut State, s: &Subscription) -> Result<()> {
    let now = state.now();
    let a = &s.assignments[s.index(now)];
    let plan = a.plan_at(now);
    let current = json!({"active":s.active(now),"ended":s.end.is_some_and(|t|t<=now),
        "trial":a.trial_end.is_some_and(|t|t>now),"plan":plan["id"],"version":plan["version"]});
    let key = format!("alerts.lifecycle.{}", s.id);
    let prior = state
        .resources
        .insert(key, current.clone())
        .unwrap_or_default();
    if current == prior {
        return Ok(());
    }
    if current["active"] == true && prior["active"] != true {
        subscription_event(state, s, "started", json!({}))?;
    }
    if prior["trial"] == true && current["trial"] == false && a.trial_end.is_some_and(|t| t <= now)
    {
        subscription_event(state, s, "trial_ended", json!({}))?;
    }
    if !prior.is_null() && current["ended"] == true && prior["ended"] != true {
        subscription_event(state, s, "ended", json!({}))?;
    }
    if !prior["plan"].is_null() && current["plan"] != prior["plan"] {
        subscription_event(
            state,
            s,
            "plan_changed",
            json!({"previous_plan_id":prior["plan"]}),
        )?;
    } else if !prior["version"].is_null() && current["version"] != prior["version"] {
        let at = a
            .versions
            .iter()
            .rev()
            .find(|v| v.at <= now)
            .map_or(now, |v| v.at);
        subscription_event(
            state,
            s,
            "plan_version_changed",
            json!({"previous_plan_version_number":prior["version"],"new_plan_version_number":current["version"],"effective_date":at}),
        )?;
    }
    Ok(())
}

pub(crate) fn invoice_date(state: &mut State, doc: &Value) -> Result<()> {
    let Some(i) = doc["id"].as_str() else {
        return Ok(());
    };
    let date = time(&doc["invoice_date"])?;
    if date > state.now() {
        return state.wake_invoice(date);
    }
    let key = format!("alerts.elapsed.{i}");
    if state.resources.get(&key) == Some(&doc["invoice_date"]) || doc["status"] == "void" {
        return Ok(());
    }
    let invoice = json!({"id":i,"invoice_number":doc["invoice_number"],"status":doc["status"],
        "customer":doc["customer"],"subscription":doc["subscription"]});
    webhooks::publish(
        state,
        i,
        "invoice.invoice_date_elapsed",
        json!({"invoice":invoice,"properties":{"invoice_date":date}}),
    )?;
    state.resources.insert(key, doc["invoice_date"].clone());
    Ok(())
}

pub(crate) fn unmatched(state: &mut State, reports: &[(String, &Value)]) -> Result<()> {
    let mut ids = BTreeSet::new();
    for (_, row) in reports {
        if let Some(alias) = row["external_customer_id"].as_str()
            && customers::resolve(state, None, Some(alias)).is_none()
        {
            ids.insert(alias);
            let mut event = (*row).clone();
            event["customer_id"] = Value::Null;
            webhooks::publish(
                state,
                "ingestion",
                "event.unmatched_event",
                json!({"properties":{"event":event}}),
            )?;
        }
    }
    if !ids.is_empty() {
        webhooks::publish(
            state,
            "ingestion",
            "ingestion.unmatched_customer_ids",
            json!({"properties":{"external_customer_ids":ids}}),
        )?;
    }
    Ok(())
}
