//! Synthetic opaque links only. No public resolution endpoint or hosted page.
use super::{
    Input, Method, ROW, Reply, Result, Routes, State, Value, constraint, json, lookup, missing,
    resolve, stored,
};
use crate::{fixture::sha256, runtime::Instant};
use chrono::TimeDelta;

const SESSIONS: &str = "portal.sessions.";

pub(super) fn register(routes: &mut Routes, path: &str) -> Result<()> {
    routes.add(Method::POST, &format!("{path}/portal_sessions"), create)?;
    routes.add(Method::POST, &format!("{path}/reset_portal_url"), reset)
}

fn link(identity: impl serde::Serialize) -> Value {
    let token = sha256(&serde_json::to_vec(&identity).unwrap());
    json!(format!("https://portal.invalid/{token}"))
}

fn mint(input: &Input, state: &mut State, id: &str, purpose: &str) -> Result<Value> {
    // Both POST routes honor the validated header. A preview rolls back the
    // sequence, so even the same owner can receive this allocation again.
    let preview = input
        .headers
        .get("dry-run")
        .is_some_and(|v| v.as_bytes().eq_ignore_ascii_case(b"true"));
    Ok(link((purpose, id, preview, state.allocate(purpose)?)))
}

pub(super) fn initialize(input: &Input, row: &mut Value) {
    if input.flags.get("portal_sessions_only") != Some(&true) {
        // Preserve identical customer create previews, while distinguishing
        // different customers that receive the same provisional ID.
        row["portal_url"] = link(("initial", &row["id"], &input.body));
    }
}

fn reset(input: &Input, state: &mut State) -> Result<Reply> {
    let Some(row) = lookup(input, state).filter(|r| r["deleted"] != true) else {
        return Ok(missing());
    };
    let id = row["id"].as_str().unwrap().to_owned();
    if input.flags.get("portal_sessions_only") == Some(&true) {
        return Ok(constraint("Permanent portal links disabled"));
    }
    let url = mint(input, state, &id, "permanent")?;
    state.resources.get_mut(&format!("{ROW}{id}")).unwrap()["portal_url"] = url;
    Ok(json(200, resolve(state, Some(&id), None).unwrap()))
}

fn active(row: &Value, now: Instant) -> bool {
    row["expires_at"]
        .as_str()
        .and_then(|at| at.parse::<Instant>().ok())
        .is_some_and(|end| now < end)
}

fn create(input: &Input, state: &mut State) -> Result<Reply> {
    let Some(row) = lookup(input, state).filter(|r| r["deleted"] != true) else {
        return Ok(missing());
    };
    let id = row["id"].as_str().unwrap().to_owned();
    let body = input.body.as_ref().unwrap();
    // JSON Schema integers include exact integral values such as 1.0.
    let minutes = body["expires_in_minutes"].as_f64().unwrap_or(60.0) as i64;
    let now = state.now();
    let Some(expiry) = now.checked_add_signed(TimeDelta::minutes(minutes)) else {
        return Ok(constraint("Session exceeds clock range"));
    };
    let session = json!({"id":state.allocate("ps")?,"customer_id":id,"created_at":now,
        "expires_at":expiry,"url":mint(input, state, &id, "session")?});
    let sessions = state
        .resources
        .entry(format!("{SESSIONS}{id}"))
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .unwrap();
    sessions.retain(|s| body["invalidate_existing"] == false && active(s, now));
    sessions.push(session.clone());
    Ok(json(201, session))
}

/// In-process test and adapter hook. URLs are never returned by inspection.
pub fn valid(state: &State, id: &str, url: &str) -> bool {
    let Some(row) = stored(state, id).filter(|r| r["deleted"] != true) else {
        return false;
    };
    row["portal_url"] == url
        || state
            .resources
            .get(&format!("{SESSIONS}{id}"))
            .and_then(Value::as_array)
            .is_some_and(|sessions| {
                sessions
                    .iter()
                    .any(|s| s["url"] == url && active(s, state.now()))
            })
}

pub(super) fn cleanup(state: &mut State, id: &str) {
    state.resources.remove(&format!("{SESSIONS}{id}"));
}
