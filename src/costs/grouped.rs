use super::*;
use chrono::TimeDelta;

// This extension is intentionally separate from the archived operation list.
pub(crate) fn preview_contract() -> Value {
    let keys = json!({"type":"array","items":{"type":"string","minLength":1},"minItems":1,"uniqueItems":true});
    // Cursors contain event values, including empty strings, in key order.
    let cursor = json!({"type":"array","items":{"type":"string"},"minItems":1});
    let timestamp = json!({"type":"string","format":"date-time"});
    let body = json!({"type":"object","additionalProperties":false,
        "required":["timeframe_start","timeframe_end","currency","grouping_keys"],
        "properties":{"timeframe_start":timestamp,"timeframe_end":timestamp,
            "currency":{"type":"string","minLength":1},"grouping_keys":keys,
            "limit":{"type":"integer","minimum":1,"maximum":5000},"cursor":{"oneOf":[cursor,{"type":"null"}]}}});
    let result = json!({"type":"object","required":["timeframe_start","timeframe_end","currency",
        "full_subtotal","grouping_key","groups","has_more","next_cursor"]});
    let mut op = json!({"operationId":"preview-grouped-costs",
        "requestBody":{"required":true,"content":{"application/json":{"schema":body}}},
        "responses":{"200":{"content":{"application/json":{"schema":result}}}}});
    for status in ["400", "404"] {
        op["responses"][status] = json!({"content":{"application/json":{"schema":{"$ref":format!("#/components/schemas/{status}Error")}}}});
    }
    op
}

pub(super) fn handle(input: &Input, state: &mut State) -> Result<Reply> {
    let Some(sub) = subscriptions::load(state, &input.params["subscription_id"])? else {
        return Ok(http::problem(
            404,
            "resource-not-found",
            "Subscription not found",
        ));
    };
    Ok(match project(input, state, &sub) {
        Ok(v) => http::json(200, v),
        Err(_) => http::validation("grouping, bounds, cursor or rating rule"),
    })
}

fn project(input: &Input, state: &State, sub: &Subscription) -> Result<Value> {
    let body = input.body.as_ref().context("body")?;
    let start = instant(body["timeframe_start"].as_str().context("start")?)?;
    let end = instant(body["timeframe_end"].as_str().context("end")?)?;
    ensure!(
        start < end
            && end - start <= TimeDelta::days(32)
            && state.now() - start <= TimeDelta::days(100)
    );
    let currency = body["currency"].as_str().context("currency")?;
    ensure!(!currency.trim().is_empty());
    let keys: Vec<String> = serde_json::from_value(body["grouping_keys"].clone())?;
    let allowed = input
        .providers
        .get("costs")
        .and_then(|v| v["grouping_keys"].as_array())
        .context("keys")?;
    ensure!(keys.len() == 1 || input.flags.get("composite_grouped_costs") == Some(&true));
    ensure!(keys.iter().all(|key| allowed.iter().any(|k| k == key)));
    let rows = reports(state, std::slice::from_ref(sub))?;
    let cal = Calendar::new(&sub.zone)?;
    let mut amounts = BTreeMap::<Vec<String>, Amount>::new();
    for p in sub.intervals.iter().filter(|p| {
        selected(p, currency) && !p.fixed() && p.start < end && p.end.is_none_or(|t| t > start)
    }) {
        let usage = usage(state, input, p)?;
        let mut buckets = BTreeMap::<_, Vec<_>>::new();
        for row in &rows {
            if !(start..end).contains(&row.at)
                || !p.contains(row.at)
                || !attributed(sub, p, row)
                || !usage.matches(row)?
            {
                continue;
            }
            let mut labels = vec![];
            for key in &keys {
                let v = &row.event["properties"][key];
                if v.is_null() {
                    break;
                }
                labels.push(v.as_str().map_or_else(|| v.to_string(), str::to_owned));
            }
            if labels.len() != keys.len() {
                continue;
            }
            // Count distinct tuples across prices and cycles before rating
            // thousands of groups that would be rejected even with limit=1.
            let origin = cycle(&cal, p, row.at, (start, end))?.0;
            buckets
                .entry((origin, labels))
                .or_insert_with_key(|(_, labels)| {
                    amounts.entry(labels.clone()).or_default();
                    Vec::new()
                })
                .push(row);
            ensure!(amounts.len() <= 5000);
        }
        for ((_, labels), group) in buckets {
            *amounts.get_mut(&labels).context("group")? += usage.aggregate(&p.price, &group)?.1;
        }
    }
    let full: Amount = amounts.values().sum();
    let mut groups: Vec<_> = amounts.into_iter().collect();
    groups.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let limit = body
        .get("limit")
        .map(subscriptions::whole_number)
        .transpose()?
        .unwrap_or(20) as usize;
    let offset = if body["cursor"].is_null() {
        0
    } else {
        let cursor: Vec<String> = serde_json::from_value(body["cursor"].clone())?;
        groups
            .iter()
            .position(|(key, _)| key == &cursor)
            .context("cursor")?
            + 1
    };
    let more = groups.len() > offset + limit;
    let next = more.then(|| &groups[offset + limit - 1].0);
    let page: Vec<_> = groups
        .iter()
        .skip(offset)
        .take(limit)
        .map(|(key, value)| json!({"grouping_value":key,"subtotal":display(value)}))
        .collect();
    Ok(
        json!({"timeframe_start":start,"timeframe_end":end,"currency":currency,"grouping_key":keys,
        "full_subtotal":display(&full),"groups":page,"has_more":more,"next_cursor":next}),
    )
}
