use super::*;
use num_bigint::BigInt;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum Axis {
    Customer,
    Plan,
    SubscriptionPlan,
    Item,
    Price,
    Metric,
    Block,
    Invoice,
    CreditNote,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Line {
    pub id: String,
    pub currency: String,
    pub dimensions: BTreeMap<Axis, String>,
    pub(super) start: Date,
    pub(super) end: Date,
    service: Service,
    #[serde(default)]
    bills: Vec<Bill>,
    #[serde(default)]
    notes: Vec<Note>,
}

// Freeze billing details alongside the revision for replay after a close.
#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(super) struct InvoiceBasis {
    service_zone: String,
    account_zone: String,
    posted: String,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    reductions: BTreeMap<String, std::ops::Range<Date>>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Service {
    Fixed {
        amount: String,
    },
    Implementation {
        amount: String,
    },
    Usage {
        days: BTreeMap<Date, String>,
    },
    Prepaid {
        units: String,
        basis: String,
        draws: BTreeMap<Date, String>,
        expiry: Option<Date>,
    },
    // The upstream rater has already determined the shortfall and affected lines.
    Minimum {
        shortfall: String,
        lines: u32,
    },
    Discounted {
        days: BTreeMap<Date, String>,
        percent: String,
        discount: String,
    },
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Bill {
    invoice_date: Date,
    net: String,
    void_date: Option<Date>,
}

#[derive(Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
struct Note {
    id: String,
    date: Date,
    net: String,
    cancellation: Option<Date>,
    void_date: Option<Date>,
}

#[derive(Default, Clone, PartialEq, Eq)]
pub(super) struct Movement {
    pub earned: Amount,
    pub billed: Amount,
    // Prepaid obligations follow effective dates, independently of installments.
    pub obligated: Amount,
}

impl Movement {
    pub fn add(&mut self, other: &Self) {
        self.billed += &other.billed;
        self.earned += &other.earned;
        self.obligated += &other.obligated;
    }
    pub fn subtract(&mut self, other: &Self) {
        self.billed -= &other.billed;
        self.earned -= &other.earned;
        self.obligated -= &other.obligated;
    }
}

pub(super) type Schedule = BTreeMap<(Date, Option<String>), Movement>;

fn money(value: &str) -> Result<Amount> {
    decimal(&json!(value))
}

impl Line {
    // An unbilled line can be recognized before the invoice exists. Permit
    // its first bill to supply that one missing dimension, never a reassignment.
    pub(super) fn same_identity(&self, old: &Self) -> bool {
        if self.currency != old.currency {
            return false;
        }
        if self.dimensions == old.dimensions {
            return true;
        }
        if !old.bills.is_empty() || self.bills.is_empty() {
            return false;
        }
        let mut dimensions = self.dimensions.clone();
        dimensions.remove(&Axis::Invoice).is_some() && dimensions == old.dimensions
    }

    pub(super) fn schedule(&self, basis: Option<&InvoiceBasis>) -> Result<Schedule> {
        ensure!(!self.id.is_empty() && !self.currency.is_empty());
        ensure!(
            self.dimensions.contains_key(&Axis::Customer)
                && !self.dimensions.contains_key(&Axis::CreditNote)
        );
        ensure!(self.dimensions.values().all(|v| !v.is_empty()));
        let days = (self.end - self.start).num_days();
        ensure!((1..=36600).contains(&days));
        let period = self.start.iter_days().take(days as usize);
        let mut rows = Schedule::new();
        let mut prepaid = None;
        match &self.service {
            Service::Fixed { amount }
            | Service::Minimum {
                shortfall: amount, ..
            } => {
                let mut share = money(amount)? / BigInt::from(days);
                if let Service::Minimum { lines, .. } = &self.service {
                    ensure!(*lines > 0);
                    share /= BigInt::from(*lines);
                }
                for day in period.clone() {
                    rows.entry((day, None)).or_default().earned = share.clone();
                }
            }
            Service::Implementation { amount } => {
                rows.entry((self.start, None)).or_default().earned = money(amount)?;
            }
            Service::Usage { days } | Service::Discounted { days, .. } => {
                let mut remaining = Amount::default();
                let mut factor = money("1")?;
                if let Service::Discounted {
                    percent, discount, ..
                } = &self.service
                {
                    remaining = money(discount)?;
                    factor -= money(percent)? / BigInt::from(100);
                    ensure!(factor >= Amount::default());
                }
                for (&day, amount) in days {
                    ensure!((self.start..self.end).contains(&day));
                    // Match rating::adjust ordering (pinned guide, line 19413).
                    let gross = money(amount)?;
                    let used = remaining.clone().min(gross.clone());
                    remaining -= &used;
                    rows.entry((day, None)).or_default().earned = (gross - used) * &factor;
                }
            }
            Service::Prepaid {
                units,
                basis,
                draws,
                expiry,
            } => {
                ensure!(self.dimensions.contains_key(&Axis::Block));
                let basis = money(basis)?;
                let mut remaining = money(units)?;
                let funding = &remaining * &basis;
                ensure!(
                    funding == Amount::default() || self.dimensions.contains_key(&Axis::Invoice)
                );
                rows.entry((self.start, None)).or_default().obligated = funding.clone();
                prepaid = Some(funding);
                for (&day, units) in draws {
                    ensure!(
                        (self.start..self.end).contains(&day) && expiry.is_none_or(|e| day < e)
                    );
                    let units = money(units)?;
                    ensure!(units <= remaining, "overdraw");
                    remaining -= &units;
                    rows.entry((day, None)).or_default().earned += units * &basis;
                }
                if let Some(expiry) = expiry {
                    ensure!(*expiry >= self.start && *expiry <= self.end);
                    let day = expiry.succ_opt().context("expiry")?;
                    rows.entry((day, None)).or_default().earned += remaining * basis;
                }
            }
        }

        let mut billed = Amount::default();
        for bill in &self.bills {
            ensure!(self.dimensions.contains_key(&Axis::Invoice));
            let net = money(&bill.net)?;
            rows.entry((bill.invoice_date, None)).or_default().billed += &net;
            billed += &net;
            if let Some(day) = bill.void_date {
                ensure!(day >= bill.invoice_date);
                rows.entry((day, None)).or_default().billed -= &net;
                billed -= &net;
            }
        }
        if let Some(funding) = prepaid {
            ensure!(billed <= funding && self.notes.is_empty());
        } else {
            for row in rows.values_mut() {
                row.obligated = row.billed.clone();
            }
        }
        // Credits are bounded and prorated by the posted line amount, even
        // when reporting assigns a residual invoice cent to this line.
        let posted = basis.map(|b| money(&b.posted)).transpose()?;
        let mut credit_limit = posted.clone().unwrap_or(billed);
        let mut seen = std::collections::BTreeSet::new();
        let mut cancellation = None;
        let mut removed = BTreeMap::<Date, Amount>::new();
        for note in &self.notes {
            ensure!(!note.id.is_empty() && seen.insert(&note.id));
            let net = money(&note.net)?;
            let key = Some(note.id.clone());
            let row = rows.entry((note.date, key.clone())).or_default();
            row.billed -= &net;
            row.obligated -= &net;
            if let Some(date) = note.void_date {
                ensure!(date >= note.date);
                let reversal = rows.entry((date, key)).or_default();
                reversal.billed += &net;
                reversal.obligated += &net;
                continue;
            }
            ensure!(net <= credit_limit);
            credit_limit -= &net;
            if let Some(date) = note.cancellation {
                ensure!(
                    cancellation.is_none()
                        && matches!(self.service, Service::Fixed { .. })
                        && (self.start..self.end).contains(&date)
                );
                cancellation = Some((date, key, net));
                continue;
            }
            // Only quantity changes remove service. Manual credits spread
            // over the original period even if the caller supplied dates.
            let reduction = basis.and_then(|b| b.reductions.get(&note.id));
            let window = reduction.cloned().unwrap_or(self.start..self.end);
            ensure!(
                self.start <= window.start && window.start < window.end && window.end <= self.end
            );
            let share = net / BigInt::from((window.end - window.start).num_days());
            for day in window.start.iter_days().take_while(|d| *d < window.end) {
                rows.entry((day, key.clone())).or_default().earned -= &share;
                if reduction.is_some() {
                    *removed.entry(day).or_default() += &share;
                }
            }
        }
        // Note IDs have no temporal ordering. Reverse only service still
        // owed after all reductions, including ones later than a backdate.
        if let Some((date, key, net)) = cancellation {
            let mut reversed = Amount::default();
            let mut prior = Amount::default();
            for day in period.filter(|d| *d >= date) {
                let mut amount = rows[&(day, None)].earned.clone();
                if let Some(reduction) = removed.get(&day) {
                    amount -= reduction;
                    prior += reduction;
                }
                reversed += &amount;
                rows.entry((day, key.clone())).or_default().earned -= amount;
            }
            // Keep the difference between exact daily shares and posted
            // cents on the last served day. Never earn it after termination.
            if net != reversed {
                let expected = match &posted {
                    Some(amount) => {
                        amount * BigInt::from((self.end - date).num_days()) / BigInt::from(days)
                            - prior
                    }
                    None => reversed.clone(),
                };
                ensure!(
                    date > self.start && matches_cancellation(basis, date, expected, &net),
                    "cancellation does not match service"
                );
                rows.entry((date.pred_opt().context("last service day")?, key))
                    .or_default()
                    .earned += reversed - net;
            }
        }
        // Compute and reverse whole service days first. Two local midnights
        // can land on the same account date across a DST change. Billing and
        // note action dates are already account-local and must not move.
        if let Some(basis) = basis.filter(|b| b.service_zone != b.account_zone) {
            return basis.project(rows);
        }
        Ok(rows)
    }
}

// A backdate before a reduction subtracts the entire posted credit. A
// later cutoff splits that credit, so its share may carry up to half a
// cent of prior rounding before billing rounds the cancellation itself.
fn matches_cancellation(
    basis: Option<&InvoiceBasis>,
    date: Date,
    expected: Amount,
    net: &Amount,
) -> bool {
    let split = basis.map_or(0, |b| {
        b.reductions
            .values()
            .filter(|r| r.start < date && date < r.end)
            .count()
    });
    let allowance = Amount::new(BigInt::from(split), BigInt::from(2));
    let scale = BigInt::from(100);
    let cents = net * &scale;
    let exact = expected * scale;
    cents.is_integer()
        && (&exact - &allowance).round() <= cents
        && cents <= (exact + allowance).round()
}

impl InvoiceBasis {
    fn project(&self, rows: Schedule) -> Result<Schedule> {
        let service = Calendar::new(&self.service_zone)?;
        let account = Calendar::new(&self.account_zone)?;
        let mut projected = Schedule::new();
        for ((day, note), mut row) in rows {
            if row.earned != Amount::default() {
                let at = account.date(service.parse(&day.to_string())?)?;
                projected.entry((at, note.clone())).or_default().earned +=
                    std::mem::take(&mut row.earned);
            }
            if row != Movement::default() {
                projected.entry((day, note)).or_default().add(&row);
            }
        }
        Ok(projected)
    }
}

fn signed(value: &Value) -> Result<Amount> {
    match value.as_str().and_then(|s| s.strip_prefix('-')) {
        Some(magnitude) => Ok(-money(magnitude)?),
        None => decimal(value),
    }
}

// Billing sums exact unconverted advance charges before rounding the
// document. Allocate only the resulting difference, in descending order of
// rounding error with frozen line order breaking ties. Never use amount_due
// (affected by settlement), or re-rate converted and partial charges.
fn invoice_net(original: &Value, item: &Value) -> Result<String> {
    let mut residual = decimal(&original["total"])?;
    let mut candidates = Vec::new();
    for row in original["line_items"].as_array().context("lines")? {
        let posted = signed(&row["amount"])?;
        residual -= &posted;
        for tax in row["tax_amounts"].as_array().context("taxes")? {
            residual -= signed(&tax["amount"])?;
        }
        let price = &row["price"];
        if price["billing_mode"] == "in_advance"
            && price["conversion_rate"].is_null()
            && price["conversion_rate_config"].is_null()
        {
            candidates.push((signed(&row["adjusted_subtotal"])? - posted, &row["id"]));
        }
    }
    let mut net = decimal(&item["amount"])?;
    if residual != Amount::default() {
        let cent = money("0.01")?;
        let step = if residual > Amount::default() {
            cent
        } else {
            -cent
        };
        let count = residual / &step;
        ensure!(count.is_integer(), "fractional cent");
        let count = usize::try_from(count.numer())?;
        candidates.retain(|(error, _)| error * &step > Amount::default());
        ensure!(count <= candidates.len(), "unexplained invoice difference");
        candidates.sort_by(|a, b| {
            if step > Amount::default() {
                b.0.cmp(&a.0)
            } else {
                a.0.cmp(&b.0)
            }
        });
        if candidates[..count].iter().any(|(_, id)| **id == item["id"]) {
            net += step;
        }
    }
    Ok(display(&net))
}

/// Snapshot a real fixed fee. Usage and purchases need daily attribution
/// from the upstream journal, which the amount on a bill cannot supply.
pub(super) fn from_invoice(
    state: &State,
    invoice: &str,
    line: &str,
    implementation: bool,
    zone: &str,
) -> Result<(Line, Option<InvoiceBasis>)> {
    let doc = state
        .resources
        .get(&format!("customer.invoice.{invoice}"))
        .context("invoice")?;
    ensure!(doc["issued_at"].is_string());
    let original = state
        .resources
        .get(&format!("invoice.original.{invoice}"))
        .context("issue snapshot")?;
    let item = original["line_items"]
        .as_array()
        .context("lines")?
        .iter()
        .find(|l| l["id"] == line)
        .context("line")?;
    let price = &item["price"];
    ensure!(price["price_type"] == "fixed_price" && price["credit_allocation"].is_null());
    let cal = Calendar::new(zone)?;
    let date = |v: &Value| cal.date(cal.parse(v.as_str().context("date")?)?);
    let payer = original["customer"]["id"].as_str().context("payer")?;
    let sub = original["subscription"]["id"]
        .as_str()
        .map(|id| crate::subscriptions::load(state, id))
        .transpose()?
        .flatten();
    let service_zone = match &sub {
        Some(sub) => sub.zone.clone(),
        None => crate::customers::resolve(state, Some(payer), None)
            .and_then(|c| c["timezone"].as_str().map(str::to_owned))
            .context("customer timezone")?,
    };
    let service = Calendar::new(&service_zone)?;
    let at = service.parse(item["start_date"].as_str().context("service")?)?;
    let start = service.date(at)?;
    let mut end = service.date(service.parse(item["end_date"].as_str().context("service")?)?)?;
    if start == end && implementation {
        end = start.succ_opt().context("service")?;
    }
    let mut dimensions = BTreeMap::from([
        (Axis::Invoice, invoice.into()),
        (Axis::Customer, payer.into()),
        (
            Axis::Item,
            price["item"]["id"].as_str().context("item")?.into(),
        ),
        (Axis::Price, price["id"].as_str().context("price")?.into()),
    ]);
    if let Some(plan) = plan(state, original, at)? {
        dimensions.insert(Axis::Plan, plan.clone());
        dimensions.insert(Axis::SubscriptionPlan, plan);
    }
    let cancelled = sub.and_then(|sub| sub.end);
    let void_date = doc["voided_at"]
        .as_str()
        .map(|_| date(&doc["voided_at"]))
        .transpose()?;
    let mut reductions = vec![];
    let mut windows = BTreeMap::new();
    let mut terminal = None;
    for note in notes(state, invoice) {
        let id = note["id"].as_str().context("note")?;
        let key = format!("{id}_{line}");
        if let Some(row) = note["line_items"]
            .as_array()
            .context("note lines")?
            .iter()
            .find(|l| l["id"] == key)
        {
            // Voiding a credited bill removes only the outstanding net.
            let note_void = note["voided_at"]
                .as_str()
                .map(|_| date(&note["voided_at"]))
                .transpose()?;
            if !implementation
                && note_void.or(void_date).is_none()
                && decimal(&row["quantity"])? > Amount::default()
            {
                let from = service.parse(
                    row["start_time_inclusive"]
                        .as_str()
                        .context("credit start")?,
                )?;
                let to =
                    service.parse(row["end_time_exclusive"].as_str().context("credit end")?)?;
                windows.insert(id.to_owned(), service.date(from)?..service.date(to)?);
                if Some(from) == cancelled {
                    // A backdated cancellation can coincide with an earlier
                    // seat change. Invoice summaries retain posting order.
                    let position = doc["credit_notes"]
                        .as_array()
                        .context("notes")?
                        .iter()
                        .position(|n| n["id"] == id)
                        .context("posted note")?;
                    terminal = terminal.max(Some((position, reductions.len())));
                }
            }
            reductions.push(Note {
                id: id.into(),
                date: date(&note["created_at"])?,
                void_date: note_void.or(void_date),
                net: row["amount"].as_str().context("reduction")?.into(),
                cancellation: None,
            });
        }
    }
    let net = invoice_net(original, item)?;
    let posted = item["amount"].as_str().context("net")?;
    if let Some((_, index)) = terminal {
        let note = &mut reductions[index];
        let window = windows.remove(&note.id).context("cancellation")?;
        ensure!(window.end == end);
        note.cancellation = Some(window.start);
    }
    let invoice_basis =
        (service_zone != zone || posted != net || !windows.is_empty()).then(|| InvoiceBasis {
            service_zone,
            account_zone: zone.to_owned(),
            posted: posted.to_owned(),
            reductions: windows,
        });
    let amount = if void_date.is_some() {
        "0".into()
    } else {
        net.clone()
    };
    let line = Line {
        id: line.into(),
        currency: original["currency"].as_str().context("currency")?.into(),
        dimensions,
        start,
        end,
        service: if implementation {
            Service::Implementation { amount }
        } else {
            Service::Fixed { amount }
        },
        bills: vec![Bill {
            invoice_date: date(&original["invoice_date"])?,
            net,
            void_date,
        }],
        notes: reductions,
    };
    Ok((line, invoice_basis))
}
