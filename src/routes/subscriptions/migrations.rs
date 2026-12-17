use super::*;
use chrono::TimeDelta;
use migration::MIGRATION;
use orb_twin::runtime::JobKind;

fn create(input: &Input, state: &mut State, book: &Catalog, body: &Value) -> Result<Reply> {
    if !body["included_subscription_ids"].is_null() && !body["excluded_subscription_ids"].is_null()
    {
        return Err(Invalid("included_subscription_ids"));
    }
    let now = state.now();
    let effective = match (
        body["effective_time"].as_str(),
        body["effective_date"].is_null(),
    ) {
        (Some("requested_date"), false) => body["effective_date"].clone(),
        (Some("immediately"), true) => json!(now),
        (Some("requested_date"), true) | (_, false) => return Err(Invalid("effective_date")),
        _ => body["effective_time"].clone(),
    };
    // Pin canonical versions before selecting candidates or storing the job.
    let mut body = body.clone();
    let target = whole_number(&body["target_plan_version_number"])
        .map_err(|_| Invalid("target_plan_version_number"))?;
    body["target_plan_version_number"] = json!(target);
    if let Some(versions) = body
        .get_mut("plan_version_numbers")
        .and_then(Value::as_array_mut)
    {
        for version in versions {
            *version = json!(whole_number(version).map_err(|_| Invalid("plan_version_numbers"))?);
        }
    }
    let mut request = json!({"plan_id":body["plan_id"], "external_plan_id":body["external_plan_id"],
        "plan_version_number":target});
    let (plan, _) = book.subscription_plan(&request)?;
    let id = state.allocate("migration")?;
    let info = json!({"id":id,"plan_id":plan["id"],"target_plan_version_number":plan["version"],
        "effective_time":effective,"status":"not_started","started_at":null,"ended_at":null});
    let billing = &input.providers.get("subscriptions").unwrap_or(&Value::Null)["billing"];
    let mut job =
        json!({"info":info,"body":body,"created_at":now,"plan":plan,"rows":[],"billing":billing});
    let due = if body["skip_grace_period"] == true {
        now
    } else {
        now.checked_add_signed(TimeDelta::minutes(5))
            .ok_or(Invalid("effective_time"))?
    };
    // Pin the adjacent delta even when the subscription has another
    // independently scheduled version change.
    if let Some(version) = plan["version"].as_u64().filter(|v| *v > 1) {
        request["plan_version_number"] = json!(version - 1);
        job["previous"] = book.subscription_plan(&request)?.0;
    }
    migration::prepare(state, &mut job).map_err(|_| Invalid("effective_time"))?;
    orb_twin::alerts::producers::migration(state, &job, "scheduled")?;
    state.resources.insert(format!("{MIGRATION}{id}"), job);
    state.schedule(due, -10, &id, None, JobKind::Migration)?;
    Ok(http::json(201, info))
}

pub(super) fn handle(
    input: &Input,
    state: &mut State,
    book: &Catalog,
    body: &Value,
) -> Result<Reply> {
    if input.operation == "create-migration" {
        return create(input, state, book, body);
    }
    let plan = input
        .params
        .get("plan_id")
        .map(String::as_str)
        .or_else(|| input.param("plan_id"));
    let alias = input.param("external_plan_id");
    let filter = if plan.is_some() || alias.is_some() {
        let (p, _) = book
            .subscription_plan(&json!({"plan_id":plan,"external_plan_id":alias}))
            .map_err(|_| {
                if input.params.contains_key("plan_id") {
                    Missing
                } else {
                    Invalid("plan_id")
                }
            })?;
        Some(p["id"].clone())
    } else {
        None
    };
    if matches!(input.operation, "list-all-migrations" | "list-migrations") {
        let mut rows = vec![];
        for (k, v) in &state.resources {
            if k.starts_with(MIGRATION)
                && filter.as_ref().is_none_or(|id| *id == v["info"]["plan_id"])
            {
                let mut row = v["info"].clone();
                row["created_at"] = v["created_at"].clone();
                rows.push(row);
            }
        }
        return page(input, rows, &["created_at"]);
    }
    let key = format!("{MIGRATION}{}", input.params["migration_id"]);
    let mut job = state
        .resources
        .get(&key)
        .filter(|v| filter.as_ref().is_none_or(|id| v["info"]["plan_id"] == *id))
        .ok_or(Missing)?
        .clone();
    if input.operation == "list-migration-subscriptions" {
        let mut rows = vec![];
        for r in array(&job["rows"]) {
            let mut row = r.clone();
            if row["status"] == "scheduled" {
                let sub = load(state, required(r, "subscription_id")?)?;
                let version = sub.as_ref().and_then(|s| {
                    s.assignments
                        .iter()
                        .flat_map(|a| &a.versions)
                        .find(|v| job["info"]["id"] == v.migration)
                });
                if let Some(v) = version {
                    if v.at <= state.now() {
                        row["status"] = json!("completed")
                    }
                } else {
                    row["status"] = json!("skipped");
                    row["effective_date"] = Value::Null;
                }
            }
            if ["subscription_id", "status"].iter().all(|k| {
                input
                    .query
                    .get(&format!("{k}[]"))
                    .is_none_or(|values| values.iter().any(|v| row[*k] == *v))
            }) {
                rows.push(row)
            }
        }
        return page(input, rows, &["id", "created_at"]);
    }
    if input.method == Method::POST {
        if !matches!(
            job["info"]["status"].as_str(),
            Some("not_started" | "in_progress")
        ) {
            return Err(Invalid("status"));
        }
        state.cancel_terms_jobs(&input.params["migration_id"]);
        job["info"]["status"] = json!("canceled");
        job["info"]["ended_at"] = json!(state.now());
        job["rows"]
            .as_array_mut()
            .unwrap()
            .retain(|r| r["status"] != "scheduling");
        orb_twin::alerts::producers::migration(state, &job, "canceled")?;
        state.resources.insert(key, job.clone());
    }
    Ok(http::json(200, job["info"].take()))
}
