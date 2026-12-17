use super::*;
use num_bigint::BigInt;

pub(super) fn signed(v: &Value) -> Result<Amount> {
    if let Some(s) = v.as_str().and_then(|s| s.strip_prefix('-')) {
        Ok(-decimal(&json!(s))?)
    } else {
        decimal(v)
    }
}
pub(super) fn round(n: &Amount) -> Result<Decimal> {
    let scale = BigInt::from(100);
    let cents = (n * &scale).round() / scale;
    Ok(Decimal::from_str_exact(&display(&cents))?)
}

pub(super) enum TierBasis {
    Advance(RatedService),
    Arrears(Vec<(Amount, Amount)>),
}

pub(super) fn tiers(
    line: &Line,
    service: Option<&TierBasis>,
    advance_prefix: Option<&Amount>,
) -> Result<Vec<Value>> {
    let mut parts = vec![];
    let mut cumulative = advance_prefix.cloned().unwrap_or_default();
    for t in array(&line.price["tiered_config"]["tiers"]) {
        let start = decimal(&t["first_unit"])?;
        let end = (!t["last_unit"].is_null())
            .then(|| decimal(&t["last_unit"]))
            .transpose()?;
        let units = |q: &Amount| (q.min(end.as_ref().unwrap_or(q)) - &start).max(Amount::default());
        let (q, billed) = match service {
            Some(TierBasis::Advance(service)) => {
                service.part(start, end.as_ref().unwrap_or_else(|| service.upper()))
            }
            Some(TierBasis::Arrears(spans)) => {
                // Seats can enter and leave a band within the same cycle.
                let q: Amount = spans.iter().map(|(q, share)| units(q) * share).sum();
                (q.clone(), q)
            }
            None => {
                let q = units(&line.quantity);
                (q.clone(), q)
            }
        };
        if q <= Amount::default() {
            continue;
        }
        let a = billed * decimal(&t["unit_amount"])?;
        let posted = if advance_prefix.is_some() || matches!(service, Some(TierBasis::Arrears(_))) {
            // Round cumulative shares so the tier cents sum to the subtotal.
            let before = round(&cumulative)?;
            cumulative += a;
            round(&cumulative)? - before
        } else {
            round(&a)?
        };
        parts.push(json!({"type":"tier","tier_config":t,"name":line.price["name"],"quantity":rating::number(&q)?,
            "amount":money(posted),"grouping":null}));
    }
    Ok(parts)
}

pub(super) fn base(i: &str, price: &Value, start: Instant, end: Instant, options: &Value) -> Value {
    json!({"id":i,"price":price,"name":price["name"],"start_date":start,"end_date":end,
        "filter":options["filter"],"usage_customer_ids":options["usage_customer_ids"],"grouping":null,"tax_amounts":[]})
}

// Keep separate running sums for each shared adjustment and for the
// converted charges it produces. Never carry a cent into an unrelated
// price or subtract a posted partial until the cumulative charge is known.
#[derive(Default)]
pub(super) struct ArrearsRounding {
    adjusted: BTreeMap<String, Amount>,
    settlement: BTreeMap<String, Amount>,
}

pub(super) fn amounts(
    row: &mut Value,
    line: &Line,
    terms: &[Value],
    credits: &Amount,
    mut rounding: Option<&mut ArrearsRounding>,
    service: Option<&TierBasis>,
) -> Result<(Decimal, Amount)> {
    let net = if line.adjusted_subtotal < Amount::default() {
        line.adjusted_subtotal.clone()
    } else {
        rating::convert(line, credits, &[])?
    };
    row["quantity"] = rating::number(&line.quantity)?;
    row["subtotal"] = json!(money(round(&line.subtotal)?));
    row["adjusted_subtotal"] = json!(display(&line.adjusted_subtotal));
    row["credits_applied"] = json!(display(credits));
    row["partially_invoiced_amount"] = json!("0.00");
    row["sub_line_items"] = json!(tiers(line, service, None)?);
    let mut effects = vec![];
    let mut eligible: Vec<_> = terms
        .iter()
        .filter(|a| {
            rating::matches_filters(line.price, &a["filters"]).unwrap_or(false)
                && (array(&a["applies_to_price_ids"]).is_empty()
                    || array(&a["applies_to_price_ids"]).contains(&line.price["id"]))
        })
        .collect();
    eligible.sort_by_key(|a| a["is_invoice_level"] == true);
    let mut adjusted = line.subtotal.clone();
    let mut group = None;
    for (kind, amount) in &line.effects {
        let at = eligible
            .iter()
            .position(|a| a["adjustment_type"] == *kind)
            .context("adjustment")?;
        let mut a = eligible.remove(at).clone();
        adjusted += amount;
        let effect = if let Some(sums) = rounding.as_deref_mut()
            && a["is_invoice_level"] == true
            && *amount != Amount::default()
        {
            // Use the same carry before and after the adjustment. This
            // preserves its sign and the trial cap's half-cent tie rule.
            let key = id(&a).to_owned();
            let sum = sums.adjusted.entry(key.clone()).or_default();
            *sum += &adjusted;
            group = Some(key);
            round(sum)?
                .checked_sub(round(&(&*sum - amount))?)
                .context("adjustment")?
        } else {
            round(amount)?
        };
        a["amount"] = json!(money(effect));
        effects.push(a);
    }
    row["adjustments"] = Value::Array(effects);
    let posted = if let (Some(sums), Some(key)) = (rounding, group) {
        let sum = sums.settlement.entry(key).or_default();
        let before = round(sum)?;
        *sum += &net;
        round(sum)?.checked_sub(before).context("settlement")?
    } else {
        round(&net)?
    };
    row["amount"] = json!(money(posted));
    Ok((posted, net))
}

// Drafts show independently rounded lines. Capture the posting differences
// while rating still has exact fractions, keyed by stable interval ID. At
// issue every cent of the combined advance needs a creditable source line.
pub(super) fn advance_posting(
    row: &Value,
    line: &Line,
    service: Option<&TierBasis>,
    total: &mut Amount,
    postings: &mut Value,
) -> Result<()> {
    let before = round(total)?;
    let share = |value: &Amount| -> Result<Decimal> {
        round(&(&*total + value))?
            .checked_sub(before)
            .context("advance")
    };
    let mut changes = json!({});
    let gross = share(&line.subtotal)?;
    if gross != number(&row["subtotal"])? {
        changes["subtotal"] = json!(money(gross));
        if !array(&row["sub_line_items"]).is_empty() {
            changes["sub_line_items"] = json!(tiers(line, service, Some(total))?);
        }
    }
    let mut adjusted = line.subtotal.clone();
    let mut previous = gross;
    for (i, (_, effect)) in line.effects.iter().enumerate() {
        adjusted += effect;
        let next = share(&adjusted)?;
        let value = next.checked_sub(previous).context("advance adjustment")?;
        if value != number(&row["adjustments"][i]["amount"])? {
            if changes["adjustments"].is_null() {
                changes["adjustments"] = row["adjustments"].clone();
            }
            changes["adjustments"][i]["amount"] = json!(money(value));
        }
        previous = next;
    }
    let net = share(&line.adjusted_subtotal)?;
    if net != number(&row["amount"])? {
        changes["amount"] = json!(money(net));
    }
    if !changes.as_object().unwrap().is_empty() {
        postings[id(row)] = changes;
    }
    *total += &line.adjusted_subtotal;
    Ok(())
}

pub(super) fn post_advances(doc: &mut Value, settings: &Value) -> Result<()> {
    if doc["invoice_source"] == "one_off" {
        return one_off(doc, settings, true);
    }
    let Some(postings) = settings["advance_postings"].as_object() else {
        return Ok(());
    };
    let prefix = format!("{}_", id(doc));
    for line in doc["line_items"].as_array_mut().context("invoice lines")? {
        if let Some(interval) = id(line).strip_prefix(&prefix)
            && let Some(changes) = postings.get(interval)
        {
            line.as_object_mut()
                .context("line")?
                .extend(changes.as_object().context("advance posting")?.clone());
        }
    }
    // Refresh the displayed subtotal if a gross line moved by a cent.
    // The exact aggregate remains the source of the amount due.
    draft_totals(doc, settings)
}

pub(super) fn totals(doc: &mut Value) -> Result<()> {
    draft_totals(doc, &Value::Null)
}

pub(super) fn unconverted_advance(price: &Value) -> bool {
    price["billing_mode"] == "in_advance"
        && price["conversion_rate"].is_null()
        && price["conversion_rate_config"].is_null()
}

pub(super) fn draft_totals(doc: &mut Value, settings: &Value) -> Result<()> {
    // An advance discount can produce repeating fractions. Reuse the
    // exact group from rating across manual edits and SQLite restarts.
    let advance = settings.get("advance_total");
    let mut total = if let Some(pair) = advance {
        let n = pair[0].as_str().context("advance numerator")?.parse()?;
        let d = pair[1].as_str().context("advance denominator")?.parse()?;
        ensure!(d > BigInt::from(0));
        Amount::new(n, d)
    } else {
        Amount::default()
    };
    for l in array(&doc["line_items"]) {
        if unconverted_advance(&l["price"]) {
            if advance.is_none() || id(l).starts_with("manual_") {
                total += signed(&l["adjusted_subtotal"])?;
            }
        } else {
            total += signed(&l["amount"])?;
        }
    }
    finish_totals(doc, &total)
}

fn finish_totals(doc: &mut Value, total: &Amount) -> Result<()> {
    let mut subtotal = Decimal::ZERO;
    let mut start = None;
    let mut end = None;
    for l in array(&doc["line_items"]) {
        let a = instant(&l["start_date"])?;
        let b = instant(&l["end_date"])?;
        start = Some(a.min(start.unwrap_or(a)));
        end = Some(b.max(end.unwrap_or(b)));
        subtotal = subtotal
            .checked_add(number(&l["subtotal"])?)
            .context("subtotal")?;
    }
    doc["subtotal"] = json!(money(subtotal));
    doc["total"] = json!(money(round(total)?));
    doc["amount_due"] = doc["total"].clone();
    doc["service_period_start"] = json!(start);
    doc["service_period_end"] = json!(end);
    Ok(())
}

fn item(state: &mut State, body: &Value) -> Result<Value> {
    let name = body["name"].as_str().filter(|s| !s.trim().is_empty());
    let items = state
        .resources
        .get("catalog")
        .and_then(|c| c["items"].as_object());
    if let Some(id) = body["item_id"].as_str() {
        let item = items
            .and_then(|m| m.get(id))
            .filter(|r| r["archived_at"].is_null())
            .context("item")?;
        return Ok(json!({"id":id,"name":item["name"]}));
    }
    let name = name.context("name")?;
    if let Some(item) = items.and_then(|m| {
        m.values()
            .find(|r| r["archived_at"].is_null() && r["name"] == name)
    }) {
        return Ok(json!({"id":item["id"],"name":name}));
    }
    let id = state.allocate("item")?;
    let item = json!({"id":id,"name":name,"created_at":state.now(),"metadata":{},"external_connections":[],"archived_at":null});
    let catalog=state.resources.entry("catalog".into()).or_insert_with(||json!({"items":{},"prices":{},"plans":[],"groups":{},"metric_items":{},"adjustments":{}}));
    catalog["items"][&id] = item;
    Ok(json!({"id":id,"name":name}))
}

fn unit_subtotal(q: &Amount, config: &Value) -> Result<Amount> {
    let mut subtotal = q * signed(&config["unit_amount"])?;
    if !config["scaling_factor"].is_null() {
        subtotal *= decimal(&config["scaling_factor"])?;
    }
    Ok(subtotal)
}

pub(super) fn manual(
    state: &mut State,
    doc: &Value,
    body: &Value,
    cal: &Calendar,
) -> Result<Value> {
    let item = item(state, body)?;
    let name = body["name"].as_str().unwrap_or(id_name(&item)?);
    let start = cal.parse(body["start_date"].as_str().context("start")?)?;
    let end = cal.parse(body["end_date"].as_str().context("end")?)?;
    ensure!(end >= start && !name.trim().is_empty());
    let q = decimal(&body["quantity"])?;
    let mut config = body["unit_config"].clone();
    let value = if !body["amount"].is_null() {
        let total = signed(&body["amount"])?;
        ensure!(q > Amount::default());
        config = json!({"unit_amount":display(&(&total/&q))});
        total
    } else {
        unit_subtotal(&q, &config)?
    };
    let price = one_time_price(
        &state.allocate("price")?,
        state.now(),
        &doc["currency"],
        &item,
        name,
        &body["quantity"],
        &config,
    );
    let mut row = base(&state.allocate("manual")?, &price, start, end, &Value::Null);
    amounts(
        &mut row,
        &Line::new(&price, q, value),
        &[],
        &Amount::default(),
        None,
        None,
    )?;
    Ok(row)
}

pub(crate) fn one_time_price(
    id: &str,
    now: Instant,
    currency: &Value,
    item: &Value,
    name: &str,
    quantity: &Value,
    config: &Value,
) -> Value {
    json!({"id":id,"item":item,"name":name,"model_type":"unit",
        "unit_config":config,"metadata":{},"external_price_id":null,"replaces_price_id":null,
        "price_type":"fixed_price","created_at":now,"cadence":"one_time","billing_mode":"in_advance",
        "billing_cycle_configuration":{"duration":1,"duration_unit":"day"},"invoicing_cycle_configuration":null,
        "billable_metric":null,"fixed_price_quantity":quantity,"plan_phase_order":null,"currency":currency,
        "conversion_rate":null,"conversion_rate_config":null,"credit_allocation":null,"composite_price_filters":null,
        "invoice_grouping_key":null,"discount":null,"minimum":null,"minimum_amount":null,"maximum":null,"maximum_amount":null})
}
fn id_name(item: &Value) -> Result<&str> {
    item["name"].as_str().context("item name")
}

pub(super) fn recalculate(doc: &mut Value, settings: &Value) -> Result<()> {
    if settings["discount"].is_null() {
        return draft_totals(doc, settings);
    }
    one_off(doc, settings, false)
}

// Rebuild exact shares from draft inputs at issue. A fixed discount can
// produce repeating fractions that cannot be recovered from the API display.
fn one_off(doc: &mut Value, settings: &Value, issue: bool) -> Result<()> {
    let discount = &settings["discount"];
    let mut terms = vec![];
    if !discount.is_null() {
        let kind = discount["discount_type"].as_str().context("discount")?;
        ensure!(kind != "usage", "usage discounts require a usage price");
        let mut a = discount.clone();
        a.as_object_mut().unwrap().remove("discount_type");
        a["id"] = json!(format!("discount_{}", id(doc)));
        a["is_invoice_level"] = json!(true);
        a["filters"] = json!(array(&discount["filters"]));
        a["applies_to_price_ids"] = json!(array(&discount["applies_to_price_ids"]));
        a["reason"] = discount["reason"].clone();
        a["replaces_adjustment_id"] = Value::Null;
        a["adjustment_type"] = json!(format!("{kind}_discount"));
        if kind == "trial" {
            if !discount["trial_amount_discount"].is_null() {
                a["adjustment_type"] = json!("amount_discount");
                a["amount_discount"] = discount["trial_amount_discount"].clone();
            } else {
                a["adjustment_type"] = json!("percentage_discount");
                a["percentage_discount"] = discount["trial_percentage_discount"]
                    .as_number()
                    .cloned()
                    .map_or(json!(1), Value::Number);
            }
        }
        terms.push(a);
        doc["discount"] = discount.clone();
        doc["discounts"] = json!([discount]);
    }

    let source = array(&doc["line_items"]).to_vec();
    let mut lines = vec![];
    for l in &source {
        let quantity = decimal(&l["quantity"])?;
        // Undiscounted drafts already store the exact total. For discounted
        // edits, use the original total when the derived unit rate repeats.
        let subtotal = if discount.is_null() {
            signed(&l["adjusted_subtotal"])?
        } else if let Some(total) = settings["manual_totals"].get(id(l)) {
            signed(total)?
        } else {
            unit_subtotal(&quantity, &l["price"]["unit_config"])?
        };
        lines.push(Line::new(&l["price"], quantity, subtotal));
    }

    let rated = rating::adjust(lines, &terms)?;
    let total = rated.iter().map(|line| &line.adjusted_subtotal).sum();
    let rows = doc["line_items"].as_array_mut().context("lines")?;
    if issue {
        post_one_off(rows, &rated, round(&total)?)?;
    } else {
        for (row, line) in rows.iter_mut().zip(rated) {
            amounts(row, &line, &terms, &Amount::default(), None, None)?;
        }
    }
    finish_totals(doc, &total)
}

// Keep the journal's allocation for full-price fees. Give each residual
// cent to a different line with the largest rounding error in that direction.
// Stable sorting preserves invoice order for ties.
fn post_full_price(rows: &mut [Value], lines: &[Line]) -> Result<Amount> {
    let mut exact = Amount::default();
    let mut posted = Decimal::ZERO;
    let mut fees = vec![];
    for (row, line) in rows.iter_mut().zip(lines) {
        if line.subtotal == line.adjusted_subtotal {
            exact += &line.subtotal;
            let amount = number(&row["amount"])?;
            posted = posted.checked_add(amount).context("full price")?;
            fees.push((&line.subtotal - signed(&row["amount"])?, row, amount));
        }
    }
    let mut residual = round(&exact)?.checked_sub(posted).context("residual")?;
    if !residual.is_zero() {
        let step = Decimal::new(if residual.is_sign_positive() { 1 } else { -1 }, 2);
        fees.sort_by(|a, b| {
            if step.is_sign_positive() {
                b.0.cmp(&a.0)
            } else {
                a.0.cmp(&b.0)
            }
        });
        for (_, row, amount) in fees {
            let value = json!(money(amount.checked_add(step).context("fee")?));
            row["subtotal"] = value.clone();
            row["amount"] = value;
            residual -= step;
            if residual.is_zero() {
                break;
            }
        }
        ensure!(residual.is_zero());
    }
    Ok(exact)
}

// One-offs have at most one discount. Start both running totals with
// full-price lines so a discount cannot move a cent onto an unrelated item.
fn post_one_off(rows: &mut [Value], lines: &[Line], target: Decimal) -> Result<()> {
    let mut net = post_full_price(rows, lines)?;
    let mut gross = net.clone();
    let mut posted = round(&gross)?;
    let mut lower = Decimal::ZERO;
    let mut upper = Decimal::ZERO;
    let mut shares = Vec::new();
    for (row, line) in rows.iter_mut().zip(lines) {
        if line.subtotal == line.adjusted_subtotal {
            continue;
        }
        gross += &line.subtotal;
        let next = round(&gross)?;
        let amount = next.checked_sub(posted).context("gross")?;
        posted = next;
        row["subtotal"] = json!(money(amount));
        // A discount may reduce a charge or a signed manual credit to zero.
        let min = amount.min(Decimal::ZERO);
        let max = amount.max(Decimal::ZERO);
        lower = lower.checked_add(min).context("minimum net")?;
        upper = upper.checked_add(max).context("maximum net")?;
        shares.push((row, line, amount, min, max));
    }

    let mut posted = round(&net)?;
    for (row, line, gross, min, max) in shares {
        net += &line.adjusted_subtotal;
        lower = lower.checked_sub(min).context("minimum net")?;
        upper = upper.checked_sub(max).context("maximum net")?;
        // Rounding gross and net separately can otherwise turn a small
        // discount into a surcharge. Reserve enough capacity on later lines.
        let left = target.checked_sub(posted).context("remaining net")?;
        let min = min.max(left.checked_sub(upper).context("minimum share")?);
        let max = max.min(left.checked_sub(lower).context("maximum share")?);
        ensure!(min <= max, "one-off allocation");
        let amount = round(&net)?
            .checked_sub(posted)
            .context("net")?
            .clamp(min, max);
        posted = posted.checked_add(amount).context("posted net")?;
        row["amount"] = json!(money(amount));
        row["adjustments"][0]["amount"] = json!(money(amount - gross));
    }
    ensure!(posted == target);
    Ok(())
}
