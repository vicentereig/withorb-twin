mod advance;
mod closing;
use super::*;
pub(super) use closing::{PendingSource, billed};
use recurring::{Expected, Schedule};

/// An invoice slot is a subscription, invoice instant, phase and trial flag.
/// Compare old and new terms over the *same* reports. An event correction
/// alone must never replace a finalized invoice.
#[derive(Default)]
pub struct InvoiceDiff {
    create: Vec<Expected>,
    // Captured at evaluation, published only when applying the accepted diff.
    crossing: Option<(Subscription, Amount, Amount, Option<String>)>,
    revise: Vec<Expected>,
    remove: Vec<String>,
    void: Vec<Value>,
    notes: Vec<Value>,
    // Per-line adjustment shares stay private until the projected notes commit.
    note_effects: BTreeMap<String, Value>,
    lookahead: Vec<Value>,
    wake: Option<Instant>,
    supplement: bool,
    retire: Vec<String>,
    // Invoice and line IDs whose current service no longer follows posted seat counts.
    reconciled_lines: Vec<(String, String)>,
    // A replacement transition at the purchase instant hides the previous
    // cut from the timeline. Preserve the remaining bulk price on each line.
    bulk_caps: Vec<(String, String, Amount)>,
}

fn bind(doc: &mut Value, i: &str) {
    doc["id"] = json!(i);
    doc["invoice_number"] = json!(format!("TEST-{i}"));
    for line in doc["line_items"].as_array_mut().unwrap() {
        line["id"] = json!(format!("{i}_{}", id(line)));
    }
}

fn preserve(expected: &mut Expected, old: &Value, settings: &Value) -> Result<()> {
    let doc = &mut expected.doc;
    bind(doc, id(old));
    for field in [
        "metadata",
        "created_at",
        "invoice_number",
        "issue_failed_at",
    ] {
        doc[field] = old[field].clone();
    }
    if settings["override_collection"] == true {
        doc["auto_collection"] = old["auto_collection"].clone();
    }
    if let Some(fields) = settings.as_object() {
        for (k, v) in fields {
            if !matches!(
                k.as_str(),
                "advance_basis"
                    | "inherit_memo"
                    | "advance_total"
                    | "advance_postings"
                    | "closing_credits"
                    | "intermediate_credits"
            ) && (k != "net_terms" || settings["override_terms"] == true)
            {
                expected.settings[k] = v.clone();
            }
        }
    }
    for line in array(&old["line_items"])
        .iter()
        .filter(|l| id(l).starts_with("manual_"))
    {
        doc["line_items"].as_array_mut().unwrap().push(line.clone());
    }
    lines::draft_totals(doc, &expected.settings)
}

impl InvoiceDiff {
    pub fn project(
        state: &mut State,
        before: Option<&Subscription>,
        sub: &Subscription,
        row: &Value,
        cfg: &Config,
        allowed: bool,
    ) -> Result<Self> {
        let owner = id(&sub.customer);
        let mut projected: State;
        let inputs = if state
            .resources
            .contains_key(&format!("ledger.book.{owner}"))
            && sub
                .intervals
                .iter()
                .any(|p| p.price["billing_mode"] == "in_arrear")
        {
            projected = serde_json::from_slice(&serde_json::to_vec(state)?)?;
            projected
                .resources
                .insert(format!("{}{}", subscriptions::PREFIX, sub.id), json!(sub));
            ledger::replay_terms(&mut projected, cfg.reports, cfg.definitions, Some(owner))?;
            &projected
        } else {
            &*state
        };
        let mut diff = Self::compare(inputs, sub, cfg, before.map(|old| (old, &*state)))?;
        if before.is_some() {
            diff.correct_partials(state, sub)?;
        }
        let mut cuts = Vec::new();
        let changes = subscriptions::fixture::project_checked(
            state,
            before,
            sub,
            row,
            allowed,
            Some(&mut cuts),
        )?;
        for inv in array(&changes["created_invoices"]) {
            let at = instant(&inv["invoice_date"])?;
            if at < state.now() || at == state.now() && !diff.supplement {
                continue;
            }
            let mut extra = inv.clone();
            let mut settings = json!({"net_terms":row["net_terms"]});
            if extra["memo"].is_null() {
                extra["memo"] = cfg.memo(state, &extra, &Value::Null);
                settings["inherit_memo"] = json!(true);
            }
            let prefix = format!("{}_", id(inv));
            for line in extra["line_items"].as_array_mut().context("lines")? {
                let interval = id(line)
                    .strip_prefix(&prefix)
                    .context("interval")?
                    .to_owned();
                if subscriptions::fixture::rated_advance(&line["price"]) {
                    let p = sub
                        .intervals
                        .iter()
                        .find(|p| p.id == interval)
                        .context("advance interval")?;
                    let cal = Calendar::new(&sub.zone)?;
                    let old = before.and_then(|s| s.intervals.iter().find(|q| q.id == p.id));
                    let (from, to) = subscriptions::fixture::projected_quantities(
                        &cal,
                        p,
                        old,
                        at,
                        state.now(),
                    )?;
                    let (rated, service) = RatedService::charge(
                        &cal,
                        p,
                        at,
                        instant(&line["end_date"])?,
                        Some(&(to - from)),
                        None,
                        &mut settings["advance_basis"][&interval],
                    )?;
                    line["sub_line_items"] = json!(lines::tiers(
                        &rated,
                        Some(&lines::TierBasis::Advance(service)),
                        None,
                    )?);
                }
                if at == state.now() {
                    line["id"] = json!(interval);
                }
            }
            if at > state.now() {
                diff.lookahead.push(extra);
            } else {
                diff.create.push(Expected {
                    doc: extra,
                    settings,
                });
            }
        }
        diff.add_credits(state, array(&changes["created_credit_notes"]))?;
        // A cancellation or switch at purchase removes the entire interval.
        // Its issued lines still need a credit for zero days of service.
        let removed = before
            .into_iter()
            .flat_map(|b| &b.intervals)
            .filter(|p| {
                p.start == state.now()
                    && subscriptions::fixture::rated_advance(&p.price)
                    && !sub.intervals.iter().any(|q| q.id == p.id)
            })
            .cloned()
            .map(|mut p| {
                p.end = Some(p.start);
                p
            })
            .collect::<Vec<_>>();
        cuts.extend(removed.iter().map(|p| (p, p.start)));
        diff.reconcile_advance(state, sub, &cuts, cfg)?;
        if !allowed {
            for expected in diff.create.iter().chain(&diff.revise) {
                if let Some(credits) = expected.settings["closing_credits"].as_object() {
                    let old = state.resources.get(&meta(id(&expected.doc)));
                    for (interval, amount) in credits {
                        let prior = old
                            .and_then(|m| m["closing_credits"].get(interval))
                            .map(number)
                            .transpose()?
                            .unwrap_or_default();
                        ensure!(number(amount)? <= prior, "closing credit disabled");
                    }
                }
            }
        }
        ensure!(
            allowed || diff.notes.is_empty() && diff.void.is_empty(),
            "invoice credit or void disabled"
        );
        for doc in &mut diff.void {
            doc["status"] = json!("void");
            doc["voided_at"] = json!(state.now());
        }
        diff.allocate(state)?;
        Ok(diff)
    }
    fn add_credits(&mut self, state: &State, notes: &[Value]) -> Result<()> {
        for note in notes {
            let i = note["invoice_id"].as_str().context("credit")?;
            if self.void.iter().any(|d| id(d) == i) {
                continue;
            }
            let Some(original) = state.resources.get(&key(i)) else {
                continue;
            };
            self.push_credit(state, original, note.clone())?;
        }
        Ok(())
    }
    fn push_credit(&mut self, state: &State, original: &Value, mut note: Value) -> Result<()> {
        // Advance and usage corrections share the same cutoff. A lost
        // acknowledgment leaves the invoice issued but its amount is frozen.
        ensure!(subscriptions::fixture::finalized(original), "credit source");
        let adjustable = original["status"] == "issued"
            && !crate::providers::external_accepted(state, id(original))?;
        note["type"] = json!(if adjustable { "adjustment" } else { "refund" });
        payments::price_correction(
            state,
            original,
            &mut note,
            &self.notes,
            &mut self.note_effects,
        )?;
        self.notes.push(note);
        Ok(())
    }
    // A replacement can invalidate a previously invoiced prefix. Retain
    // settlement evidence, but exclude the credited prefix from later bills.
    fn correct_partials(&mut self, state: &mut State, sub: &Subscription) -> Result<()> {
        let docs = state
            .resources
            .iter()
            .filter(|(k, d)| {
                k.starts_with(PREFIX)
                    && d["subscription"]["id"] == sub.id
                    && d["invoice_source"] == "partial"
                    && d["status"] != "void"
            })
            .map(|(_, d)| d.clone())
            .collect::<Vec<_>>();
        for mut doc in docs {
            // A rebase and removal of an orphan can affect different
            // prices on the same draft. Apply both to one revision.
            let revision = self.revise.iter().position(|e| id(&e.doc) == id(&doc));
            if let Some(index) = revision {
                doc = self.revise[index].doc.clone();
            }
            let at = instant(&doc["invoice_date"])?;
            // Cancellation invalidates the entire later invoice. An earlier
            // adjustment reduced the open debt but did not return applied
            // cash while it remained issued. The ledger reverses cash once.
            let cancelled = sub.end.is_some_and(|cut| cut < at);
            if cancelled && doc["status"] == "issued" {
                self.void.push(doc);
                continue;
            }
            let prefix = format!("{}_", id(&doc));
            let orphan = |line: &Value| {
                line["price"]["price_type"] == "usage_price"
                    && !sub.intervals.iter().any(|p| {
                        id(line).strip_prefix(&prefix) == Some(p.id.as_str())
                            && p.price["id"] == line["price"]["id"]
                            && p.start <= at
                            && p.end.is_none_or(|end| end >= at)
                    })
            };
            let items = array(&doc["line_items"]);
            if doc["status"] == "draft" {
                let lines = doc["line_items"].as_array_mut().context("partial lines")?;
                let count = lines.len();
                lines.retain(|line| !orphan(line));
                if cancelled
                    || !lines
                        .iter()
                        .any(|line| line["price"]["price_type"] == "usage_price")
                {
                    if let Some(index) = revision {
                        self.revise.remove(index);
                    }
                    self.remove.push(id(&doc).to_owned());
                } else if lines.len() != count {
                    lines::totals(&mut doc)?;
                    let mut settings = if let Some(index) = revision {
                        self.revise.remove(index).settings
                    } else {
                        state.resources[&meta(id(&doc))].clone()
                    };
                    if let Some(credits) = settings["closing_credits"].as_object_mut() {
                        credits.retain(|interval, _| {
                            array(&doc["line_items"])
                                .iter()
                                .any(|line| id(line).strip_prefix(&prefix) == Some(interval))
                        });
                    }
                    self.revise.push(Expected { doc, settings });
                }
                continue;
            }
            // A price replacement can affect just one of several usage
            // prefixes. Preserve surviving offsets and all prior notes.
            let mut credit = closing::UsageCredit::default();
            for line in items.iter().filter(|line| orphan(line)) {
                credit.add(state, &doc, line, None)?;
            }
            if !credit.is_empty() {
                let note = state.allocate("cn")?;
                self.push_credit(state, &doc, credit.note(state, &doc, note)?)?;
            }
        }
        Ok(())
    }
    pub(super) fn refresh(state: &mut State, sub: &Subscription, cfg: &Config) -> Result<Self> {
        let mut diff = Self::compare(state, sub, cfg, None)?;
        // Persist just the next cutoff. The scheduler visits every due
        // instant even during a jump. Consuming the marker and applying
        // the notes share the same transaction, including across restart.
        let key = format!("invoice.reduction.{}", sub.id);
        let due = state
            .resources
            .remove(&key)
            .as_ref()
            .map(instant)
            .transpose()?;
        let mut cuts = Vec::new();
        let (notes, next) = subscriptions::fixture::scheduled_credits(state, sub, due, &mut cuts)?;
        diff.add_credits(state, &notes)?;
        diff.reconcile_advance(state, sub, &cuts, cfg)?;
        if let Some(at) = next {
            state.resources.insert(key, json!(at));
            state.wake_invoice(at)?;
        }
        diff.allocate(state)?;
        Ok(diff)
    }
    fn allocate(&mut self, state: &mut State) -> Result<()> {
        for (i, expected) in self.create.iter_mut().enumerate() {
            bind(&mut expected.doc, &state.allocate("inv")?);
            expected.doc["invoice_number"] = reserved_number(state, (i + 1).try_into()?)?;
        }
        Ok(())
    }
    fn compare(
        state: &State,
        sub: &Subscription,
        cfg: &Config,
        previous: Option<(&Subscription, &State)>,
    ) -> Result<Self> {
        let before = previous.map(|(terms, _)| terms);
        let mut diff = Self::default();
        let now = state.now();
        let cancel = sub
            .end
            .filter(|end| *end <= now && before.is_some_and(|b| b.end != sub.end));
        let schedule = Schedule::new(state, sub, cfg)?;
        let mut old = BTreeMap::new();
        let mut partials = BTreeMap::new();
        for (k, v) in &state.resources {
            if !k.starts_with(PREFIX)
                || v["subscription"]["id"] != sub.id
                || v["invoice_date"].is_null()
            {
                continue;
            }
            let date = instant(&v["invoice_date"])?;
            if cancel.is_some_and(|cut| cut < now && date >= cut)
                && v["status"] == "paid"
                && number(&v["total"])? > Decimal::ZERO
            {
                anyhow::bail!("intervening paid invoice")
            }
            let Some(settings) = state.resources.get(&meta(id(v))) else {
                continue;
            };
            if v["invoice_source"] == "partial" && v["status"] != "void" {
                partials.insert((date, v["invoice_number"].as_str(), id(v)), (v, settings));
            } else if !settings["slot"].is_null() {
                old.insert(
                    serde_json::from_value::<(Instant, Instant, bool)>(settings["slot"].clone())?,
                    (v, settings),
                );
            }
        }
        // Moving the final arrears date can change the projection ID while
        // leaving an earlier installment intact. Read each schedule's
        // prepaid entries from the ledger corresponding to its terms.
        let prior = previous
            .filter(|_| !old.is_empty())
            .map(|(s, prior_state)| Schedule::new(prior_state, s, cfg))
            .transpose()?;
        // Walk both kinds of cuts chronologically. A threshold crossing
        // at a regular cut uses the freshly projected regular charge.
        let mut prefixes = recurring::Prefixes::default();
        let mut record_partials = |before: Option<Instant>,
                                   prefixes: &mut recurring::Prefixes,
                                   diff: &mut Self|
         -> Result<()> {
            while partials
                .first_key_value()
                .is_some_and(|((date, ..), _)| before.is_none_or(|t| *date < t))
            {
                let (_, (doc, settings)) = partials.pop_first().unwrap();
                if doc["status"] == "draft"
                    && let Some(revised) = schedule.rebase_partial(prefixes, doc, settings)?
                {
                    prefixes.record_partial(state, &revised.doc, &revised.settings)?;
                    diff.revise.push(revised);
                } else {
                    prefixes.record_partial(state, doc, settings)?;
                }
            }
            Ok(())
        };
        for (&slot, group) in &schedule.groups {
            if slot.0 > now {
                diff.wake = Some(diff.wake.map_or(slot.0, |t| t.min(slot.0)));
                break;
            }
            record_partials(Some(slot.0), &mut prefixes, &mut diff)?;
            // Give terms and migrations at this boundary the first turn.
            // Fixed-only renewals are immediately eligible, with a one-second
            // virtual worker delay. Creation and mixed renewals stay synchronous.
            if slot.0 == now && group.iter().all(|l| l.renewal()) && !old.contains_key(&slot) {
                diff.wake = Some(now + TimeDelta::seconds(1));
                continue;
            }
            let existing = old.remove(&slot);
            if let Some((v, settings)) = existing
                && (v["status"] == "void" || v["status"] != "draft" && prior.is_none())
            {
                if v["status"] != "void" {
                    prefixes.record(state, group, v, settings)?;
                }
                continue;
            }
            let mut rated_quantity_changed = false;
            if let Some((doc, settings)) = existing
                && doc["status"] != "draft"
                && let Some(prior) = &prior
                && let Some(previous) = prior.groups.get(&slot)
            {
                // An earlier replacement can change this increment even
                // when the terms at this invoice date are unchanged.
                let original = prior.compare_finalized(slot, previous, doc, None)?;
                let revised = schedule.compare_finalized(slot, group, doc, Some(&prefixes))?;
                if slot.0 == now {
                    // After a second edit the new count may equal the frozen
                    // invoice. Compare against the immediately preceding terms.
                    rated_quantity_changed = array(&original.doc["line_items"]).iter().any(|old| {
                        subscriptions::fixture::rated_advance(&old["price"])
                            && array(&revised.doc["line_items"]).iter().any(|new| {
                                old["id"] == new["id"] && old["quantity"] != new["quantity"]
                            })
                    });
                }
                if original.doc["line_items"] == revised.doc["line_items"] {
                    prefixes.record(state, group, doc, settings)?;
                    continue;
                }
            }
            let mut expected = schedule.render(slot, group, false, Some(&prefixes))?;
            // The grant has its own funding document. Avoid issuing an
            // additional zero overage bill for a fully funded allocation.
            if expected.doc["total"] == "0.00"
                && expected.settings["closing_credits"]
                    .as_object()
                    .is_none_or(|m| m.is_empty())
                && sub
                    .intervals
                    .iter()
                    .any(|p| !p.price["credit_allocation"].is_null())
                && array(&expected.doc["line_items"])
                    .iter()
                    .all(|l| l["price"]["billing_mode"] != "in_advance")
            {
                if let Some((doc, _)) = existing
                    && doc["status"] == "draft"
                {
                    diff.remove.push(id(doc).to_owned());
                }
                continue;
            }
            prefixes.record(state, group, &expected.doc, &expected.settings)?;
            if let Some((doc, settings)) = existing {
                if doc["status"] == "draft" {
                    preserve(&mut expected, doc, settings)?;
                    if &expected.doc != doc || &expected.settings != settings {
                        diff.revise.push(expected);
                    }
                    continue;
                }
                if slot.0 == now
                    && before.is_some_and(|b| {
                        b.assignments[b.index(now)].id != sub.assignments[sub.index(now)].id
                    })
                    && array(&doc["line_items"])
                        .iter()
                        .all(|l| l["price"]["billing_mode"] == "in_advance")
                {
                    diff.retire.push(id(doc).to_owned());
                    diff.create.push(expected);
                    continue;
                }
                if slot.0 == now
                    && group.iter().all(|l| l.advance() && !l.increase())
                    && before.is_some_and(|b| {
                        b.assignments[b.index(now)].id == sub.assignments[sub.index(now)].id
                    })
                    && prior
                        .as_ref()
                        .and_then(|p| p.groups.get(&slot))
                        .is_some_and(|g| g.iter().all(|l| l.advance()))
                    && (rated_quantity_changed
                        || array(&doc["line_items"]).iter().any(|l| {
                            array(&expected.doc["line_items"]).iter().any(|n| {
                                l["price"]["id"] == n["price"]["id"]
                                    && l["quantity"] != n["quantity"]
                            })
                        }))
                {
                    // A change at the exact purchase instant still bills
                    // only the increase or credits the existing basis.
                    diff.supplement = true;
                    continue;
                }
                ensure!(doc["status"] == "issued", "cannot replace settled invoice");
                diff.void.push(doc.clone());
            }
            diff.create.push(expected);
        }
        if before.is_some() {
            for (slot, (doc, _)) in old {
                if doc["status"] == "void" {
                    continue;
                }
                if doc["status"] == "draft" {
                    diff.remove.push(id(doc).to_owned());
                } else if instant(&doc["invoice_date"])? == now
                    && !prior
                        .as_ref()
                        .and_then(|p| p.groups.get(&slot))
                        .is_some_and(|g| g.iter().any(|l| l.increase()))
                    && array(&doc["line_items"])
                        .iter()
                        .all(|l| l["price"]["billing_mode"] == "in_advance")
                {
                    diff.retire.push(id(doc).to_owned());
                    // A same-instant switch compensates the original charge.
                    continue;
                } else if doc["status"] == "issued" {
                    diff.void.push(doc.clone());
                } else {
                    ensure!(number(&doc["total"])?.is_zero(), "settled invoice");
                }
            }
        }
        record_partials(None, &mut prefixes, &mut diff)?;
        if let Some(crossing) = schedule.partial(&prefixes)? {
            if crossing.capped_by.is_none() {
                diff.create.push(crossing.candidate);
            }
            diff.crossing = Some((
                sub.clone(),
                crossing.threshold,
                crossing.increment,
                crossing.capped_by,
            ));
        }
        Ok(diff)
    }
    pub fn resources(&self) -> Value {
        let created = self
            .create
            .iter()
            .map(|e| &e.doc)
            .chain(self.lookahead.iter())
            .collect::<Vec<_>>();
        json!({"created_invoices":created,"voided_invoices":self.void,"created_credit_notes":self.notes,"voided_credit_notes":[]})
    }
    pub fn apply(self, state: &mut State) -> Result<()> {
        commit_numbers(state, self.create.len())?;
        if let Some((sub, threshold, increment, capped)) = self.crossing {
            let created = capped.is_none();
            let invoice = match capped.as_deref() {
                Some(i) => i,
                None => self
                    .create
                    .iter()
                    .find(|e| e.doc["invoice_source"] == "partial")
                    .map(|e| id(&e.doc))
                    .context("missing partial invoice")?,
            };
            crate::alerts::producers::invoicing_threshold(
                state, &sub, invoice, &threshold, &increment, created,
            )?;
        }
        for i in self.retire {
            state.resources.get_mut(&meta(&i)).context("settings")?["slot"] = Value::Null;
        }
        for i in self.remove {
            state.resources.remove(&key(&i));
            state.resources.remove(&meta(&i));
        }
        for v in self.void {
            ledger::void_invoice(state, id(&v))?;
            if let Some(m) = state.resources.get_mut(&meta(id(&v))) {
                m["slot"] = Value::Null;
            }
        }
        for note in self.notes {
            payments::apply(state, note, false)?;
        }
        state.resources.extend(self.note_effects);
        for expected in self.create.into_iter().chain(self.revise) {
            let i = id(&expected.doc);
            state.resources.insert(meta(i), expected.settings);
            state.resources.insert(key(i), expected.doc);
        }
        for (invoice, line) in self.reconciled_lines {
            let settings = state
                .resources
                .entry(meta(&invoice))
                .or_insert_with(|| json!({}));
            settings["reconciled_lines"][line] = json!(true);
        }
        for (invoice, interval, cap) in self.bulk_caps {
            let settings = state
                .resources
                .get_mut(&meta(&invoice))
                .context("advance settings")?;
            settings["advance_basis"][interval]["opening_cap"] = json!(display(&cap));
        }
        if let Some(at) = self.wake {
            state.wake_invoice(at)?;
        }
        Ok(())
    }
}
