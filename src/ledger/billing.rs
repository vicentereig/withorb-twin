//! Funding documents and settlement inside the ledger's open transaction.
use super::*;
use crate::{
    invoices,
    payments::{self, tax},
};
use rust_decimal::RoundingStrategy;

fn money(d: Decimal) -> String {
    format!(
        "{:.2}",
        d.round_dp_with_strategy(2, RoundingStrategy::MidpointAwayFromZero)
    )
}

fn stored_amount(v: &Value) -> Result<Decimal> {
    Ok(Decimal::from_str_exact(
        v.as_str().context("missing stored amount")?,
    )?)
}

fn owner<'a>(state: &'a mut State, id: &str) -> Result<Account<'a>> {
    let c = customers::resolve(state, Some(id), None).context("inactive customer")?;
    Account::load(state, c)
}

fn invoice_owner<'a>(state: &'a mut State, id: &str) -> Result<Account<'a>> {
    let customer = state
        .resources
        .get(&invoice_key(id))
        .and_then(|v| v["customer"]["id"].as_str())
        .context("unknown invoice")?
        .to_owned();
    owner(state, &customer)
}

// Retry a failed funding draft in its owning book. A repaired address or
// mapping can now release a cash-covered grant without a second purchase.
pub(super) fn retry_funding(state: &mut State) -> Result<()> {
    let failed: Vec<_> = state
        .resources
        .iter()
        .filter_map(|(k, doc)| {
            let id = k.strip_prefix("customer.invoice.")?;
            (doc["status"] == "draft"
                && doc["issue_failed_at"].is_string()
                && state
                    .resources
                    .contains_key(&format!("ledger.purchase.{id}"))
                && customers::resolve(state, doc["customer"]["id"].as_str(), None).is_some())
            .then(|| id.to_owned())
        })
        .collect();
    for id in failed {
        let mut account = invoice_owner(state, &id)?;
        if account.issue_draft(&id)? {
            account.funding_changed()?;
        }
        account.save()?;
    }
    Ok(())
}

/// Apply global same-currency credits to a synthetic arrears charge. Tax is a
/// fraction (0.10 for ten percent). Preserve the issued totals on later edits.
pub fn issue_arrears(
    state: &mut State,
    customer: &str,
    amount: &str,
    tax_fraction: &str,
) -> Result<Value> {
    let mut account = owner(state, customer)?;
    let unit = account.currency().to_owned();
    let charge = positive(&json!(amount))?;
    let rate = decimal(&json!(tax_fraction))?;
    ensure!((ZERO..=Decimal::ONE).contains(&rate));
    let credits: Decimal = account
        .book
        .blocks
        .iter()
        .filter(|b| b.unit == unit && b.filters.is_empty() && b.available(account.state.now()))
        .map(|b| b.balance)
        .sum();
    let covered = charge.min(credits);
    let taxable = charge - covered;
    let tax = money(taxable * rate);
    let total = taxable + Decimal::from_str_exact(&tax)?;
    let mut invoice = account.document(total, account.state.now(), &Value::Null)?;
    let id = invoice["id"].as_str().unwrap().to_owned();
    if covered > ZERO {
        account.debit(&unit, covered, credits::AUTOMATIC, Some(&id))?;
    }
    invoice["subtotal"] = json!(money(charge));
    invoice["credits_applied"] = json!(covered.normalize().to_string());
    invoice["tax"] = json!(tax);
    // Synthetic one-unit usage over the previous 24 hours. Public reads and
    // reversals validate the whole line, including its price and tax detail.
    let end = account.state.now();
    let start = end
        .checked_sub_signed(chrono::TimeDelta::days(1))
        .context("service start")?;
    let mut price = invoices::one_time_price(
        &format!("price_{id}"),
        start,
        &invoice["currency"],
        &json!({"id":"synthetic_usage","name":"Usage"}),
        "Usage",
        &Value::Null,
        &json!({"unit_amount":charge.to_string()}),
    );
    price["price_type"] = json!("usage_price");
    price["billing_mode"] = json!("in_arrear");
    price["billable_metric"] = json!({"id":"synthetic_usage"});
    let taxes = if rate == ZERO {
        json!([])
    } else {
        json!([{"tax_rate_description":"Synthetic tax","amount":tax,
            "tax_rate_percentage":(rate * Decimal::from(100)).normalize().to_string()}])
    };
    invoice["service_period_start"] = json!(start);
    invoice["service_period_end"] = json!(end);
    invoice["line_items"] = json!([{"id":format!("usage_{id}"),"price":price,"name":"Usage",
        "quantity":1,"start_date":start,"end_date":end,"subtotal":money(charge),
        "adjusted_subtotal":charge.to_string(),"credits_applied":invoice["credits_applied"],
        "amount":money(taxable),"partially_invoiced_amount":"0","tax_amounts":taxes,
        "grouping":null,"adjustments":[],"sub_line_items":[],"filter":null,"usage_customer_ids":null}]);
    account.issue(&mut invoice, account.state.now(), false)?;
    account
        .state
        .resources
        .insert(invoice_key(&id), invoice.clone());
    if covered > ZERO {
        account.evaluate(&unit)?;
    }
    account.save()?;
    Ok(invoice)
}

/// Simulate successful settlement once. A duplicate cannot create another grant.
pub fn pay_invoice(state: &mut State, id: &str) -> Result<Value> {
    let key = invoice_key(id);
    let mut invoice = state.resources.get(&key).context("invoice")?.clone();
    ensure!(invoice["status"] == "issued" || invoice["status"] == "synced");
    invoice["status"] = json!("paid");
    invoice["paid_at"] = json!(state.now());
    invoice["payment_received_at"] = invoice["paid_at"].clone();
    state.resources.insert(key, invoice.clone());
    activate_funding(state, id, "payment")?;
    Ok(invoice)
}

pub(crate) fn activate_funding(state: &mut State, id: &str, reason: &str) -> Result<()> {
    let mut account = invoice_owner(state, id)?;
    if let Some(unit) = account.activate(id) {
        account
            .state
            .resources
            .get_mut(&format!("ledger.purchase.{id}"))
            .context("purchase")?["release_reason"] = json!(reason);
        account.evaluate(&unit)?;
        account.funding_changed()?;
    }
    account.save()
}

// A void may not strand usage on a now-unpaid grant. Until a transfer or
// consumption reversal is defined, only an intact grant may return to pending.
pub(crate) fn reopen_funding(state: &mut State, id: &str) -> Result<()> {
    let purchase = format!("ledger.purchase.{id}");
    let Some(terms) = state.resources.get(&purchase) else {
        return Ok(());
    };
    if terms["require_successful_payment"] == false {
        return Ok(());
    }
    let legacy = terms["require_successful_payment"].is_null();
    ensure!(legacy || terms["release_reason"] == "adjustment");
    let mut account = invoice_owner(state, id)?;
    let mut linked = account
        .book
        .blocks
        .iter_mut()
        .filter(|b| b.funding.iter().any(|f| f == id));
    let block = linked.next().context("missing grant")?;
    // Older books only set activated when a pending grant was released.
    if legacy && block.activated.is_none() {
        return Ok(());
    }
    ensure!(
        linked.next().is_none()
            && block.origin.is_none()
            && !block.deleted
            && !block.pending
            && block.spent.is_zero()
            && block.balance == block.initial,
        "funding has been used or transferred"
    );
    block.pending = true;
    block.activated = None;
    block.funded_after = None;
    let terms = account
        .state
        .resources
        .get_mut(&purchase)
        .context("purchase")?;
    terms["require_successful_payment"] = json!(true);
    terms["release_reason"] = Value::Null;
    account.funding_changed()?;
    account.save()
}

pub fn void_invoice(state: &mut State, id: &str) -> Result<Value> {
    let mut account = invoice_owner(state, id)?;
    let invoice = account.reverse_invoice(id)?;
    account.funding_changed()?;
    account.save()?;
    Ok(invoice)
}

impl Account<'_> {
    pub(super) fn post_cash(
        &mut self,
        delta: Decimal,
        action: &str,
        invoice: Option<&str>,
        note: Option<&str>,
        description: Value,
    ) -> Result<Value> {
        let start = stored_amount(&self.customer["balance"])?;
        let end = money(start.checked_add(delta).context("cash overflow")?);
        let seq = self.book.cash.len() + 1;
        let row = json!({"id":self.state.allocate(&format!("cash_{seq:020}"))?,
            "action":action,"created_at":self.state.now(),"description":description,
            "starting_balance":money(start),"ending_balance":end,"amount":money(delta.abs()),
            "type":if delta>ZERO {"increment"}else{"decrement"},
            "invoice":invoice.map(|id|json!({"id":id})),"credit_note":note.map(|id|json!({"id":id}))});
        self.customer["balance"] = json!(end);
        self.state
            .resources
            .get_mut(&format!("customer.row.{}", self.id))
            .context("customer missing")?["balance"] = json!(end);
        self.book.cash.push(row.clone());
        self.state.emit(
            &self.id,
            json!({"type":"customer.balance_transaction_created","customer":self.customer,
            "properties":{"balance_transaction":row}}),
            None,
        )?;
        Ok(row)
    }

    pub(super) fn due_date(&self, date: Instant, settings: &Value) -> Result<Instant> {
        match (
            settings["net_terms"].as_u64(),
            self.when(&settings["custom_due_date"])?,
        ) {
            (Some(terms), None) => {
                self.calendar(date, u32::try_from(terms.saturating_sub(1))?, "day")
            }
            (None, Some(due)) if settings["net_terms"].is_null() => Ok(due),
            _ => anyhow::bail!("choose one due date"),
        }
    }

    fn document(&mut self, total: Decimal, date: Instant, settings: &Value) -> Result<Value> {
        let id = self.state.allocate("inv")?;
        let amount = money(total);
        // A concrete zero discount avoids the ambiguous null oneOf in the pin.
        let discount = json!({"discount_type":"amount","amount_discount":"0.00"});
        let mut invoice = json!({"id":id,"invoice_number":format!("TEST-{id}"),"metadata":{},
            "created_at":self.state.now(),"invoice_date":date,"invoice_source":"one_off",
            "customer":self.reference(),"currency":self.currency(),"subscription":null,
            "billing_entity_id":self.customer["billing_entity_id"],"due_date":null,
            "shipping_address":self.customer["shipping_address"],"billing_address":self.customer["billing_address"],
            "customer_tax_id":null,"customer_tax_ids":[],"subtotal":amount,"total":amount,"amount_due":amount,
            "memo":settings["memo"],"line_items":[],"hidden_line_item_count":0,"discount":discount,
            "discounts":[discount],"minimum":null,"minimum_amount":null,"maximum":null,"maximum_amount":null});
        invoice.as_object_mut().unwrap().extend(json!({"status":"draft","issued_at":null,"paid_at":null,
            "will_auto_issue":true,"voided_at":null,"scheduled_issue_at":date,"eligible_to_issue_at":date,
            "payment_received_at":null,"issue_failed_at":null,"payment_started_at":null,"sync_failed_at":null,
            "payment_failed_at":null,"invoice_pdf":null,"hosted_invoice_url":null,"payment_attempts":[],
            "service_period_start":null,"service_period_end":null,"credit_notes":[],"customer_balance_transactions":[],
            "auto_collection":{"enabled":settings["auto_collection"]==true,"next_attempt_at":null,
                "previously_attempted_at":null,"num_attempts":0}}).as_object().unwrap().clone());
        Ok(invoice)
    }

    fn issue(&mut self, invoice: &mut Value, due: Instant, mark_paid: bool) -> Result<()> {
        ensure!(invoice["status"] == "draft");
        let id = invoice["id"].as_str().context("invoice")?;
        let purchase = format!("ledger.purchase.{id}");
        let context = if self.state.resources.contains_key(&purchase) {
            let terms = invoices::payment_terms(self.state, id);
            invoices::details(invoice, &self.customer);
            let mut candidate = invoice.clone();
            let calculation = (|| -> Result<_> {
                let effective_due = if terms["override_terms"] == true {
                    let date = self
                        .when(&candidate["invoice_date"])?
                        .context("invoice date")?;
                    invoices::due_date(&self.customer, date, terms)?
                } else {
                    due
                };
                candidate["due_date"] = json!(effective_due);
                let context = tax::funding(self.state, &mut candidate)?;
                crate::providers::preflight(self.state, &candidate, &self.customer, terms)?;
                Ok(context)
            })();
            let Ok(context) = calculation else {
                return invoices::issue_failed(self.state, invoice);
            };
            *invoice = candidate;
            Some(context)
        } else {
            // The private arrears fixture supplies its own tax-inclusive total.
            invoice["due_date"] = json!(due);
            None
        };
        let total = stored_amount(&invoice["total"])?;
        let applied = stored_amount(&self.customer["balance"])?.min(total);
        let id = invoice["id"].as_str().unwrap();
        if applied != ZERO {
            let tx = self.post_cash(-applied, "applied_to_invoice", Some(id), None, Value::Null)?;
            invoice["customer_balance_transactions"] = json!([tx]);
        }
        invoice["amount_due"] = json!(money(total - applied));
        invoice["issued_at"] = json!(self.state.now());
        invoice["scheduled_issue_at"] = Value::Null;
        invoice["eligible_to_issue_at"] = Value::Null;
        invoice["status"] = json!("issued");
        if total == applied || mark_paid {
            invoice["status"] = json!("paid");
            invoice["paid_at"] = json!(self.state.now());
            if mark_paid {
                invoice["payment_received_at"] = invoice["paid_at"].clone();
            }
        }
        if let Some(context) = context {
            let rollover = payments::rollover(
                self.state,
                invoice,
                &self.customer,
                tax::funding_payments(self.state),
            )?;
            if let Some(amount) = rollover {
                let id = invoice["id"].as_str().context("invoice")?;
                let row = self.post_cash(
                    -amount,
                    "small_invoice_carryover",
                    Some(id),
                    None,
                    Value::Null,
                )?;
                invoice["customer_balance_transactions"]
                    .as_array_mut()
                    .context("cash")?
                    .push(row);
                invoice["status"] = json!("paid");
                invoice["paid_at"] = json!(self.state.now());
            }
            if invoice["status"] == "paid" {
                payments::issue_receipt(self.state, invoice)?;
                let reason = if mark_paid {
                    "payment"
                } else if rollover.is_some() {
                    "carryover"
                } else {
                    "balance"
                };
                self.state
                    .resources
                    .get_mut(&purchase)
                    .context("purchase")?["release_reason"] = json!(reason);
            }
            tax::report(self.state, invoice, context)?;
            // Top-up consumers already receive the pending block increment.
            // Preserve that callback contract when adding the funding line.
            let notify = self.state.resources[&purchase]["top_up"].is_null();
            invoices::freeze(self.state, invoice, notify)?;
            crate::providers::issued(self.state, invoice, &self.customer)?;
        } else if invoice["line_items"]
            .as_array()
            .is_some_and(|v| !v.is_empty())
        {
            self.state.emit(invoice["id"].as_str().context("invoice")?,json!({"type":"invoice.issued","invoice":invoice,"properties":{"automatically_marked_as_paid":invoice["status"]=="paid"}}),None)?;
        }
        crate::alerts::producers::invoice_date(self.state, invoice)?;
        Ok(())
    }

    pub(super) fn purchase(
        &mut self,
        block: &Block,
        total: Decimal,
        settings: &Value,
    ) -> Result<Value> {
        let date = self
            .when(&settings["invoice_date"])?
            .unwrap_or(block.effective);
        let due = self.due_date(date, settings)?;
        let paid = settings["mark_as_paid"] == true;
        ensure!(paid || settings["payment_external_id"].is_null());
        let mut invoice = self.document(total, date, settings)?;
        let id = invoice["id"].as_str().unwrap().to_owned();
        let item = settings["item_id"].as_str().unwrap_or("Credits");
        let (line_id, price, end) = if let Some(a) = &block.allocation {
            invoice["subscription"] = json!({"id":a.subscription});
            invoice["invoice_source"] = json!("subscription");
            (
                format!("{id}_{}", a.interval),
                settings["price"].clone(),
                settings["end"].clone(),
            )
        } else {
            let name = self
                .state
                .resources
                .get("catalog")
                .and_then(|c| c["items"][item]["name"].as_str())
                .unwrap_or("Credits");
            let price = invoices::one_time_price(
                &format!("price_{id}"),
                self.state.now(),
                &invoice["currency"],
                &json!({"id":item,"name":name}),
                name,
                &number(block.initial),
                &json!({"unit_amount":block.basis}),
            );
            (
                format!("funding_{id}"),
                price,
                json!(self.calendar(date, 1, "day")?),
            )
        };
        invoice["service_period_start"] = json!(date);
        invoice["service_period_end"] = end.clone();
        invoice["line_items"] = json!([{"id":line_id,"price":price,"quantity":number(block.initial),
            "amount":money(total),"subtotal":money(total),"credits_applied":"0",
            "name":price["name"],"adjustments":[],"grouping":null,
            "adjusted_subtotal":money(total),"partially_invoiced_amount":"0",
            "sub_line_items":[],"tax_amounts":[],"filter":null,"usage_customer_ids":null,
            "start_date":date,"end_date":end}]);
        self.state.resources.insert(format!("ledger.purchase.{id}"),json!({"due":due,"paid":paid,"block_id":block.id,
            "require_successful_payment":settings["require_successful_payment"] == true,
            "net_terms":settings["net_terms"],"due_date":settings["custom_due_date"].as_str().map(|_|due),
            "payment_external_id":settings["payment_external_id"],"item_id":item,
            "amount":block.initial,"basis":block.basis,"top_up":block.top_up}));
        if date <= self.state.now() {
            self.issue(&mut invoice, due, paid)?;
        } else {
            self.schedule(&block.unit, date)?;
        }
        self.state
            .resources
            .insert(invoice_key(&id), invoice.clone());
        Ok(invoice)
    }

    // Future grants are visible before issuance. Keep the grant, increment,
    // invoice and line identities stable across edits and unscheduling.
    pub(super) fn resize_scheduled(
        &mut self,
        i: usize,
        amount: Decimal,
        cost: Decimal,
    ) -> Result<()> {
        let b = &mut self.book.blocks[i];
        ensure!(b.effective > self.state.now() && b.origin.is_none());
        b.balance += amount - b.initial;
        ensure!(b.balance >= ZERO);
        b.initial = amount;
        let entry = self
            .book
            .entries
            .iter_mut()
            .find(|r| r["entry_type"] == "increment" && r["credit_block"]["id"] == b.id)
            .context("scheduled increment")?;
        self.book.superseded.push(entry.clone());
        entry["amount"] = number(amount);
        for id in &b.funding {
            let total = json!(money(amount.checked_mul(cost).context("allocation total")?));
            let inv = self
                .state
                .resources
                .get_mut(&invoice_key(id))
                .context("allocation invoice")?;
            ensure!(inv["status"] == "draft");
            for field in ["subtotal", "total", "amount_due"] {
                inv[field] = total.clone();
            }
            let line = &mut inv["line_items"][0];
            line["quantity"] = number(amount);
            for field in ["subtotal", "adjusted_subtotal", "amount"] {
                line[field] = total.clone();
            }
            entry["created_invoices"] = json!([inv]);
            self.state
                .resources
                .get_mut(&format!("ledger.purchase.{id}"))
                .context("allocation purchase")?["amount"] = json!(amount);
        }
        Ok(())
    }

    fn activate(&mut self, id: &str) -> Option<String> {
        let b = self
            .book
            .blocks
            .iter_mut()
            .find(|b| !b.deleted && b.pending && b.funding.iter().any(|f| f == id))?;
        b.pending = false;
        b.funded_after = Some(self.book.sequence);
        b.activated = Some(self.state.now());
        Some(b.unit.clone())
    }

    pub(super) fn issue_draft(&mut self, id: &str) -> Result<bool> {
        let key = invoice_key(id);
        let Some(invoice) = self.state.resources.get(&key) else {
            return Ok(false);
        };
        if invoice["status"] != "draft"
            || self
                .when(&invoice["invoice_date"])?
                .is_none_or(|t| t > self.state.now())
        {
            return Ok(false);
        }
        let mut invoice = invoice.clone();
        let data = &self.state.resources[&format!("ledger.purchase.{id}")];
        self.issue(
            &mut invoice,
            serde_json::from_value(data["due"].clone())?,
            data["paid"] == true,
        )?;
        let activated = invoice["status"] == "paid" && self.activate(id).is_some();
        self.state.resources.insert(key, invoice);
        Ok(activated)
    }

    pub(super) fn reverse_invoice(&mut self, id: &str) -> Result<Value> {
        let key = invoice_key(id);
        let mut invoice = self
            .state
            .resources
            .get(&key)
            .context("invoice missing")?
            .clone();
        ensure!(invoice["status"] == "issued");
        ensure!(
            !self
                .state
                .resources
                .contains_key(&format!("payments.pending.{id}"))
        );
        let delta = crate::payments::applied_cash(&invoice)?;
        if !delta.is_zero() {
            let reversal =
                self.post_cash(delta, "return_from_voiding", Some(id), None, Value::Null)?;
            invoice["customer_balance_transactions"]
                .as_array_mut()
                .unwrap()
                .push(reversal);
        }
        invoice["status"] = json!("void");
        invoice["auto_collection"]["next_attempt_at"] = Value::Null;
        crate::payments::tax::reverse(self.state, &invoice, None)?;
        invoice["voided_at"] = json!(self.state.now());
        self.state.resources.insert(key, invoice.clone());
        // A purchase and its expiry transfers share one invoice and unit.
        // Evaluate only after every linked block and the originating rule
        // have been removed from the available pool.
        let mut changed_unit = None;
        for i in 0..self.book.blocks.len() {
            let b = &self.book.blocks[i];
            if !b.funding.iter().any(|f| f == id) {
                continue;
            }
            if b.available(self.state.now()) {
                changed_unit = Some(b.unit.clone());
            }
            if let Some(rule) = self.book.rules.get(&b.unit)
                && b.top_up.as_deref() == rule.wire["id"].as_str()
            {
                self.book.rules.remove(&b.unit);
            }
            if b.balance > ZERO {
                self.void_block(i, b.balance, credits::AUTOMATIC)?;
            }
            self.book.blocks[i].pending = false;
        }
        if let Some(unit) = changed_unit {
            self.evaluate(&unit)?;
        }
        Ok(invoice)
    }

    pub(super) fn delete_block(&mut self, i: usize) -> Result<()> {
        let b = &self.book.blocks[i];
        // Transferred funds share one purchase. Deleting either side alone
        // would duplicate the refund or orphan the other half.
        ensure!(
            b.origin.is_none()
                && !self
                    .book
                    .blocks
                    .iter()
                    .any(|v| v.origin.as_ref() == Some(&b.id))
        );
        let unit = b.unit.clone();
        self.delete_blocks(&[i])?;
        self.evaluate(&unit)
    }

    // Remove every transfer before replay can choose any of them again.
    // A single funding document can be referenced by an entire transfer chain.
    pub(super) fn delete_blocks(&mut self, indices: &[usize]) -> Result<()> {
        let mut funding = BTreeSet::new();
        for &i in indices {
            let b = &mut self.book.blocks[i];
            b.deleted = true;
            b.pending = false;
            b.balance = ZERO;
            funding.extend(b.funding.iter().cloned());
        }
        for id in &funding {
            let key = invoice_key(id);
            let mut inv = self.state.resources[&key].clone();
            match inv["status"].as_str() {
                Some("draft") => {
                    self.state.resources.remove(&key);
                    self.state
                        .resources
                        .remove(&format!("ledger.purchase.{id}"));
                }
                Some("issued") => {
                    self.reverse_invoice(id)?;
                }
                Some("paid") => {
                    if let Some((note, amount)) =
                        crate::payments::refund_purchase(self.state, &mut inv)?
                    {
                        self.state.resources.insert(key, inv);
                        self.post_cash(
                            amount,
                            "credit_note_applied",
                            Some(id),
                            Some(&note),
                            Value::Null,
                        )?;
                    }
                }
                Some("void") => {}
                _ => anyhow::bail!("unsupported funding status"),
            }
        }
        for &i in indices {
            self.replay_deleted(&self.book.blocks[i].clone())?;
        }
        Ok(())
    }
}
