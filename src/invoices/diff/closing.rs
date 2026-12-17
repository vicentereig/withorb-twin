//! Only final issuance commits the adjustment. During grace a new usage
//! report can reduce or eliminate the projected credit.
use super::*;

// Waiting for an earlier charge to issue is not a failed calculation.
#[derive(Debug)]
pub(in crate::invoices) struct PendingSource;

impl std::fmt::Display for PendingSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("closing credit requires finalized prior charges")
    }
}
impl std::error::Error for PendingSource {}

pub(in crate::invoices) fn billed(state: &State, doc: &Value, line: &Value) -> Result<Amount> {
    let mut left = lines::signed(&line["amount"])?;
    for summary in array(&doc["credit_notes"])
        .iter()
        .filter(|n| n["voided_at"].is_null())
    {
        let note = state
            .resources
            .get(&format!("terms.credit_note.{}", id(summary)))
            .context("credit note")?;
        let item_id = format!("{}_{}", id(note), id(line));
        for item in array(&note["line_items"])
            .iter()
            .filter(|i| id(i) == item_id)
        {
            left -= decimal(&item["amount"])?;
        }
    }
    Ok(left)
}

#[derive(Default)]
pub(super) struct UsageCredit {
    items: Vec<Value>,
}

impl UsageCredit {
    pub(super) fn add(
        &mut self,
        state: &State,
        doc: &Value,
        line: &Value,
        limit: Option<Decimal>,
    ) -> Result<Decimal> {
        let remaining = billed(state, doc, line)?;
        // A reversal reduces the billed prefix but cannot fund another note.
        let available = lines::round(&remaining)?.max(Decimal::ZERO);
        let amount = limit.map_or(available, |max| available.min(max));
        if amount.is_zero() {
            return Ok(amount);
        }
        let quantity = if limit.is_none() && amount == number(&line["amount"])? {
            line["quantity"].clone()
        } else {
            json!(0)
        };
        self.items.push(
            json!({"id":line["id"],"name":line["name"],"item_id":line["price"]["item"]["id"],
            "amount":money(amount),"quantity":quantity,"discounts":[],
            "start_time_inclusive":line["start_date"],"end_time_exclusive":line["end_date"]}),
        );
        Ok(amount)
    }

    pub(super) fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub(super) fn note(mut self, state: &State, doc: &Value, note: String) -> Result<Value> {
        // push_credit applies the original tax, adjustments and invoice cap.
        for item in &mut self.items {
            item["id"] = json!(format!("{note}_{}", id(item)));
        }
        Ok(
            json!({"id":note,"credit_note_number":note,"invoice_id":doc["id"],"created_at":state.now(),"voided_at":null,
            "billing_entity_id":doc["billing_entity_id"],"customer":doc["customer"],
            "reason":"Order change","memo":null,"credit_note_pdf":null,"line_items":self.items}),
        )
    }
}

impl InvoiceDiff {
    pub(in crate::invoices) fn closing(state: &State, bill: &Value) -> Result<Self> {
        let mut diff = Self::default();
        let settings = &state.resources[&meta(id(bill))];
        let Some(credits) = settings["closing_credits"]
            .as_object()
            .filter(|m| !m.is_empty())
        else {
            return Ok(diff);
        };
        let mut excess = BTreeMap::new();
        for (interval, amount) in credits {
            let line_id = format!("{}_{interval}", id(bill));
            let line = array(&bill["line_items"])
                .iter()
                .find(|l| id(l) == line_id)
                .context("closing line")?;
            excess.insert(interval.as_str(), (line, number(amount)?));
        }

        // Match the exact price interval and billing start, including
        // earlier regular cuts for cumulative prices. Consume the latest
        // charge first, then work backwards until the excess is covered.
        let close = instant(&bill["invoice_date"])?;
        let mut sources = Vec::new();
        for (k, doc) in &state.resources {
            if k.starts_with(PREFIX)
                && doc["subscription"]["id"] == bill["subscription"]["id"]
                && matches!(
                    doc["status"].as_str(),
                    Some("draft" | "issued" | "paid" | "synced")
                )
                && doc["id"] != bill["id"]
                && !doc["invoice_date"].is_null()
            {
                let date = instant(&doc["invoice_date"])?;
                // At a shared instant, a partial follows the regular cut
                // and preceding crossings. A final close may itself need
                // to compensate a partial made just before cancellation.
                let tied_source = if bill["invoice_source"] == "partial" {
                    doc["invoice_source"] != "partial"
                        || doc["invoice_number"].as_str() < bill["invoice_number"].as_str()
                } else {
                    doc["invoice_source"] == "partial"
                };
                if date < close || date == close && tied_source {
                    sources.push((date, doc));
                }
            }
        }
        sources
            .sort_by_key(|(date, doc)| (*date, doc["invoice_number"].as_str().unwrap_or_default()));
        for (date, doc) in sources.into_iter().rev() {
            let mut credit = UsageCredit::default();
            for (interval, (target, outstanding)) in &mut excess {
                // Match previous() per interval. A crossing at an intermediate
                // cut belongs to the next window, even if already finalized.
                if outstanding.is_zero()
                    || (date == close && settings["intermediate_credits"][*interval] == true)
                {
                    continue;
                }
                let line_id = format!("{}_{interval}", id(doc));
                let Some(line) = array(&doc["line_items"]).iter().find(|l| {
                    id(l) == line_id
                        && l["price"]["id"] == target["price"]["id"]
                        && l["start_date"] == target["start_date"]
                }) else {
                    continue;
                };
                if doc["status"] == "draft" && number(&line["amount"])? > Decimal::ZERO {
                    return Err(PendingSource.into());
                }
                *outstanding -= credit.add(state, doc, line, Some(*outstanding))?;
            }
            if credit.is_empty() {
                continue;
            }
            let digest = crate::fixture::sha256(&serde_json::to_vec(&(id(bill), id(doc)))?);
            let note = credit.note(state, doc, format!("cn_{}", &digest[..24]))?;
            diff.push_credit(state, doc, note)?;
            if excess.values().all(|(_, amount)| amount.is_zero()) {
                return Ok(diff);
            }
        }
        anyhow::bail!("closing credit requires finalized prior charges")
    }
}
