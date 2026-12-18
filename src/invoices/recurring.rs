use super::*;
use subscriptions::billing::{AdvanceService, advance_service, applies_on_invoice, arrears_cut};
use subscriptions::fixture::rated_advance;

#[derive(Clone)]
pub(super) struct Slice<'a> {
    p: &'a Interval,
    start: Instant,
    end: Instant,
    cycle: (Instant, Instant),
    increase: Option<Amount>,
    reduction: Option<AdvanceService>,
    rated_cutoff: Option<Instant>,
}
impl Slice<'_> {
    fn final_cut(&self, at: Instant) -> bool {
        self.end == at && (self.end == self.cycle.1 || self.p.end == Some(at))
    }
    pub(super) fn renewal(&self) -> bool {
        self.advance() && self.start > self.p.start && self.increase.is_none()
    }
    pub(super) fn advance(&self) -> bool {
        self.p.price["billing_mode"] == "in_advance"
    }
    pub(super) fn increase(&self) -> bool {
        self.increase.is_some()
    }
}
type Groups<'a> = BTreeMap<(Instant, Instant, bool), Vec<Slice<'a>>>;

/// Group by invoice date and plan/phase. A prefix starts at the billing
/// boundary even if the invoicing cadence is shorter than that cycle.
fn groups<'a>(s: &'a Subscription, cal: &Calendar, now: Instant) -> Result<Groups<'a>> {
    let mut groups = Groups::new();
    for p in s
        .intervals
        .iter()
        .filter(|p| !p.price.is_null() && p.price["credit_allocation"].is_null())
    {
        let phase = s
            .phase(p.start)
            .start
            .max(s.assignments[s.index(p.start)].start);
        let once = p.price["cadence"] == "one_time";
        let advance = p.price["billing_mode"] == "in_advance";
        let mut start = p.start;
        while p.contains(start) {
            let (lo, hi) = if once || p.trial {
                (start, p.end.unwrap_or(start))
            } else {
                cal.period(
                    p.anchor,
                    Cycle::from_config(&p.price["billing_cycle_configuration"])?,
                    start,
                )?
            };
            let end = p.end.map_or(hi, |e| e.min(hi));
            let slice = Slice {
                p,
                start,
                end,
                cycle: (lo, hi),
                increase: None,
                reduction: None,
                rated_cutoff: None,
            };
            if advance {
                let mut charges = vec![slice.clone()];
                let mut last_reduction = start;
                let mut last = decimal(&subscriptions::fixture::quantity(p, start))?;
                for t in p
                    .transitions
                    .iter()
                    .filter(|t| t.effective_date > start && t.effective_date < end)
                {
                    let q = decimal(&t.quantity)?;
                    let delta = if rated_advance(&p.price) {
                        rating::rate(&p.price, &q)? - rating::rate(&p.price, &last)?
                    } else {
                        &q - &last
                    };
                    if delta > Amount::default() {
                        let mut extra = slice.clone();
                        extra.start = t.effective_date;
                        // The signed seat change preserves the full opening
                        // quantity even when a bulk price rises on fewer seats.
                        extra.increase = Some(&q - &last);
                        charges.push(extra);
                    } else if delta < Amount::default() && !once && t.effective_date <= now {
                        last_reduction = t.effective_date;
                    }
                    last = q;
                }
                for mut charge in charges {
                    if charge.start < last_reduction {
                        if rated_advance(&p.price) {
                            charge.rated_cutoff = Some(now);
                        } else {
                            charge.reduction =
                                Some(advance_service(cal, p, charge.start, end, now)?);
                        }
                    }
                    groups
                        .entry((charge.start, phase, p.trial))
                        .or_default()
                        .push(charge);
                }
            } else {
                let mut cut = start;
                loop {
                    let mut part = slice.clone();
                    let (next, at) = arrears_cut(s, cal, p, cut, hi)?;
                    cut = next;
                    part.end = cut;
                    groups.entry((at, phase, p.trial)).or_default().push(part);
                    if cut >= end || cut > now {
                        break;
                    }
                }
            }
            if once || p.trial || start > now || !advance && end > now {
                break;
            }
            ensure!(end > start, "cycle");
            start = end;
        }
    }
    Ok(groups)
}

fn credits(state: &State, s: &Subscription, sl: &Slice, stage: Stage) -> Result<Amount> {
    if sl.advance() || sl.p.trial {
        return Ok(Amount::default());
    }
    let offsets = ledger::offsets(state, id(&s.customer), stage);
    if offsets.is_empty() {
        return Ok(Amount::default());
    }
    let projection = ledger::ArrearsPeriod::new(s, sl.p, sl.cycle)?.projection_id(s)?;
    let mut result = Amount::default();
    for entry in offsets
        .iter()
        .filter(|e| e["invoice_id"] == projection && e["price_id"] == sl.p.price["id"])
    {
        if instant(&entry["effective_date"])? < sl.end {
            result += decimal(&entry["amount"])?;
        }
    }
    Ok(result)
}

// The interval ID is stable across invoice replacement. Its service start
// resets at the billing boundary, not at each intermediate invoice date.
#[derive(Default)]
pub(super) struct Prefixes(BTreeMap<(String, Instant), Amount>);

impl Prefixes {
    // Partials have no regular slot. Fold each into the timeline once,
    // after any regular cut at its instant and before the next projection.
    pub fn record_partial(&mut self, state: &State, doc: &Value, settings: &Value) -> Result<()> {
        let prefix = format!("{}_", id(doc));
        for line in array(&doc["line_items"]) {
            if line["price"]["price_type"] != "usage_price" {
                continue;
            }
            let interval = id(line).strip_prefix(&prefix).context("partial interval")?;
            let key = (interval.to_owned(), instant(&line["start_date"])?);
            *self.0.entry(key).or_default() +=
                increment(state, doc, line, Some(settings), interval)?;
        }
        Ok(())
    }

    pub fn record(
        &mut self,
        state: &State,
        group: &[Slice],
        doc: &Value,
        settings: &Value,
    ) -> Result<()> {
        for sl in group.iter().filter(|sl| !sl.advance()) {
            let regular = self.0.entry((sl.p.id.clone(), sl.start)).or_default();
            *regular += billed_increment(state, doc, sl, Some(settings))?;
        }
        Ok(())
    }
}

// Rebuild the offset from signed increments, never the frozen prior
// (which may have included a since-replaced draft). Historical negative
// lines already reduced their bill. New reversals are reserved on the
// draft and become notes on the source charges when the draft issues.
fn billed_increment(
    state: &State,
    doc: &Value,
    sl: &Slice,
    settings: Option<&Value>,
) -> Result<Amount> {
    // New lines are still unbound. Retained and refreshed lines carry
    // their invoice ID as a prefix.
    let suffix = format!("_{}", sl.p.id);
    for l in array(&doc["line_items"]) {
        if l["price"]["id"] == sl.p.price["id"]
            && l["start_date"] == json!(sl.start)
            && (id(l) == sl.p.id || id(l).ends_with(&suffix))
        {
            return increment(state, doc, l, settings, &sl.p.id);
        }
    }
    Ok(Amount::default())
}

fn increment(
    state: &State,
    doc: &Value,
    line: &Value,
    settings: Option<&Value>,
    interval: &str,
) -> Result<Amount> {
    let mut billed = diff::billed(state, doc, line)?;
    if doc["status"] == "draft"
        && let Some(amount) = settings.and_then(|m| m["closing_credits"].get(interval))
    {
        billed -= decimal(amount)?;
    }
    Ok(billed)
}

fn previous(
    state: &State,
    s: &Subscription,
    sl: &Slice,
    at: Instant,
    projected: Option<&Prefixes>,
) -> Result<Amount> {
    let mut billed = projected
        .and_then(|p| p.0.get(&(sl.p.id.clone(), sl.start)))
        .cloned()
        .unwrap_or_default();
    // A final close (e.g. cancellation at the crossing instant) also
    // settles a partial already made at that instant. An intermediate
    // cut precedes the partial, which belongs to its next invoice.
    let final_cut = sl.final_cut(at);
    if projected.is_some() && !final_cut {
        return Ok(billed);
    }
    for (k, v) in &state.resources {
        if !k.starts_with(PREFIX)
            || v["subscription"]["id"] != s.id
            || v["status"] == "void"
            || v["invoice_date"].is_null()
        {
            continue;
        }
        let date = instant(&v["invoice_date"])?;
        if date > at
            || date < at && projected.is_some()
            || date == at && (!final_cut || v["invoice_source"] != "partial")
        {
            continue;
        }
        billed += billed_increment(state, v, sl, state.resources.get(&meta(id(v))))?;
    }
    Ok(billed)
}

fn rate<'a>(
    sl: &Slice<'a>,
    cal: &Calendar,
    charges: &[licenses::Charge],
    billing: &mut Value,
) -> Result<(Line<'a>, Option<lines::TierBasis>)> {
    let p = sl.p;
    let (lo, hi) = sl.cycle;
    if sl.advance() {
        let q = if let Some(extra) = &sl.increase {
            extra.clone()
        } else {
            decimal(&subscriptions::fixture::quantity(p, sl.start))?
        };
        let cost = rating::rate(&p.price, &q)?;
        let line = Line::new(&p.price, q, cost);
        if p.price["cadence"] == "one_time" {
            return Ok((line, None));
        }
        let days = (cal.date(sl.end)? - cal.date(sl.start)?).num_days();
        let cycle_days = (cal.date(hi)? - cal.date(lo)?).num_days();
        let served = sl.reduction.as_ref().map_or_else(
            || Amount::from_integer(days.into()),
            |r| r.served_days.clone(),
        );
        return Ok((
            line.prorate(served / num_bigint::BigInt::from(cycle_days))?,
            None,
        ));
    }
    let (q, cost, basis) = if p.fixed() {
        let charge = ledger::fixed_charge_details(cal, p, sl.start, sl.end, (lo, hi))?;
        let basis =
            (!charge.tier_spans.is_empty()).then_some(lines::TierBasis::Arrears(charge.tier_spans));
        (charge.quantity, charge.cost, basis)
    } else {
        let mut q = Amount::default();
        let mut cost = Amount::default();
        let mut covered = Amount::default();
        let mut waived = Amount::default();
        let from = cal.days(sl.start, 0)?;
        for charge in charges
            .iter()
            .filter(|c| c.interval_id == p.id && c.day >= from && c.day < sl.end)
        {
            q += charge.uncovered_quantity();
            cost += charge.uncovered();
            covered += &charge.covered;
            waived += &charge.waived;
        }
        if covered != Amount::default() || waived != Amount::default() {
            billing[&p.id] = json!({"license_allocation_applied":display(&covered),
                "license_allocation_overage":display(&waived)});
        }
        (q, cost, None)
    };
    let line = if p.trial {
        Line::new(&p.price, q, cost)
    } else {
        ledger::service_line(cal, p, sl.start, sl.end, q, cost)?
    };
    Ok((line, basis))
}

// The shared trial cap applies once across all usage, including prices
// that would not qualify for an ordinary cross-cadence amount discount.
fn apply_trial(costs: &Value, plan: &Value, rated: &mut [Line], doc: &mut Value) -> Result<Value> {
    let total: Amount = rated.iter().map(|line| &line.subtotal).sum();
    let discount = subscriptions::billing::trial_discount(costs, plan, &total)?;
    let mut term = json!({"id":"trial","is_invoice_level":true,"filters":[],"applies_to_price_ids":[],"reason":"Trial","replaces_adjustment_id":null});
    let (kind, public) = if let Some(cap) = discount.maximum {
        term["amount_discount"] = json!(display(&cap));
        (
            "amount_discount",
            json!({"discount_type":"trial","trial_amount_discount":display(&cap)}),
        )
    } else {
        term["percentage_discount"] = json!(1);
        (
            "percentage_discount",
            json!({"discount_type":"trial","trial_percentage_discount":1}),
        )
    };
    term["adjustment_type"] = json!(kind);
    doc["discounts"] = json!([public]);
    for line in rated {
        let effect = -(&line.subtotal * &discount.fraction);
        line.adjusted_subtotal += &effect;
        line.effects.push((kind.into(), effect));
    }
    Ok(term)
}

pub(super) struct Expected {
    pub doc: Value,
    pub settings: Value,
}
pub(super) struct Crossing {
    pub threshold: Amount,
    pub increment: Amount,
    pub candidate: Expected,
    pub capped_by: Option<String>,
}
pub(super) struct Schedule<'a> {
    state: &'a State,
    stage: Stage,
    as_of: Instant,
    s: &'a Subscription,
    cfg: &'a Config<'a>,
    cal: Calendar,
    charges: Vec<licenses::Charge>,
    customer: Value,
    pub groups: Groups<'a>,
}
impl<'a> Schedule<'a> {
    pub fn new(state: &'a State, s: &'a Subscription, cfg: &'a Config) -> Result<Self> {
        Self::at(state, s, cfg, state.now(), Stage::Invoice)
    }

    fn at(
        state: &'a State,
        s: &'a Subscription,
        cfg: &'a Config,
        as_of: Instant,
        stage: Stage,
    ) -> Result<Self> {
        let cal = Calendar::new(&s.zone)?;
        let customer = customers::resolve(state, Some(id(&s.customer)), None).context("payer")?;
        let charges = if as_of >= s.start()
            && s.intervals
                .iter()
                .any(|p| p.price["price_type"] == "usage_price")
        {
            let end = as_of
                .checked_add_signed(TimeDelta::nanoseconds(1))
                .context("clock")?;
            if cfg.definitions.get("metric_synthetic").is_none()
                && s.intervals
                    .iter()
                    .any(|p| p.price["billable_metric"]["id"] == "metric_synthetic")
            {
                let mut definitions = cfg.definitions.clone();
                definitions["metric_synthetic"] =
                    json!({"id":"metric_synthetic","sql":"SELECT COUNT(*) FROM events"});
                licenses::through(state, s, &definitions, end, stage)?
            } else {
                licenses::through(state, s, cfg.definitions, end, stage)?
            }
        } else {
            vec![]
        };
        let groups = groups(s, &cal, as_of)?;
        Ok(Self {
            stage,
            as_of,
            cal,
            customer,
            charges,
            groups,
            state,
            s,
            cfg,
        })
    }
    // A shortened advance interval changes a draft. For an issued line
    // compare both timelines on the billed dates, as a credit note handles
    // unused service separately. Other changes still reach the diff.
    pub fn compare_finalized(
        &self,
        slot: (Instant, Instant, bool),
        group: &[Slice],
        doc: &Value,
        projected: Option<&Prefixes>,
    ) -> Result<Expected> {
        let mut basis = group.to_vec();
        for sl in basis.iter_mut().filter(|sl| sl.advance()) {
            // Reductions after opening are handled by notes on these
            // invoices. Compare the original charge on both timelines.
            sl.reduction = None;
            sl.rated_cutoff = None;
            let suffix = format!("_{}", sl.p.id);
            if let Some(line) = array(&doc["line_items"])
                .iter()
                .find(|line| id(line).ends_with(&suffix) && line["start_date"] == json!(sl.start))
            {
                sl.end = sl.end.max(instant(&line["end_date"])?);
            }
        }
        self.render(slot, &basis, false, projected)
    }
    pub fn render(
        &self,
        k: (Instant, Instant, bool),
        group: &[Slice],
        partial: bool,
        projected: Option<&Prefixes>,
    ) -> Result<Expected> {
        let (target, phase, trial) = k;
        let s = self.s;
        let now = self.as_of;
        let at = if partial { now } else { target };
        let assignment = &s.assignments[s.index(phase)];
        let settings = &assignment.settings;
        let auto = settings["auto_issuance"]
            .as_bool()
            .or(self.customer["auto_issuance"].as_bool())
            .or(self.cfg.settings["auto_issuance"].as_bool())
            .unwrap_or(true);
        let mut doc = draft("upcoming", now, at, &self.customer, &s.currency, settings);
        doc["invoice_source"] = json!(if partial { "partial" } else { "subscription" });
        doc["subscription"] = json!({"id":s.id});
        doc["billing_entity_id"] = s.billing_entity_id.clone();
        doc["memo"] = self
            .cfg
            .memo(self.state, &doc, &settings["default_invoice_memo"]);
        let mut advance_basis = json!({});
        // Freeze facts absent from the HTTP line before they are lost to
        // rounding or a later usage correction. Keys are price interval IDs.
        let mut billing = json!({});
        let mut raw = vec![];
        let mut services = vec![];
        let mut prices = vec![];
        let mut included = vec![];
        for sl in group {
            if partial && (sl.advance() || sl.p.fixed()) {
                continue;
            }
            let (line, service) = if rated_advance(&sl.p.price) {
                let (line, service) = RatedService::charge(
                    &self.cal,
                    sl.p,
                    sl.start,
                    sl.end,
                    sl.increase.as_ref(),
                    sl.rated_cutoff,
                    &mut advance_basis[&sl.p.id],
                )?;
                (line, Some(lines::TierBasis::Advance(service)))
            } else {
                rate(sl, &self.cal, &self.charges, &mut billing)?
            };
            services.push(service);
            if let Some(reduction) = &sl.reduction {
                // Freeze the actual billed denominator through issue. A
                // cancellation can predate any of the draft's reductions.
                let unit_days = &line.quantity * &reduction.served_days;
                advance_basis[&sl.p.id] = json!({
                    "units":display(&(&line.quantity * &reduction.remaining)),
                    "unit_days":display(&unit_days)
                });
            }
            raw.push(line);
            prices.push(sl.p.clone());
            included.push(sl);
        }
        let usage = prices.iter().any(|p| !p.fixed());
        let eligible = if usage && !partial {
            at.checked_add_signed(self.cfg.grace).context("grace")?
        } else {
            at
        };
        timing(&mut doc, eligible, auto);
        let mut terms = vec![];
        for a in s
            .intervals
            .iter()
            .filter(|a| !trial && !a.adjustment.is_null() && applies_on_invoice(a, &prices, target))
        {
            let term = &a.adjustment;
            let kind = term["adjustment_type"].as_str().context("kind")?;
            if (partial
                || included
                    .iter()
                    .all(|l| l.end < l.cycle.1 && l.p.end != Some(l.end)))
                && matches!(kind, "amount_discount" | "minimum" | "maximum")
            {
                continue;
            }
            if kind == "amount_discount"
                && a.start < target
                && included.iter().all(|l| l.advance() && l.cycle.0 < target)
            {
                continue;
            }
            let mut term = term.clone();
            if kind != "percentage_discount" {
                // In mixed renewal bills, the new advance fee belongs to the
                // next window. Bounds on closing usage exclude that fee and
                // any usage completely covered by a personal allocation.
                let mut targets = vec![];
                for (sl, line) in included.iter().zip(&raw).filter(|(sl, _)| a.applies(sl.p)) {
                    if kind == "minimum"
                        && !sl.p.fixed()
                        && line.quantity == Amount::default()
                        && self.charges.iter().any(|c| {
                            c.interval_id == sl.p.id
                                && c.day >= sl.start
                                && c.day < sl.end
                                && c.gross > Amount::default()
                        })
                    {
                        continue;
                    }
                    targets.push(*sl);
                }
                if targets.iter().any(|l| !l.advance()) {
                    targets.retain(|l| !l.advance());
                }
                if targets.is_empty() || kind == "minimum" && !usage {
                    continue;
                }
                term["applies_to_price_ids"] =
                    json!(targets.iter().map(|l| &l.p.price["id"]).collect::<Vec<_>>());
            }
            if term["is_invoice_level"] == true {
                if let Some(discount) = kind.strip_suffix("_discount") {
                    if discount != "usage" {
                        let mut d = term.clone();
                        d["discount_type"] = json!(discount);
                        doc["discounts"].as_array_mut().unwrap().push(d);
                    }
                } else {
                    doc[kind] = term.clone();
                    let field = format!("{kind}_amount");
                    doc[&field] = term[&field].clone();
                }
            }
            terms.push(term.clone());
        }
        let mut rated = rating::adjust(raw, &terms)?;
        if trial {
            terms.push(apply_trial(
                self.cfg.costs,
                &assignment.plan,
                &mut rated,
                &mut doc,
            )?);
        }
        doc["discount"] = doc["discounts"][0].clone();
        let mut items = vec![];
        let mut closing_credits = json!({});
        let mut intermediate_credits = json!({});
        let mut rounding = lines::ArrearsRounding::default();
        let mut advance_total = Amount::default();
        let mut postings = json!({});
        for ((sl, line), service) in included.into_iter().zip(rated).zip(services) {
            let mut item = lines::base(
                &sl.p.id,
                &sl.p.price,
                sl.start,
                if partial { at } else { sl.end },
                &sl.p.options,
            );
            let credits =
                credits(self.state, s, sl, self.stage)?.min(line.adjusted_subtotal.clone());
            let prior = previous(self.state, s, sl, at, projected)?;
            let (charge, mut net) = lines::amounts(
                &mut item,
                &line,
                &terms,
                &credits,
                (!sl.advance()).then_some(&mut rounding),
                service.as_ref(),
            )?;
            if line.price["conversion_rate_config"]["conversion_rate_type"] == "tiered" {
                let residual = &line.adjusted_subtotal - &credits;
                if residual > Amount::default() {
                    billing[&sl.p.id]["conversion_rate"] = json!(display(&(&net / residual)));
                }
            }
            if lines::unconverted_advance(line.price) {
                lines::advance_posting(
                    &item,
                    &line,
                    service.as_ref(),
                    &mut advance_total,
                    &mut postings,
                )?;
            }
            if !sl.advance() && prior != Amount::default() {
                // Apply the allocated cents to this interval alone. Any
                // excess must be credited on the original source charge.
                let billed = lines::round(&prior)?;
                let applied = charge.min(billed);
                item["partially_invoiced_amount"] = json!(money(applied));
                item["amount"] = json!(money(charge - applied));
                net = (net - decimal(&item["partially_invoiced_amount"])?).max(Amount::default());
                if billed > applied {
                    closing_credits[&sl.p.id] = json!(money(billed - applied));
                    if !partial && !sl.final_cut(at) {
                        intermediate_credits[&sl.p.id] = json!(true);
                    }
                }
            }
            billing[&sl.p.id]["amount"] = json!(display(&net));
            items.push(item);
        }
        doc["line_items"] = Value::Array(items);
        let mut settings = json!({"slot":k,"net_terms":settings["net_terms"],"threshold":settings["invoicing_threshold"],"advance_basis":advance_basis,
            "inherit_memo":settings["default_invoice_memo"].is_null(),
            "closing_credits":closing_credits,"intermediate_credits":intermediate_credits,"line_billing":billing});
        if !postings.as_object().unwrap().is_empty() {
            settings["advance_postings"] = postings;
        }
        if advance_total != Amount::default() {
            settings["advance_total"] = json!([
                advance_total.numer().to_string(),
                advance_total.denom().to_string()
            ]);
        }
        lines::draft_totals(&mut doc, &settings)?;
        doc["is_payable_now"] = json!(
            !usage
                && prices
                    .iter()
                    .all(|p| p.price["billing_mode"] == "in_advance")
                && at <= now
                && number(&doc["total"])? > Decimal::ZERO
        );
        Ok(Expected { doc, settings })
    }
    fn usage_prefix(&self, projected: &Prefixes) -> Result<Option<Expected>> {
        let now = self.as_of;
        // Rate each active prefix at its own parent invoice date so
        // adjustments and prior amounts stay local to that billing cycle.
        // Combine the results before testing the subscription threshold.
        let mut combined: Option<Expected> = None;
        for (&slot, group) in &self.groups {
            if slot.0 <= now || slot.2 {
                continue;
            }
            let active: Vec<_> = group
                .iter()
                .filter(|sl| !sl.advance() && !sl.p.fixed() && sl.start <= now && now < sl.end)
                .cloned()
                .collect();
            if active.is_empty() {
                continue;
            }
            let part = self.render(slot, &active, true, Some(projected))?;
            if let Some(expected) = &mut combined {
                for key in ["closing_credits", "line_billing"] {
                    expected.settings[key]
                        .as_object_mut()
                        .context("partial settings")?
                        .extend(
                            part.settings[key]
                                .as_object()
                                .context("partial settings")?
                                .clone(),
                        );
                }
                expected.doc["line_items"]
                    .as_array_mut()
                    .context("lines")?
                    .extend_from_slice(array(&part.doc["line_items"]));
                let discounts = expected.doc["discounts"]
                    .as_array_mut()
                    .context("discounts")?;
                for d in array(&part.doc["discounts"]) {
                    if !discounts.contains(d) {
                        discounts.push(d.clone());
                    }
                }
                expected.doc["discount"] = expected.doc["discounts"][0].clone();
            } else {
                combined = Some(part);
            }
        }
        Ok(combined)
    }

    // A credit may depend on a regular charge that is still in grace.
    // Re-rate only the affected lines through the original crossing.
    // Later usage belongs to another partial or to the parent invoice.
    pub fn rebase_partial(
        &self,
        projected: &Prefixes,
        doc: &Value,
        settings: &Value,
    ) -> Result<Option<Expected>> {
        let Some(credits) = settings["closing_credits"]
            .as_object()
            .filter(|c| !c.is_empty())
        else {
            return Ok(None);
        };
        let prefix = format!("{}_", id(doc));
        let mut changed = Vec::new();
        for (index, line) in array(&doc["line_items"]).iter().enumerate() {
            let Some(interval) = id(line).strip_prefix(&prefix) else {
                continue;
            };
            let Some(credit) = credits.get(interval) else {
                continue;
            };
            let key = (interval.to_owned(), instant(&line["start_date"])?);
            let prior = projected.0.get(&key).cloned().unwrap_or_default();
            if prior != decimal(&line["partially_invoiced_amount"])? + decimal(credit)? {
                changed.push((index, interval));
            }
        }
        if changed.is_empty() {
            return Ok(None);
        }
        let at = instant(&doc["invoice_date"])?;
        let mut revised = Expected {
            doc: doc.clone(),
            settings: settings.clone(),
        };
        for (index, interval) in changed {
            let start = instant(&doc["line_items"][index]["start_date"])?;
            let cut = self
                .groups
                .iter()
                .rev()
                .filter(|(slot, _)| slot.0 <= at)
                .flat_map(|(_, group)| group)
                .find(|sl| sl.p.id == interval && sl.start == start)
                .map_or(start, |sl| sl.end);
            let view = crossing_view(self.state, settings, cut, at)?;
            let historical = Schedule::at(
                view.as_ref().unwrap_or(self.state),
                self.s,
                self.cfg,
                at,
                self.stage,
            )?;
            let current = historical.usage_prefix(projected)?;
            let credits = revised.settings["closing_credits"]
                .as_object_mut()
                .context("credits")?;
            credits.remove(interval);
            if let Some(current) = &current
                && let Some(line) = array(&current.doc["line_items"])
                    .iter()
                    .find(|l| id(l) == interval)
            {
                let mut line = line.clone();
                line["id"] = doc["line_items"][index]["id"].clone();
                revised.doc["line_items"][index] = line;
                if let Some(credit) = current.settings["closing_credits"].get(interval) {
                    credits.insert(interval.to_owned(), credit.clone());
                }
                revised.settings["line_billing"][interval] =
                    current.settings["line_billing"][interval].clone();
            }
        }
        lines::totals(&mut revised.doc)?;
        Ok(Some(revised))
    }

    pub fn partial(&self, projected: &Prefixes) -> Result<Option<Crossing>> {
        let now = self.as_of;
        if !self.s.active(now) {
            return Ok(None);
        }
        let setting = &self.s.assignments[self.s.index(now)].settings["invoicing_threshold"];
        if setting.is_null() {
            return Ok(None);
        }
        let threshold = decimal(setting)?;
        ensure!(threshold > Amount::default());
        let Some(mut expected) = self.usage_prefix(projected)? else {
            return Ok(None);
        };
        lines::totals(&mut expected.doc)?;
        // The trigger is the net change across prices, even though a
        // reversal will be posted on an earlier invoice at issuance.
        let mut increment = lines::signed(&expected.doc["total"])?;
        for credit in expected.settings["closing_credits"]
            .as_object()
            .context("credits")?
            .values()
        {
            increment -= decimal(credit)?;
        }
        if increment < threshold {
            return Ok(None);
        }
        let mut partials = self
            .state
            .resources
            .iter()
            .filter(|(name, d)| {
                name.starts_with(PREFIX)
                    && d["customer"]["id"] == self.customer["id"]
                    && d["invoice_source"] == "partial"
                    && d["service_period_start"] == expected.doc["service_period_start"]
            })
            .map(|(_, doc)| (doc["created_at"].as_str(), id(doc)))
            .collect::<Vec<_>>();
        let capped_by = if partials.len() >= 150 {
            partials.sort_unstable();
            partials.last().map(|(_, id)| id.to_string())
        } else {
            None
        };
        // Show all current fixed prices as well. They are settled by their
        // regular invoice and never contribute to a threshold trigger.
        for p in self
            .s
            .intervals
            .iter()
            .filter(|p| p.contains(now) && p.fixed() && p.price["credit_allocation"].is_null())
        {
            let mut item = lines::base(
                &p.id,
                &p.price,
                p.start.max(instant(&expected.doc["service_period_start"])?),
                now,
                &p.options,
            );
            let line = Line::new(&p.price, Amount::default(), Amount::default());
            lines::amounts(&mut item, &line, &[], &Amount::default(), None, None)?;
            expected.doc["line_items"]
                .as_array_mut()
                .unwrap()
                .push(item);
        }
        expected.settings["slot"] = Value::Null;
        if expected.settings["closing_credits"]
            .as_object()
            .is_some_and(|c| !c.is_empty())
        {
            expected.settings["report_sequence"] =
                json!(self.state.resources.get("events.sequence"));
        }
        Ok(Some(Crossing {
            threshold,
            increment,
            candidate: expected,
            capped_by,
        }))
    }
}

// Reports received after this crossing can have the very same timestamp.
// Replay corrections and late reports belonging to the source cut, but
// leave new reports in the next window for their own threshold invoice.
fn crossing_view(
    state: &State,
    settings: &Value,
    cut: Instant,
    at: Instant,
) -> Result<Option<State>> {
    let Some(sequence) = settings["report_sequence"].as_u64() else {
        return Ok(None);
    };
    let later = |key: &str, report: &Value| {
        (key.starts_with("events.original.") || key.starts_with("events.staged."))
            && report["sequence"].as_u64().is_some_and(|n| n > sequence)
            && crate::events::occurrence(&report["body"]).is_some_and(|t| cut <= t && t <= at)
    };
    if !state.resources.iter().any(|(k, r)| later(k, r)) {
        return Ok(None);
    }
    let mut view: State = serde_json::from_slice(&serde_json::to_vec(state)?)?;
    view.resources.retain(|k, r| !later(k, r));
    Ok(Some(view))
}

/// Reuse invoice rating, including proration, licenses, adjustments, ledger
/// offsets and conversion. Evaluate the regular cuts without partial offsets.
pub(crate) fn alert_total(
    state: &State,
    sub: &Subscription,
    providers: &BTreeMap<String, Value>,
    (lo, hi): (Instant, Instant),
) -> Result<Amount> {
    let grace = BTreeMap::new();
    let cfg = Config::new(providers, &grace);
    let schedule = Schedule::at(state, sub, &cfg, state.now(), Stage::Alert)?;
    let mut total = Amount::default();
    let mut prior = Prefixes::default();
    for (&slot, group) in &schedule.groups {
        let slices: Vec<_> = group
            .iter()
            .filter(|sl| {
                if sl.advance() {
                    slot.0 >= lo && slot.0 < hi && slot.0 <= state.now()
                } else {
                    sl.end >= lo
                        && sl.end <= hi
                        && sl.start <= state.now()
                        && (sl.end > lo || !sl.final_cut(slot.0))
                }
            })
            .cloned()
            .collect();
        if slices.is_empty() {
            continue;
        }
        let doc = schedule.render(slot, &slices, false, Some(&prior))?.doc;
        for (sl, l) in slices.iter().zip(array(&doc["line_items"])) {
            let cumulative =
                lines::signed(&l["amount"])? + decimal(&l["partially_invoiced_amount"])?;
            if sl.advance() {
                total += cumulative;
            } else {
                let key = (sl.p.id.clone(), sl.start);
                let before = prior.0.insert(key, cumulative.clone()).unwrap_or_default();
                if sl.end > lo {
                    total += cumulative - before;
                }
            }
        }
    }
    Ok(total)
}
