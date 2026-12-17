use super::*;
use std::collections::BTreeSet;

/// Preserve the issuance snapshot. The current amount_due can be zero after
/// payment and cannot reconstruct a customer's historical receivables.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receivable {
    invoice: Value,
    timezone: String,
    plan: Option<String>,
    payment_received_at: Option<Instant>,
    paid_at: Option<Instant>,
    voided_at: Option<Instant>,
    #[serde(default)]
    credits: Vec<Credit>,
    #[serde(skip)]
    cash_changes: Vec<(Instant, Amount)>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credit {
    id: String,
    created_at: Instant,
    voided_at: Option<Instant>,
    total: String,
}

fn field<'a>(row: &'a Value, key: &str) -> Result<&'a str> {
    row[key]
        .as_str()
        .filter(|v| !v.is_empty())
        .context("invoice field")
}

// Issuance already includes applied cash in amount_due. The invoice ledger
// appends releases and reapplications, possibly at the very same instant.
fn cash_changes(original: &Value, current: &Value) -> Result<Vec<(Instant, Amount)>> {
    fn rows(invoice: &Value) -> &[Value] {
        invoice["customer_balance_transactions"]
            .as_array()
            .map_or(&[], Vec::as_slice)
    }

    rows(current)
        .strip_prefix(rows(original))
        .context("invoice cash history diverged from issuance")?
        .iter()
        .map(|row| {
            let amount = decimal(&row["amount"])?;
            let change = match field(row, "type")? {
                "increment" => amount,
                "decrement" => -amount,
                _ => anyhow::bail!("unknown cash transaction type"),
            };
            Ok((field(row, "created_at")?.parse()?, change))
        })
        .collect()
}

pub fn aging(documents: &[Receivable], currency: &str, as_of: Date) -> Result<Value> {
    ensure!(!currency.is_empty());
    let mut rows = vec![];
    let mut totals = BTreeMap::<_, Amount>::new();
    let mut seen = BTreeSet::new();
    for doc in documents {
        let inv = &doc.invoice;
        if field(inv, "currency")? != currency || inv["status"] == "draft" {
            continue;
        }
        ensure!(matches!(field(inv, "status")?, "issued" | "synced"));
        let id = field(inv, "id")?;
        ensure!(seen.insert(id));
        let cal = Calendar::new(&doc.timezone)?;
        let until = cal.parse(&as_of.succ_opt().context("date")?.to_string())?;
        if cal.parse(field(inv, "issued_at")?)? >= until
            || doc
                .payment_received_at
                .or(doc.paid_at)
                .is_some_and(|at| at < until)
            || doc.voided_at.is_some_and(|at| at < until)
        {
            continue;
        }
        let mut due = decimal(&inv["amount_due"])?;
        for (at, change) in &doc.cash_changes {
            if *at < until {
                due += change;
            }
        }
        let mut ids = BTreeSet::new();
        for credit in &doc.credits {
            ensure!(ids.insert(&credit.id));
            if credit.created_at < until && credit.voided_at.is_none_or(|at| at >= until) {
                due -= decimal(&json!(credit.total))?;
            }
        }
        // Overlapping cash and notes can restore cash but never create negative AR.
        if due <= Amount::default() {
            continue;
        }
        let days = (as_of - cal.date(cal.parse(field(inv, "due_date")?)?)?).num_days();
        let bucket = match days {
            ..=0 => "current",
            1..=30 => "1-30",
            31..=60 => "31-60",
            61..=90 => "61-90",
            _ => "91+",
        };
        let plan = if inv["subscription"].is_null() {
            None
        } else {
            doc.plan.as_ref()
        };
        *totals.entry(bucket).or_default() += &due;
        rows.push(
            json!({"invoice":id,"customer":field(&inv["customer"],"id")?,
            "plan":plan,"bucket":bucket,"amount":display(&due)}),
        );
    }
    let totals: BTreeMap<_, _> = totals.iter().map(|(k, v)| (k, display(v))).collect();
    Ok(json!({"as_of":as_of,"currency":currency,"rows":rows,"totals":totals}))
}

/// Resolve issuance and later adjustments separately so a receipt or a void
/// today cannot erase the receivable from yesterday's report.
pub(super) fn live(state: &State, currency: &str, as_of: Date) -> Result<Value> {
    let mut docs = vec![];
    for (key, current) in &state.resources {
        let Some(id) = key.strip_prefix("customer.invoice.") else {
            continue;
        };
        if current["currency"] != currency || current["issued_at"].is_null() {
            continue;
        }
        let original = state
            .resources
            .get(&format!("invoice.original.{id}"))
            .unwrap_or(current);
        let mut invoice = original.clone();
        invoice["status"] = json!("issued");
        let Some(customer) =
            crate::customers::resolve(state, Some(field(&invoice["customer"], "id")?), None)
        else {
            continue;
        };
        let timezone = field(&customer, "timezone")?.to_owned();
        let at = Calendar::new(&timezone)?.parse(field(&invoice, "invoice_date")?)?;
        let mut credits = vec![];
        for n in notes(state, id).filter(|n| n["type"] == "adjustment") {
            credits.push(Credit {
                id: field(n, "id")?.into(),
                created_at: field(n, "created_at")?.parse()?,
                voided_at: serde_json::from_value(n["voided_at"].clone())?,
                total: field(n, "total")?.into(),
            });
        }
        docs.push(Receivable {
            plan: plan(state, &invoice, at)?,
            cash_changes: cash_changes(original, current)?,
            invoice,
            timezone,
            credits,
            payment_received_at: serde_json::from_value(current["payment_received_at"].clone())?,
            paid_at: serde_json::from_value(current["paid_at"].clone())?,
            voided_at: serde_json::from_value(current["voided_at"].clone())?,
        });
    }
    aging(&docs, currency, as_of)
}
