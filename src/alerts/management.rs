use super::*;
use crate::http::{self, Input, Reply, Routes};
use hyper::Method;

pub fn register(routes: &mut Routes) -> Result<()> {
    for (m, path) in [
        (Method::GET, "/alerts"),
        (Method::GET, "/alerts/{alert_id}"),
        (Method::POST, "/alerts/customer_id/{customer_id}"),
        (
            Method::POST,
            "/alerts/external_customer_id/{external_customer_id}",
        ),
        (Method::POST, "/alerts/plan_id/{plan_id}"),
        (Method::POST, "/alerts/subscription_id/{subscription_id}"),
        (Method::PUT, "/alerts/{alert_configuration_id}"),
        (Method::DELETE, "/alerts/{alert_configuration_id}"),
        (Method::POST, "/alerts/{alert_configuration_id}/enable"),
        (Method::POST, "/alerts/{alert_configuration_id}/disable"),
    ] {
        routes.add(m, path, handle)?;
    }
    Ok(())
}
fn missing() -> Reply {
    http::problem(404, "resource-not-found", "Alert resource not found")
}
fn invalid() -> Reply {
    http::validation("alert configuration")
}

fn list(input: &Input, state: &State) -> Result<Reply> {
    let id = input.param("customer_id");
    let alias = input.param("external_customer_id");
    let sid = input.param("subscription_id");
    if [id, alias, sid].into_iter().flatten().count() != 1 {
        return Ok(http::validation("scope"));
    }
    let sub = if let Some(s) = sid {
        Some(subscriptions::load(state, s)?)
    } else {
        None
    }
    .flatten();
    let owner = customers::resolve(state, id, alias);
    if sub.is_none() && owner.is_none() {
        return Ok(missing());
    }
    let mut bounds = vec![];
    for op in ["gt", "gte", "lt", "lte"] {
        if let Some(t) = input.param(&format!("created_at[{op}]")) {
            let Ok(t) = t.parse::<Instant>() else {
                return Ok(http::validation("created_at"));
            };
            bounds.push((op, t));
        }
    }
    let mut rows = vec![];
    let alerts = all(state)?;
    let disabled: BTreeSet<_> = alerts
        .iter()
        .filter(|a| sid.is_some_and(|id| a.instances.disabled.contains(id)))
        .map(Alert::owner)
        .collect::<Result<_>>()?;
    for a in &alerts {
        let at = time(&a.wire["created_at"])?;
        if bounds.iter().all(|&(op, t)| match op {
            "gt" => at > t,
            "gte" => at >= t,
            "lt" => at < t,
            _ => at <= t,
        }) && (sub.as_ref().is_some_and(|s| a.applies(s, state.now()))
            || owner
                .as_ref()
                .is_some_and(|c| a.wire["customer"]["id"] == c["id"]))
        {
            rows.push(a.view(disabled.contains(a.owner()?)));
        }
    }
    input.page(rows)
}

fn thresholds(ts: &Value, empty: bool) -> Result<()> {
    let mut seen = BTreeSet::new();
    ensure!(ts.is_array() && (empty || !array(ts).is_empty()));
    for t in array(ts) {
        ensure!(t["value"].is_number() && seen.insert(decimal(&t["value"])?));
    }
    Ok(())
}
fn distinct(keys: &[Value]) -> bool {
    let mut seen = BTreeSet::new();
    keys.iter().all(|v| {
        v.as_str()
            .is_some_and(|k| !k.trim().is_empty() && seen.insert(k))
    })
}
fn filters(v: &Value) -> BTreeSet<(String, String, BTreeSet<String>)> {
    array(&v["price_filters"])
        .iter()
        .map(|f| {
            (
                f["field"].to_string(),
                f["operator"].to_string(),
                array(&f["values"]).iter().map(Value::to_string).collect(),
            )
        })
        .collect()
}
fn validate(v: &Value, others: &[Alert], input: &Input) -> Result<()> {
    let kind = v["type"].as_str().context("type")?;
    let grouped = !v["grouping_keys"].is_null();
    let spend = kind == "spend_exceeded";
    let balance = !v["customer"].is_null();
    let keys = array(&v["grouping_keys"]);
    if matches!(kind, "credit_balance_depleted" | "credit_balance_recovered") {
        ensure!(v["thresholds"].is_null() || v["thresholds"] == json!([]));
    } else {
        thresholds(&v["thresholds"], false)?;
    }
    ensure!(
        (kind == "usage_exceeded") == v["metric"]["id"].as_str().is_some_and(|k| !k.is_empty())
    );
    if grouped {
        ensure!(kind == "cost_exceeded" && input.flags.get("grouped_cost_alerts") == Some(&true));
        ensure!((1..=5).contains(&keys.len()) && distinct(keys));
    }
    if spend {
        ensure!(input.flags.get("spend_alerts") == Some(&true));
    }
    if grouped || spend || balance {
        ensure!(v["currency"].as_str().is_some_and(|s| !s.trim().is_empty()));
    } else {
        ensure!(v["currency"].is_null());
    }
    if !v["price_filters"].is_null() {
        ensure!(grouped || spend);
        rating::validate_price_type_filters(&v["price_filters"])?;
        for f in array(&v["price_filters"]) {
            ensure!(matches!(
                f["field"].as_str(),
                Some("price_type" | "item_id" | "price_id")
            ));
        }
    }
    if !v["threshold_overrides"].is_null() {
        ensure!(
            grouped && !v["subscription"].is_null() && array(&v["threshold_overrides"]).len() <= 50
        );
        for o in array(&v["threshold_overrides"]) {
            let selected = o["group_keys"].as_array().map_or(keys, Vec::as_slice);
            ensure!(
                !selected.is_empty()
                    && distinct(selected)
                    && selected.iter().all(|k| keys.contains(k))
            );
            ensure!(selected.len() == array(&o["group_values"]).len());
            thresholds(&o["thresholds"], true)?;
        }
    }
    let mut count = 0;
    for other in others {
        let u = &other.wire;
        if u["id"] == v["id"]
            || u["type"] != kind
            || u["plan"]["id"] != v["plan"]["id"]
            || u["plan"]["plan_version"] != v["plan"]["plan_version"]
            || u["subscription"] != v["subscription"]
            || u["customer"]["id"] != v["customer"]["id"]
            || u["grouping_keys"].is_null() != v["grouping_keys"].is_null()
        {
            continue;
        }
        count += 1;
        if spend {
            ensure!(count < 50 && (u["currency"] != v["currency"] || filters(u) != filters(v)));
        } else if grouped {
            ensure!(count < 3);
        } else {
            ensure!(u["metric"] != v["metric"] || u["currency"] != v["currency"]);
        }
    }
    Ok(())
}

fn create(input: &Input, state: &mut State, b: &Value) -> Result<Option<Alert>> {
    let mut v = json!({"id":state.allocate("alert")?,"created_at":state.now(),"enabled":true,
        "type":b["type"],"thresholds":b["thresholds"],"currency":b["currency"],"plan":null,"customer":null,
        "subscription":null,"metric":null,"grouping_keys":b["grouping_keys"],"price_filters":b["price_filters"],
        "threshold_overrides":b["threshold_overrides"]});
    let metric = &b["metric_id"];
    if !metric.is_null() {
        v["metric"] = json!({"id":metric});
    }
    if let Some(id) = input.params.get("plan_id") {
        let Some(book) = state.resources.get("catalog") else {
            return Ok(None);
        };
        let Some(plan) = array(&book["plans"])
            .iter()
            .find(|p| p["info"]["id"] == *id)
        else {
            return Ok(None);
        };
        let version = if b["plan_version"].is_null() {
            &plan["default_version"]
        } else {
            &b["plan_version"]
        };
        let Ok(n) = subscriptions::whole_number(version) else {
            return Ok(None);
        };
        let Some(terms) = array(&plan["versions"]).get((n as usize).wrapping_sub(1)) else {
            return Ok(None);
        };
        if !metric.is_null()
            && !array(&terms["prices"]).iter().any(|link| {
                link["id"].as_str().is_some_and(|pid| {
                    book["prices"][pid]["row"]["billable_metric"]["id"] == *metric
                })
            })
        {
            return Ok(None);
        }
        v["plan"] = plan_reference(&plan["info"], n);
    } else if let Some(id) = input.params.get("subscription_id") {
        let Some(sub) = subscriptions::load(state, id)? else {
            return Ok(None);
        };
        if !metric.is_null()
            && !sub.intervals.iter().any(|p| {
                p.contains(state.now().max(sub.start()))
                    && p.price["billable_metric"]["id"] == *metric
            })
        {
            return Ok(None);
        }
        v["subscription"] = json!({"id":id});
    } else {
        let Some(c) = customers::resolve(
            state,
            input.params.get("customer_id").map(String::as_str),
            input.params.get("external_customer_id").map(String::as_str),
        ) else {
            return Ok(None);
        };
        v["customer"] = json!({"id":c["id"],"external_customer_id":c["external_customer_id"]});
    }
    Ok(Some(Alert {
        wire: v,
        ..Default::default()
    }))
}

fn handle(input: &Input, state: &mut State) -> Result<Reply> {
    if input.operation == "list-alerts" {
        return list(input, state);
    }
    let mut others = all(state)?;
    let body = input.body.as_ref().unwrap_or(&Value::Null);
    let sid = input.param("subscription_id");
    let (a, status) = if let Some(id) = input
        .params
        .get("alert_id")
        .or_else(|| input.params.get("alert_configuration_id"))
    {
        let Some(row) = state
            .resources
            .get(&format!("{PREFIX}{id}"))
            .filter(|v| v["deleted_at"].is_null())
        else {
            return Ok(missing());
        };
        let mut a: Alert = serde_json::from_value(row.clone())?;
        match input.operation {
            "fetch-alert" => return Ok(http::json(200, a.wire)),
            "delete-alert" => {
                if !a.wire["plan"].is_null() {
                    return Ok(invalid());
                }
                a.deleted_at = Some(state.now());
                a.save(state)?;
                return Ok(http::json(204, Value::Null));
            }
            "update-alert" => {
                for field in ["thresholds", "threshold_overrides", "price_filters"] {
                    if let Some(value) = body.get(field) {
                        if value.is_null() {
                            return Ok(invalid());
                        }
                        a.wire[field] = value.clone();
                    }
                }
                if validate(&a.wire, &others, input).is_err() {
                    return Ok(invalid());
                }
            }
            "enable-alert" | "disable-alert" => {
                let enabled = input.operation == "enable-alert";
                if let Some(sid) = sid {
                    let Some(sub) = subscriptions::load(state, sid)? else {
                        return Ok(missing());
                    };
                    if a.wire["plan"].is_null() || !a.applies(&sub, state.now()) {
                        return Ok(invalid());
                    }
                    let owner = a.owner()?;
                    let root = others
                        .iter_mut()
                        .find(|row| row.wire["id"] == owner)
                        .context("alert history")?;
                    if enabled {
                        root.instances.disabled.remove(sid);
                    } else {
                        root.instances.disabled.insert(sid.into());
                    }
                    root.save(state)?;
                    return Ok(http::json(200, a.view(!enabled)));
                } else {
                    a.wire["enabled"] = json!(enabled);
                }
            }
            _ => unreachable!(),
        }
        (a, 200)
    } else {
        let Some(a) = create(input, state, body)? else {
            return Ok(missing());
        };
        if validate(&a.wire, &others, input).is_err() {
            return Ok(invalid());
        }
        (a, 201)
    };
    let mut a = a;
    if !a.wire["customer"].is_null() {
        evaluate::balance(state, &mut a)?;
    }
    a.save(state)?;
    Ok(http::json(status, a.wire))
}
