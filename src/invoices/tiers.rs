//! Each line covers the difference between two full prices. Reductions
//! consume the upper part of this range first. For bulk fees the higher
//! price can correspond to a smaller quantity.
use super::*;
use num_bigint::BigInt;

fn magnitude(q: &Amount) -> Amount {
    if q < &Amount::default() {
        -q
    } else {
        q.clone()
    }
}

pub(super) struct RatedService {
    lower: Amount,
    pub remaining: Amount,
    // Exclusive lower bound is fixed. Each upper bound is inclusive.
    spans: Vec<(Amount, i64)>,
    cycle_days: i64,
}

impl RatedService {
    pub fn charge<'a>(
        cal: &Calendar,
        p: &'a Interval,
        start: Instant,
        end: Instant,
        increase: Option<&Amount>,
        through: Option<Instant>,
        basis: &mut Value,
    ) -> Result<(Line<'a>, Self)> {
        let upper = decimal(&subscriptions::fixture::quantity(p, start))?;
        let delta = increase.unwrap_or(&upper);
        let service = Self::new(cal, p, start, end, &upper - delta, upper.clone(), through)?;
        let billed = service.value_days(&p.price)?;
        *basis = json!({"lower":display(&service.lower),"units":display(&service.remaining),
            "value_days":display(&billed)});
        if p.price["model_type"] == "bulk" {
            // The unsigned line quantity cannot recover the starting band.
            basis["upper"] = json!(display(&upper));
        }
        let mut line = Line::new(
            &p.price,
            magnitude(delta),
            billed / BigInt::from(service.cycle_days),
        );
        let days: i64 = service.spans.iter().map(|(_, days)| days).sum();
        line.served_fraction = Amount::new(days.into(), service.cycle_days.into());
        Ok((line, service))
    }

    pub fn new(
        cal: &Calendar,
        p: &Interval,
        start: Instant,
        end: Instant,
        lower: Amount,
        mut upper: Amount,
        through: Option<Instant>,
    ) -> Result<Self> {
        let (lo, hi) = cal.period(
            p.anchor,
            Cycle::from_config(&p.price["billing_cycle_configuration"])?,
            start,
        )?;
        let cycle_days = (cal.date(hi)? - cal.date(lo)?).num_days();
        ensure!(cycle_days > 0, "billing cycle");
        let quantity = magnitude(&(&upper - &lower));
        let level = |q: &Amount| {
            if p.price["model_type"] == "bulk" {
                rating::rate(&p.price, q)
            } else {
                Ok(q.clone())
            }
        };
        let floor = level(&lower)?;
        let mut ceiling = level(&upper)?;
        let mut spans = Vec::new();
        let mut from = cal.date(start)?;
        if let Some(now) = through {
            for cut in p.transitions.iter().filter(|t| {
                start <= t.effective_date && t.effective_date < end && t.effective_date <= now
            }) {
                let next = decimal(&cut.quantity)?;
                let value = level(&next)?;
                if value < ceiling {
                    ceiling = value.max(floor.clone());
                    let date = cal.date(cut.effective_date)?;
                    spans.push((upper, (date - from).num_days()));
                    upper = if ceiling == floor {
                        lower.clone()
                    } else {
                        next
                    };
                    from = date;
                }
            }
        }
        // Credit quantities are descriptive. A bulk reprice can change
        // the amount without removing any units from the original line.
        let remaining = magnitude(&(&upper - &lower)).min(quantity);
        spans.push((upper, (cal.date(end)? - from).num_days()));
        Ok(Self {
            lower,
            remaining,
            spans,
            cycle_days,
        })
    }

    pub fn value_days(&self, price: &Value) -> Result<Amount> {
        let base = rating::rate(price, &self.lower)?;
        let mut total = Amount::default();
        for (upper, days) in &self.spans {
            total += (rating::rate(price, upper)? - &base) * BigInt::from(*days);
        }
        Ok(total)
    }

    pub fn part(&self, start: Amount, end: &Amount) -> (Amount, Amount) {
        let start = start.max(self.lower.clone());
        let units = |upper: &Amount| (upper.min(end) - &start).max(Amount::default());
        let quantity = units(&self.spans[0].0);
        let days: Amount = self
            .spans
            .iter()
            .map(|(upper, days)| units(upper) * BigInt::from(*days))
            .sum();
        (quantity, days / BigInt::from(self.cycle_days))
    }

    pub fn final_quantity(&self) -> &Amount {
        &self.spans.last().expect("closing span").0
    }

    pub fn upper(&self) -> &Amount {
        &self.spans[0].0
    }
}
