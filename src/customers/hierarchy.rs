use super::{Input, Reply, State, constraint, missing, problem, stored, validation};
use serde_json::{Value, json};

// One edge per child. Project the two directions with the *current* aliases.
const EDGE: &str = "customer.parent.";

fn children<'a>(state: &'a State, id: &'a str) -> impl Iterator<Item = &'a str> {
    state.resources.iter().filter_map(move |(key, parent)| {
        let child = key.strip_prefix(EDGE)?;
        (parent == id).then_some(child)
    })
}

pub(super) fn project(state: &State, row: &Value) -> Value {
    let id = row["id"].as_str().unwrap();
    let reference = |id: &str| {
        let other = stored(state, id).unwrap();
        json!({"id":id,"external_customer_id":other["external_customer_id"]})
    };
    let parent = state
        .resources
        .get(&format!("{EDGE}{id}"))
        .and_then(Value::as_str)
        .map(reference);
    let members: Vec<_> = children(state, id).map(reference).collect();
    let mut result = row.clone();
    result["hierarchy"] = json!({"parent":parent,"children":members});
    result
}

pub(super) fn detach(state: &mut State, id: &str) {
    state.resources.remove(&format!("{EDGE}{id}"));
    state
        .resources
        .retain(|key, parent| !key.starts_with(EDGE) || parent != id);
}

pub(super) fn attach(
    input: &Input,
    state: &mut State,
    id: &str,
    config: &Value,
) -> Result<(), Reply> {
    if config.is_null() {
        return Ok(());
    }
    if input.flags.get("customer_hierarchy") != Some(&true) {
        return Err(problem(
            404,
            "feature-not-available",
            "Customer hierarchy disabled",
        ));
    }
    let members = config["child_customer_ids"]
        .as_array()
        .map_or(&[][..], Vec::as_slice);
    if let Some(parent) = config["parent_customer_id"].as_str() {
        if !members.is_empty() {
            return Err(validation("hierarchy"));
        }
        link(state, parent, id)?;
    }
    for child in members {
        link(state, id, child.as_str().unwrap())?;
    }
    Ok(())
}

fn link(state: &mut State, parent: &str, child: &str) -> Result<(), Reply> {
    for id in [parent, child] {
        if stored(state, id).is_none_or(|row| row["deleted"] == true) {
            return Err(missing());
        }
    }
    let key = format!("{EDGE}{child}");
    if let Some(current) = state.resources.get(&key) {
        return if current == parent {
            Ok(())
        } else {
            Err(constraint("Child already has a parent"))
        };
    }
    if parent == child
        || state.resources.contains_key(&format!("{EDGE}{parent}"))
        || children(state, child).next().is_some()
    {
        return Err(constraint("A parent cannot also be a child"));
    }
    if children(state, parent).count() >= 100 {
        return Err(constraint("Maximum of 100 children per parent"));
    }
    state.resources.insert(key, json!(parent));
    Ok(())
}
