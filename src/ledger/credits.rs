use super::*;
use chrono::TimeDelta;

// Split debits and reassigned draws keep the original writer. Automatic
// postings have no actor, even when triggered by a manual write.
#[derive(Clone, Copy)]
pub(super) struct Posting<'a> {
    pub(super) body: &'a Value,
    pub(super) actor: &'a Value,
}

pub(super) const AUTOMATIC: Posting<'static> = Posting {
    body: &Value::Null,
    actor: &Value::Null,
};

impl Account<'_> {
    fn total(&self, unit: &str) -> Decimal {
        // Expiry postings at one instant must chain. A block stops contributing
        // to the ledger when its own expiry row posts, even when the clock has
        // already made the whole group unavailable to spend.
        let posted: Decimal = self
            .book
            .blocks
            .iter()
            .filter(|b| {
                b.unit == unit && !b.deleted && !b.pending && b.effective <= self.state.now()
            })
            .map(|b| b.balance)
            .sum();
        posted - self.book.excess.get(unit).copied().unwrap_or_default()
    }

    // Record a positive magnitude. Type carries direction, balances are signed.
    pub(super) fn entry(
        &mut self,
        unit: &str,
        block: Value,
        amount: Decimal,
        start: Decimal,
        posting: Posting<'_>,
        extra: Value,
    ) -> Result<Value> {
        self.book.sequence += 1;
        let seq = self.book.sequence;
        let id = self.state.allocate(&format!("entry_{seq:020}"))?;
        let body = posting.body;
        let mut row = json!({"id":id,"ledger_sequence_number":seq,"entry_status":"committed",
            "customer":self.reference(),"created_at":self.state.now(),"currency":unit,
            "starting_balance":number(start),"ending_balance":number(self.total(unit)),
            "amount":number(amount),"credit_block":block,
            "description":body["description"],"metadata":metadata(json!({}),&body["metadata"]),
            "actor":posting.actor});
        row.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        self.book.entries.push(row.clone());
        Ok(row)
    }

    pub(super) fn write_entry(&mut self, body: &Value, key_id: &str) -> Result<Value> {
        let actor = json!({"type":"api_key","id":key_id,"name":null});
        let posting = Posting {
            body,
            actor: &actor,
        };
        let amount = positive(&body["amount"])?;
        // Resolve the default before looking up a block. Neither an ID nor
        // an expiry selector can switch the write to another pricing unit.
        let unit = body["currency"].as_str().unwrap_or(DEFAULT_UNIT);
        let kind = body["entry_type"].as_str().context("entry type")?;
        let result = match kind {
            "increment" | "decrement" => {
                self.validate_unit(unit)?;
                if kind == "increment" {
                    self.grant(unit, amount, posting, None, None)?
                } else {
                    self.debit(unit, amount, posting, None)?
                        .context("missing debit")?
                }
            }
            _ => {
                let id = body["block_id"].as_str();
                let expiry = self.when(&body["expiry_date"])?;
                ensure!(id.is_some() || expiry.is_some() || body.get("expiry_date").is_some());
                let mut matches = self.book.blocks.iter().enumerate().filter(|(_, b)| {
                    !b.deleted
                        && id.is_none_or(|v| v == b.id)
                        && b.unit == unit
                        && (body.get("expiry_date").is_none() || b.expiry == expiry)
                });
                let (i, b) = matches.next().context("source block")?;
                ensure!(matches.next().is_none());
                let start = self.total(unit);
                let reference = b.reference();
                match kind {
                    "amendment" => {
                        ensure!(amount <= b.spent && b.expiry.is_none_or(|t| t > self.state.now()));
                        // Keep spent for deletion replay, even on fully consumed
                        // blocks where reversing funding posted no void entry.
                        for invoice in &b.funding {
                            let funding = self
                                .state
                                .resources
                                .get(&invoice_key(invoice))
                                .context("missing funding invoice")?;
                            ensure!(funding["status"] != "void");
                        }
                        self.book.blocks[i].spent -= amount;
                        self.book.blocks[i].balance += amount;
                        self.entry(
                            unit,
                            reference,
                            amount,
                            start,
                            posting,
                            json!({"entry_type":kind}),
                        )?
                    }
                    "expiration_change" => {
                        let target = self.when(&body["target_expiry_date"])?.context("target")?;
                        ensure!(
                            amount <= b.balance
                                && !b.pending
                                && target >= b.effective
                                && b.expiry.is_none_or(|t| t > self.state.now())
                        );
                        let mut moved = b.clone();
                        moved.id = self.state.allocate("block")?;
                        moved.created = self.state.now();
                        moved.origin = Some(b.id.clone());
                        moved.expiry = Some(target);
                        if let Some(source) = &mut moved.allocation {
                            source.transfer_expiry = Some(target);
                        }
                        moved.initial = amount;
                        moved.balance = amount;
                        moved.spent = ZERO;
                        moved.top_up = None;
                        self.book.blocks[i].balance -= amount;
                        self.insert(moved)?;
                        let row = self.entry(
                            unit,
                            reference,
                            amount,
                            start,
                            posting,
                            json!({"entry_type":kind,"new_block_expiry_date":target}),
                        )?;
                        self.expire(self.book.blocks.len() - 1)?;
                        row
                    }
                    "void" => {
                        ensure!(!b.pending);
                        self.void_block(i, amount, posting)?
                    }
                    _ => anyhow::bail!("entry type"),
                }
            }
        };
        self.evaluate(unit)?;
        Ok(result)
    }

    fn insert(&mut self, b: Block) -> Result<()> {
        self.schedule(&b.unit, b.effective)?;
        if let Some(t) = b.expiry {
            self.schedule(&b.unit, t)?;
        }
        self.state
            .resources
            .insert(format!("ledger.owner.{}", b.id), json!(self.id));
        self.book.blocks.push(b);
        Ok(())
    }

    pub(super) fn grant(
        &mut self,
        unit: &str,
        amount: Decimal,
        posting: Posting<'_>,
        rule: Option<String>,
        allocation: Option<allocations::Source>,
    ) -> Result<Value> {
        let body = posting.body;
        let now = self.state.now();
        let effective = self
            .when(&body["effective_date"])?
            .unwrap_or(self.calendar(now, 0, "day")?);
        let expiry = self.when(&body["expiry_date"])?;
        ensure!(expiry.is_none_or(|t| t >= effective));
        let settings = &body["invoice_settings"];
        let basis = body["per_unit_cost_basis"].as_str().map(String::from);
        let price = if basis.is_some() {
            decimal(&body["per_unit_cost_basis"])?
        } else {
            ZERO
        };
        ensure!(
            price >= ZERO
                && (price == ZERO || !settings.is_null())
                && (settings.is_null() || basis.is_some())
        );
        let start = self.total(unit);
        let mut block = Block {
            id: self.state.allocate("block")?,
            unit: unit.to_owned(),
            created: now,
            effective,
            expiry,
            basis,
            initial: amount,
            balance: amount,
            spent: ZERO,
            metadata: metadata(json!({}), &body["metadata"]),
            filters: body["filters"].as_array().cloned().unwrap_or_default(),
            pending: false,
            funded_after: Some(self.book.sequence),
            deleted: false,
            funding: vec![],
            top_up: rule,
            origin: None,
            allocation,
            activated: None,
        };
        let mut extra = json!({"entry_type":"increment"});
        if !settings.is_null() {
            let invoice = self.purchase(
                &block,
                amount.checked_mul(price).context("purchase total")?,
                settings,
            )?;
            block.pending =
                settings["require_successful_payment"] == true && invoice["status"] != "paid";
            if block.pending {
                block.funded_after = None;
            }
            block
                .funding
                .push(invoice["id"].as_str().unwrap().to_owned());
            extra["created_invoices"] = json!([invoice]);
        }
        let reference = block.reference();
        let mut dump = block.wire();
        dump["balance"] = json!(amount.to_string());
        dump["maximum_initial_balance"] = dump["balance"].clone();
        self.insert(block)?;
        let entry = self.entry(unit, reference, amount, start, posting, extra)?;
        self.state.emit(
            &self.id,
            json!({"type":"customer.credit_ledger_incremented",
            "customer":self.customer,"properties":{"block":dump,
            "pricing_unit":{"id":unit,"name":unit,"symbol":null,"display_name":null}}}),
            None,
        )?;
        self.expire(self.book.blocks.len() - 1)?;
        Ok(entry)
    }

    pub(super) fn expire(&mut self, i: usize) -> Result<bool> {
        let b = &self.book.blocks[i];
        if b.deleted || b.balance <= ZERO || b.expiry.is_none_or(|t| t > self.state.now()) {
            return Ok(false);
        }
        let (unit, reference, amount) = (b.unit.clone(), b.reference(), b.balance);
        let start = self.total(&unit);
        self.book.blocks[i].balance = ZERO;
        self.entry(
            &unit,
            reference,
            amount,
            start,
            AUTOMATIC,
            json!({"entry_type":"credit_block_expiry"}),
        )?;
        Ok(true)
    }

    pub(super) fn void_block(
        &mut self,
        i: usize,
        amount: Decimal,
        posting: Posting<'_>,
    ) -> Result<Value> {
        let b = &self.book.blocks[i];
        ensure!(amount > ZERO && amount <= b.balance);
        let (unit, reference, remaining) = (b.unit.clone(), b.reference(), b.balance);
        let start = self.total(&unit);
        let reason = &posting.body["void_reason"];
        self.entry(&unit,reference.clone(),remaining,start,posting,json!({"entry_type":"void_initiated",
            "void_reason":reason,"void_amount":number(amount),"new_block_expiry_date":self.state.now()}))?;
        self.book.blocks[i].balance -= amount;
        self.entry(
            &unit,
            reference,
            amount,
            start,
            posting,
            json!({"entry_type":"void","void_reason":reason,"void_amount":number(amount)}),
        )
    }

    pub(super) fn debit(
        &mut self,
        unit: &str,
        mut amount: Decimal,
        posting: Posting<'_>,
        invoice: Option<&str>,
    ) -> Result<Option<Value>> {
        let now = self.state.now();
        let mut order = vec![];
        for (i, b) in self.book.blocks.iter().enumerate() {
            // The invoice fixture has no item, so it only draws global funds.
            if b.unit == unit && b.available(now) && (invoice.is_none() || b.filters.is_empty()) {
                let cost = b.basis.as_deref().unwrap_or("0").parse::<Decimal>()?;
                order.push((
                    b.filters.is_empty(),
                    b.expiry.unwrap_or(Instant::MAX_UTC),
                    cost,
                    b.created,
                    i,
                ));
            }
        }
        order.sort_unstable();
        let mut last = None;
        for (_, _, _, _, i) in order {
            if amount <= ZERO {
                break;
            }
            let start = self.total(unit);
            let block = &mut self.book.blocks[i];
            let take = amount.min(block.balance);
            block.balance -= take;
            block.spent += take;
            amount -= take;
            let reference = block.reference();
            last=Some(self.entry(unit,reference,take,start,posting,
                json!({"entry_type":"decrement","invoice_id":invoice,"event_id":null,"price_id":null}))?);
        }
        if amount > ZERO && invoice.is_none() {
            let start = self.total(unit);
            *self.book.excess.entry(unit.into()).or_default() += amount;
            last = Some(self.entry(
                unit,
                json!({"id":format!("overdraft_{}",self.id),
                "expiry_date":null,"filters":[],"per_unit_cost_basis":null}),
                amount,
                start,
                posting,
                json!({"entry_type":"decrement","invoice_id":null,"event_id":null,"price_id":null}),
            )?);
        }
        Ok(last)
    }

    pub(super) fn create_rule(&mut self, body: &Value) -> Result<Value> {
        let now = self.state.now();
        let mut wire = body.clone();
        let unit = body["currency"].as_str().context("currency")?;
        self.validate_unit(unit)?;
        let active = self.when(&body["active_from"])?.unwrap_or(now);
        ensure!(active.signed_duration_since(now) >= TimeDelta::days(-10));
        let amount = positive(&body["amount"])?;
        let basis = decimal(&body["per_unit_cost_basis"])?;
        ensure!(basis >= ZERO && decimal(&body["threshold"])? >= ZERO);
        ensure!(amount.checked_mul(basis).is_some());
        ensure!(body["expires_after"].is_null() == body["expires_after_unit"].is_null());
        self.rule_expiry(active.max(now), body)?;
        ensure!(
            body["invoice_settings"]
                .as_object()
                .context("settings")?
                .keys()
                .all(|field| matches!(
                    field.as_str(),
                    "auto_collection" | "net_terms" | "memo" | "require_successful_payment"
                ))
        );
        self.due_date(active.max(now), &body["invoice_settings"])?;
        wire.as_object_mut().unwrap().remove("active_from");
        wire["id"] = json!(self.state.allocate("topup")?);
        if wire["invoice_settings"]["require_successful_payment"].is_null() {
            wire["invoice_settings"]["require_successful_payment"] = json!(false);
        }
        self.deactivate(unit)?;
        self.book.rules.insert(
            unit.to_owned(),
            Rule {
                created: now,
                active,
                wire: wire.clone(),
            },
        );
        self.schedule(unit, active)?;
        self.evaluate(unit)?;
        Ok(wire)
    }

    fn rule_expiry(&self, now: Instant, rule: &Value) -> Result<Option<Instant>> {
        if rule["expires_after"].is_null() {
            return Ok(None);
        }
        let n = u32::try_from(rule["expires_after"].as_u64().context("duration")?)?;
        ensure!(n > 0);
        Ok(Some(
            self.calendar(
                now,
                n,
                rule["expires_after_unit"]
                    .as_str()
                    .context("duration unit")?,
            )?,
        ))
    }

    pub(super) fn deactivate(&mut self, unit: &str) -> Result<()> {
        if let Some(old) = self.book.rules.remove(unit) {
            let ids: Vec<_> = self
                .book
                .blocks
                .iter()
                .enumerate()
                .filter(|(_, b)| {
                    b.pending && !b.deleted && b.top_up.as_deref() == old.wire["id"].as_str()
                })
                .flat_map(|(i, b)| b.funding.iter().cloned().map(move |id| (i, id)))
                .collect();
            for (index, id) in ids {
                if self.state.resources[&invoice_key(&id)]["status"] == "draft" {
                    // Cancellation during a failed calculation must prevent
                    // address repair from charging this abandoned purchase.
                    self.delete_blocks(&[index])?;
                } else {
                    self.reverse_invoice(&id)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn evaluate(&mut self, unit: &str) -> Result<()> {
        let now = self.state.now();
        let Some(rule) = self.book.rules.get(unit) else {
            return Ok(());
        };
        if rule.active > now
            || self.available(unit) > decimal(&rule.wire["threshold"])?
            || self
                .book
                .blocks
                .iter()
                .any(|b| b.unit == unit && b.pending && !b.deleted && b.top_up.is_some())
        {
            return Ok(());
        }
        let mut body = rule.wire.clone();
        let id = body["id"].as_str().unwrap().to_owned();
        body["expiry_date"] = json!(self.rule_expiry(now, &body)?);
        self.grant(
            unit,
            positive(&body["amount"])?,
            Posting {
                body: &body,
                ..AUTOMATIC
            },
            Some(id),
            None,
        )?;
        Ok(())
    }
}

impl Account<'_> {
    // Drop the deleted block's public activity, then reassign outstanding
    // consumption. Keep invoice references without repricing issued documents.
    pub(super) fn replay_deleted(&mut self, deleted: &Block) -> Result<()> {
        let mut removed = ZERO;
        let mut remaining = deleted.spent;
        let mut draws = vec![];
        for mut row in std::mem::take(&mut self.book.entries) {
            if row["currency"] == deleted.unit {
                if row["credit_block"]["id"] == deleted.id {
                    let amount = decimal(&row["amount"])?;
                    match row["entry_type"].as_str() {
                        Some("increment" | "amendment") => removed += amount,
                        Some("decrement" | "void" | "credit_block_expiry") => removed -= amount,
                        _ => {}
                    }
                    if row["entry_type"] == "decrement"
                        && row["price_id"].is_null()
                        && remaining > ZERO
                    {
                        let amount = remaining.min(amount);
                        remaining -= amount;
                        draws.push((amount, row.clone()));
                    }
                    if row["entry_status"] == "committed" {
                        self.book.superseded.push(row);
                    }
                    continue;
                }
                let seq = row["ledger_sequence_number"]
                    .as_u64()
                    .context("missing sequence")?;
                let created: Instant = serde_json::from_value(row["created_at"].clone())?;
                if deleted.funded_after.is_some_and(|s| seq > s) && created >= deleted.effective {
                    if removed != ZERO && row["entry_status"] == "committed" {
                        self.book.superseded.push(row.clone());
                    }
                    for field in ["starting_balance", "ending_balance"] {
                        // Aggregate balances can exceed the per-request bound.
                        let balance = Decimal::from_str_exact(&row[field].to_string())?;
                        row[field] = number(balance - removed);
                    }
                }
            }
            self.book.entries.push(row);
        }
        for (amount, row) in draws {
            let invoice = row["invoice_id"].as_str();
            self.debit(
                &deleted.unit,
                amount,
                Posting {
                    body: &row,
                    actor: &row["actor"],
                },
                invoice,
            )?;
        }
        Ok(())
    }
}
