//! A mid-cycle decrease changes the service owed on earlier charges.
//! Compare the whole corrected window once, even if an edit moves several
//! transitions. A supplemental invoice restores value, never extra seats.
use super::*;
use subscriptions::{
    billing::advance_service,
    fixture::{self, Basis, Credit},
};

impl InvoiceDiff {
    pub(super) fn reconcile_advance(
        &mut self,
        state: &mut State,
        sub: &Subscription,
        cuts: &[(&Interval, Instant)],
        cfg: &Config,
    ) -> Result<()> {
        if cuts.is_empty() && self.void.is_empty() {
            return Ok(());
        }
        let cal = Calendar::new(&sub.zone)?;
        let customer = customers::resolve(state, Some(id(&sub.customer)), None).context("payer")?;
        let reference =
            json!({"id":customer["id"],"external_customer_id":customer["external_customer_id"]});
        let mut linked: BTreeMap<&str, Vec<&Value>> = BTreeMap::new();
        for (k, doc) in &state.resources {
            if k.starts_with(PREFIX)
                && doc["subscription"]["id"] == sub.id
                && doc["status"] != "void"
                && let Some(root) = state
                    .resources
                    .get(&meta(id(doc)))
                    .and_then(|m| m["correction_for"].as_str())
            {
                linked.entry(root).or_default().push(doc);
            }
        }
        // Replacing a whole invoice also replaces any separately billed
        // restorations. A settled restoration prevents an unpaid replacement.
        let mut void = vec![];
        for doc in &self.void {
            for line in array(&doc["line_items"]) {
                for extra in linked.remove(id(line)).unwrap_or_default() {
                    match extra["status"].as_str() {
                        Some("draft") => self.remove.push(id(extra).into()),
                        Some("issued") => void.push(extra.clone()),
                        _ => anyhow::bail!("settled advance correction"),
                    }
                }
            }
        }
        self.void.extend(void);

        let mut seen = std::collections::BTreeSet::new();
        let mut credits = vec![];
        for &(p, at) in cuts {
            // Future cuts reach the diff only to validate requests that
            // forbid credits. Evaluate each such cutoff without posting.
            let guard = at > state.now();
            for (doc, line) in fixture::invoice_lines(state, &sub.id, p, at) {
                if !fixture::finalized(doc)
                    || self.void.iter().any(|v| id(v) == id(doc))
                    || instant(&line["start_date"])? == at && !fixture::rated_advance(&p.price)
                    || !guard && !seen.insert(id(line))
                {
                    continue;
                }
                let basis = Basis::new(state, &self.notes, doc, line, p)?;
                let Some(mut delta) =
                    Adjustment::compute(&cal, p, at, at.max(state.now()), &basis)?
                else {
                    continue;
                };
                let mut bases = vec![];
                let mut pending = None;
                for &extra in linked.get(id(line)).into_iter().flatten() {
                    if extra["status"] == "draft" {
                        pending = Some(extra);
                        continue;
                    }
                    let item = &extra["line_items"][0];
                    let other = Basis::new(state, &self.notes, extra, item, p)?;
                    delta.include(&other)?;
                    bases.push(other);
                }
                if guard {
                    ensure!(delta.net <= Decimal::ZERO, "scheduled credit disabled");
                    continue;
                }
                if let Some(cap) = delta.bulk_cap.take() {
                    self.bulk_caps.push((id(doc).into(), p.id.clone(), cap));
                }
                // A rewrite can restore seats while reducing or preserving the
                // net charge. Remember the basis even when no supplement posts.
                self.reconciled_lines
                    .push((id(doc).into(), id(line).into()));
                if delta.net < Decimal::ZERO {
                    let mut expected = delta.supplement(state, sub, &customer, cfg)?;
                    if let Some(old) = pending {
                        expected.doc["invoice_date"] = old["invoice_date"].clone();
                        preserve(&mut expected, old, &state.resources[&meta(id(old))])?;
                        self.revise.push(expected);
                    } else {
                        self.create.push(expected);
                    }
                    continue;
                }
                if let Some(old) = pending {
                    self.remove.push(id(old).into());
                }
                // Credit the supplemental bills first. They restore value
                // without adding units to the original charge.
                bases.push(basis);
                for b in bases {
                    if let Some(credit) = delta.credit(&b, &credits)? {
                        credits.push(credit);
                    }
                }
            }
        }
        let mut notes = Vec::new();
        fixture::append_credits(state, sub, &reference, &mut notes, credits)?;
        self.add_credits(state, &notes)
    }
}

struct Adjustment<'a> {
    p: &'a Interval,
    root: &'a Value,
    at: Instant,
    until: Instant,
    removed: Amount,
    bulk_cap: Option<Amount>,
    net: Decimal,
    gross: Decimal,
}

impl<'a> Adjustment<'a> {
    fn compute(
        cal: &Calendar,
        p: &'a Interval,
        at: Instant,
        now: Instant,
        basis: &Basis<'a>,
    ) -> Result<Option<Self>> {
        let root = basis.line;
        let start = instant(&root["start_date"])?;
        let end = instant(&root["end_date"])?;
        let until = p.end.filter(|t| *t <= now).map_or(end, |t| t.min(end));
        let mut bulk_cap = None;
        let (billed, retained, surviving) = if let Some(rated) = basis.rated_basis {
            // Frozen value-days account for prior reductions already reflected
            // in a draft before it issued. Subsequent notes are deducted below.
            let lower = decimal(&rated["lower"])?;
            let upper = match rated.get("opening_cap").or_else(|| rated.get("upper")) {
                Some(upper) => decimal(upper)?,
                None => &lower + &basis.opening,
            };
            let service = RatedService::new(cal, p, start, until, lower, upper, Some(now))?;
            if start == now && p.price["model_type"] == "bulk" {
                bulk_cap = Some(service.final_quantity().clone());
            }
            (
                decimal(&rated["value_days"])?,
                service.value_days(&p.price)?,
                service.remaining,
            )
        } else {
            let service = advance_service(cal, p, start, until, now)?;
            let days = (cal.date(end)? - cal.date(start)?).num_days();
            let billed = match &basis.unit_days {
                Some(days) => days.clone(),
                None => decimal(&root["quantity"])? * num_bigint::BigInt::from(days),
            };
            (
                billed,
                &basis.opening * service.served_days,
                &basis.opening * service.remaining,
            )
        };
        if billed <= Amount::default() {
            return Ok(None);
        }
        let unused = (&billed - retained) / &billed;
        // A date-only change can add a credit without removing another seat.
        let removed = if p.end == Some(until) && until <= now {
            surviving
        } else {
            (&basis.available_units - surviving).max(Amount::default())
        };
        // Round the cumulative reversal before subtracting actual posted cents.
        let net =
            lines::round(&(decimal(&root["amount"])? * &unused))? - lines::round(&basis.credited)?;
        let gross = lines::round(&(decimal(&root["subtotal"])? * &unused))?
            - lines::round(&basis.credited_subtotal)?;
        Ok(Some(Self {
            p,
            root,
            at,
            until,
            removed,
            bulk_cap,
            net,
            gross,
        }))
    }

    fn include(&mut self, other: &Basis) -> Result<()> {
        self.net = self
            .net
            .checked_add(number(&other.line["amount"])? - lines::round(&other.credited)?)
            .context("net correction")?;
        self.gross = self
            .gross
            .checked_add(number(&other.line["subtotal"])? - lines::round(&other.credited_subtotal)?)
            .context("gross correction")?;
        Ok(())
    }

    fn supplement(
        &self,
        state: &State,
        sub: &Subscription,
        customer: &Value,
        cfg: &Config,
    ) -> Result<Expected> {
        let now = state.now();
        let settings = &sub.assignments[sub.index(instant(&self.root["start_date"])?)].settings;
        let auto = settings["auto_issuance"]
            .as_bool()
            .or(customer["auto_issuance"].as_bool())
            .or(cfg.settings["auto_issuance"].as_bool())
            .unwrap_or(true);
        let mut doc = draft("upcoming", now, now, customer, &sub.currency, settings);
        timing(&mut doc, now, auto);
        doc["invoice_source"] = json!("subscription");
        doc["subscription"] = json!({"id":sub.id});
        doc["billing_entity_id"] = sub.billing_entity_id.clone();
        doc["memo"] = cfg.memo(state, &doc, &settings["default_invoice_memo"]);
        doc["is_payable_now"] = json!(true);
        let mut item = lines::base(
            "correction",
            &self.p.price,
            self.at,
            self.until,
            &self.p.options,
        );
        item["quantity"] = json!(1);
        item["amount"] = json!(money(-self.net));
        item["adjusted_subtotal"] = item["amount"].clone();
        item["subtotal"] = json!(money((-self.gross).max(Decimal::ZERO)));
        item["credits_applied"] = json!("0.00");
        item["partially_invoiced_amount"] = json!("0.00");
        item["sub_line_items"] = json!([]);
        item["adjustments"] = json!([]);
        doc["line_items"] = json!([item]);
        lines::totals(&mut doc)?;
        Ok(Expected {
            doc,
            settings: json!({"correction_for":id(self.root),"net_terms":settings["net_terms"],
                "inherit_memo":settings["default_invoice_memo"].is_null()}),
        })
    }

    fn credit(&mut self, b: &Basis, prior: &[Credit]) -> Result<Option<Credit>> {
        let posted: Decimal = prior
            .iter()
            .filter(|c| c.invoice == b.invoice["id"])
            .map(|c| c.amount)
            .sum();
        let amount = self
            .net
            .min(lines::round(&b.limit)?)
            .min(lines::round(&b.invoice_left)? - posted);
        if amount <= Decimal::ZERO {
            return Ok(None);
        }
        let subtotal = self
            .gross
            .min(number(&b.line["subtotal"])? - lines::round(&b.credited_subtotal)?)
            .max(Decimal::ZERO);
        let from = self.at.max(instant(&b.line["start_date"])?);
        let quantity = if id(b.line) == id(self.root) {
            rating::number(&self.removed)?
        } else {
            b.line["quantity"].clone()
        };
        let item = json!({"id":b.line["id"],"name":b.line["name"],"item_id":b.line["price"]["item"]["id"],
            "amount":money(amount),"subtotal":money(subtotal),"quantity":quantity,
            "discounts":[],"tax_amounts":[],"start_time_inclusive":from,"end_time_exclusive":b.line["end_date"]});
        self.net -= amount;
        self.gross -= subtotal;
        Ok(Some(Credit {
            invoice: b.invoice["id"].clone(),
            amount,
            items: vec![item],
        }))
    }
}
