use super::*;
use journal::{Movement, Schedule};

#[derive(Default)]
struct Totals {
    billed: Amount,
    recognized: Amount,
    deferred: Amount,
    unbilled: Amount,
}

impl Totals {
    fn render(&self) -> Value {
        json!({"billed":display(&self.billed), "recognized":display(&self.recognized),
            "deferred":display(&self.deferred),"unbilled":display(&self.unbilled)})
    }
}

// Balance changes must be computed before grouping. Netting across lines
// would erase simultaneous receivables and undelivered service obligations.
fn change(balance: &mut Amount, row: &Movement, totals: &mut Totals) {
    let old = balance.clone();
    *balance += &row.obligated - &row.earned;
    totals.deferred += balance.clone().max(Amount::default()) - old.clone().max(Amount::default());
    totals.unbilled += old.min(Amount::default()) - balance.clone().min(Amount::default());
    totals.billed += &row.billed;
    totals.recognized += &row.earned;
}

#[derive(Default)]
struct Delta {
    originals: Vec<Date>,
    value: Movement,
}

/// Account-local [start, end). Totals show period flows and closing balances.
/// Pivot rows show period flows and *changes* to the two balance accounts.
pub fn report(
    state: &State,
    currency: &str,
    start: Date,
    end: Date,
    monthly: bool,
    axes: &[Axis],
) -> Result<Value> {
    ensure!(start < end && !currency.is_empty());
    ensure!(axes.iter().collect::<std::collections::BTreeSet<_>>().len() == axes.len());
    let book = Book::load(state)?;
    let mut previous = BTreeMap::<&str, Schedule>::new();
    let mut events = Vec::new();
    let mut days = BTreeMap::<_, Movement>::new();
    let revisions = book
        .revisions
        .iter()
        .filter(|r| r.line.currency == currency);
    // Link accrued service to its eventual invoice only on dates that were
    // open when the link arrived. Later revisions must not move this cutoff.
    let mut invoices = BTreeMap::new();
    for rev in revisions.clone() {
        if rev.line.dimensions.contains_key(&Axis::Invoice) {
            invoices.entry(&rev.line.id).or_insert(rev);
        }
    }
    for rev in revisions {
        let line = &rev.line;
        let next = line.schedule(rev.invoice_basis.as_ref())?;
        let mut diff = next.clone();
        if let Some(old) = previous.insert(&line.id, next) {
            for (key, row) in old {
                diff.entry(key).or_default().subtract(&row);
            }
        }
        // Collapse backdated daily shares of a single correction into one
        // signed catch-up while retaining the original service dates.
        let mut deltas = BTreeMap::<_, Delta>::new();
        for ((original, note), movement) in diff {
            let at = rev.first_open.map_or(original, |d| original.max(d));
            if at >= end || movement == Movement::default() {
                continue;
            }
            let delta = deltas.entry((at, note, at != original)).or_default();
            delta.value.add(&movement);
            delta.originals.push(original);
        }
        for ((at, note, catch_up), delta) in deltas {
            let m = delta.value;
            if m == Movement::default() {
                continue;
            }
            let dimensions = invoices
                .get(&line.id)
                .filter(|r| r.first_open.is_none_or(|d| at >= d))
                .map_or(&line.dimensions, |r| &r.line.dimensions);
            days.entry((at, &line.id, note.clone(), dimensions))
                .or_default()
                .add(&m);
            if at >= start {
                events.push(json!({"source":rev.source,"recorded":rev.recorded,"line":line.id,
                    "start":line.start,"end":line.end,"dimensions":dimensions,"credit_note":note,"date":at,"original_dates":delta.originals,
                    "catch_up":catch_up,"obligated":display(&m.obligated),"recognized":display(&m.earned),"billed":display(&m.billed)}));
            }
        }
    }

    let mut totals = Totals::default();
    let mut balances = BTreeMap::<_, Amount>::new();
    let mut groups = BTreeMap::<_, Totals>::new();
    for ((day, id, note, dimensions), movement) in days {
        let balance = balances.entry(id).or_default();
        if day >= start {
            let period = if monthly {
                day.with_day(1).context("month")?
            } else {
                day
            };
            let dims: BTreeMap<_, _> = axes
                .iter()
                .map(|a| {
                    (
                        *a,
                        match a {
                            Axis::CreditNote => note.clone(),
                            _ => dimensions.get(a).cloned(),
                        },
                    )
                })
                .collect();
            let group = groups.entry((period, dims)).or_default();
            let before = balance.clone();
            change(balance, &movement, group);
            totals.recognized += &movement.earned;
            totals.billed += &movement.billed;
            debug_assert_eq!(*balance, before + &movement.obligated - &movement.earned);
        } else {
            *balance += movement.obligated - movement.earned;
        }
    }
    for value in balances.into_values() {
        totals.deferred += value.clone().max(Amount::default());
        totals.unbilled -= value.min(Amount::default());
    }
    let rows: Vec<_> = groups
        .into_iter()
        .map(|((date, dimensions), group)| {
            json!({"date":date,"dimensions":dimensions,"billed":display(&group.billed),
            "recognized":display(&group.recognized),"deferred_change":display(&group.deferred),
            "unbilled_change":display(&group.unbilled)})
        })
        .collect();
    Ok(json!({"currency":currency,"totals":totals.render(),"rows":rows,"events":events}))
}
