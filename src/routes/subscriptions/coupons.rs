use super::*;

const COUPON: &str = "terms.coupon.";

fn max_redemptions(coupon: &Value) -> Result<Option<u64>> {
    let value = &coupon["max_redemptions"];
    if value.is_null() {
        return Ok(None);
    }
    let n = whole_number(value).map_err(|_| Invalid("max_redemptions"))?;
    if !(1..=1_000_000_000).contains(&n) {
        return Err(Invalid("max_redemptions"));
    }
    Ok(Some(n))
}

fn by_code<'a>(state: &'a State, code: &str) -> Option<&'a Value> {
    state
        .resources
        .iter()
        .find(|(k, r)| {
            k.starts_with(COUPON)
                && r["coupon"]["archived_at"].is_null()
                && r["coupon"]["redemption_code"] == code
        })
        .map(|(_, r)| r)
}

pub(super) fn handle(input: &Input, state: &mut State, body: &Value) -> Result<Reply> {
    let now = state.now();
    match input.operation {
        "create-coupon" => {
            let code = required(body, "redemption_code")?;
            if by_code(state, code).is_some() {
                return Err(Invalid("redemption_code"));
            }
            let discount = &body["discount"];
            match required(discount, "discount_type")? {
                "amount"
                    if Decimal::from_str(prices::decimal(&discount["amount_discount"])?)
                        .is_ok() => {}
                // The parser enforces nonnegative amounts. Compare the
                // fraction to one before any rounding of the JSON number.
                "percentage"
                    if orb_twin::rating::decimal(&discount["percentage_discount"])
                        .is_ok_and(|p| p.numer() <= p.denom()) => {}
                _ => return Err(Invalid("discount")),
            }
            let limit = max_redemptions(body)?;
            let months = coupon_months(&body["duration_in_months"])
                .map_err(|_| Invalid("duration_in_months"))?;
            let id = state.allocate("coupon")?;
            let row = json!({"id":id,"redemption_code":code,"archived_at":null,
                "max_redemptions":limit,"duration_in_months":months,
                "times_redeemed":0,"discount":discount});
            state.resources.insert(
                format!("{COUPON}{id}"),
                json!({"coupon":row,"created_at":now,"links":{}}),
            );
            return Ok(http::json(201, row));
        }
        "list-coupons" => {
            let mut rows = vec![];
            for (key, record) in &state.resources {
                if !key.starts_with(COUPON) {
                    continue;
                }
                let mut row = record["coupon"].clone();
                if (input.param("show_archived") == Some("true") || row["archived_at"].is_null())
                    && input
                        .param("redemption_code")
                        .is_none_or(|code| row["redemption_code"] == code)
                {
                    row["created_at"] = record["created_at"].clone();
                    rows.push(row);
                }
            }
            return page(input, rows, &["created_at"]);
        }
        _ => {}
    }
    let record = state
        .resources
        .get_mut(&format!("{COUPON}{}", input.params["coupon_id"]))
        .ok_or(Missing)?;
    if input.operation == "archive-coupon" {
        if !record["coupon"]["archived_at"].is_null() {
            return Err(Invalid("coupon_id"));
        }
        record["coupon"]["archived_at"] = json!(now);
    }
    if input.operation == "list-coupon-subscriptions" {
        let ids = record["links"]
            .as_object()
            .unwrap()
            .values()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<std::collections::BTreeSet<_>>();
        let mut rows = vec![];
        for id in ids {
            if let Some(s) = load(state, &id)?
                && let Some(customer) = customers::resolve(state, s.customer["id"].as_str(), None)
            {
                rows.push(live(state, &s, customer, false)?);
            }
        }
        return Ok(input.page(rows)?);
    }
    Ok(http::json(200, record["coupon"].clone()))
}

// Redemption is part of the subscription timeline. A switch reservation is
// tied to the assignment ID, so a replacement at the same instant releases it.
pub(super) fn prepare(
    state: &mut State,
    s: &mut Subscription,
    op: &str,
    body: &Value,
) -> Result<()> {
    let cal = calendar(s)?;
    let now = state.now();
    s.intervals.retain(|p| {
        p.options["coupon_id"].is_null()
            || (s.end.is_none_or(|t| p.start < t)
                && (p.options["assignment"].is_null()
                    || s.assignments
                        .iter()
                        .any(|a| p.options["assignment"] == a.id)))
    });
    if op == "redeem-coupon"
        || matches!(op, "create-subscription" | "schedule-plan-change")
            && !body["coupon_redemption_code"].is_null()
    {
        let (at, assignment) = if op == "redeem-coupon" {
            let at = match (
                body["change_option"].as_str(),
                body["change_date"].is_null(),
            ) {
                (Some("requested_date"), false) => parse(&cal, &body["change_date"])?,
                (Some("immediate"), true) => now,
                (Some("end_of_subscription_term"), true) => s.term(now, false)?.1,
                _ => return Err(Invalid("change_date")),
            };
            (at, Value::Null)
        } else {
            let a = s.assignments.last().ok_or(Missing)?;
            (
                a.start,
                if op == "schedule-plan-change" {
                    json!(a.id)
                } else {
                    Value::Null
                },
            )
        };
        if !s.active(at) {
            return Err(Invalid("change_date"));
        }
        let record = match (
            body["coupon_id"].as_str(),
            body["coupon_redemption_code"].as_str(),
        ) {
            (Some(id), None) => state.resources.get(&format!("{COUPON}{id}")),
            (None, Some(code)) => by_code(state, code),
            _ => None,
        }
        .ok_or(Invalid("coupon_id"))?;
        let coupon = record["coupon"].clone();
        if !coupon["archived_at"].is_null() {
            return Err(Invalid("coupon_id"));
        }
        let discount = &coupon["discount"];
        let kind = format!("{}_discount", required(discount, "discount_type")?);
        let mut adj = json!({"adjustment_type":kind,"id":state.allocate("adj")?,"applies_to_price_ids":[],"filters":[],"reason":null,"is_invoice_level":true,"replaces_adjustment_id":null,"plan_phase_order":null});
        adj[&kind] = discount[&kind].clone();
        if kind == "amount_discount" {
            adj["filters"] =
                json!([{"field":"currency","operator":"includes","values":[s.currency]}]);
        }
        let mut row = intervals::window(state, at, None, s.phase(at).anchor, Value::Null, adj)?;
        row.options = json!({"coupon_id":coupon["id"],"duration":coupon["duration_in_months"],"assignment":assignment});
        s.intervals.push(row);
    }
    // A coupon follows the subscription through plan and price changes.
    let mut previous: Option<Option<Instant>> = None;
    s.intervals.sort_by_key(|p| p.start);
    for p in s
        .intervals
        .iter_mut()
        .filter(|p| !p.options["coupon_id"].is_null())
    {
        if previous.is_some_and(|end| end.is_none_or(|end| end > p.start)) {
            return Err(Invalid("coupon_id"));
        }
        let months =
            coupon_months(&p.options["duration"]).map_err(|_| Invalid("duration_in_months"))?;
        p.options["duration"] = json!(months);
        let expiry = months
            .map(|n| cal.months(p.start, n))
            .transpose()
            .map_err(|_| Invalid("duration_in_months"))?;
        p.end = expiry.into_iter().chain(s.end).min();
        previous = Some(p.end);
    }
    Ok(())
}

// Evaluate the same redemption changes on stage and apply. Staging does
// not consume the last slot, so a later apply can still fail atomically.
pub(super) fn reconcile(
    state: &State,
    before: Option<&Subscription>,
    s: &Subscription,
) -> Result<BTreeMap<String, Value>> {
    let mut updates = BTreeMap::new();
    for old in before.into_iter().flat_map(|s| &s.intervals) {
        if let Some(id) = old.options["coupon_id"].as_str()
            && old.start > state.now()
            && !s.intervals.iter().any(|p| p.id == old.id)
        {
            let key = format!("{COUPON}{id}");
            let record = updates
                .entry(key.clone())
                .or_insert_with(|| state.resources[&key].clone());
            record["links"].as_object_mut().unwrap().remove(&old.id);
            record["coupon"]["times_redeemed"] = json!(record["links"].as_object().unwrap().len());
        }
    }
    for p in &s.intervals {
        let Some(id) = p.options["coupon_id"].as_str() else {
            continue;
        };
        let key = format!("{COUPON}{id}");
        let record = state.resources.get(&key).ok_or(Invalid("coupon_id"))?;
        let r = updates.entry(key).or_insert_with(|| record.clone());
        if !r["links"][&p.id].is_null() {
            continue;
        }
        let count = r["links"].as_object().unwrap().len() as u64;
        if !r["coupon"]["archived_at"].is_null()
            || max_redemptions(&r["coupon"])?.is_some_and(|n| n <= count)
        {
            return Err(Invalid("coupon_id"));
        }
        r["links"][&p.id] = json!(s.id);
        r["coupon"]["times_redeemed"] = json!(count + 1);
    }
    Ok(updates)
}
