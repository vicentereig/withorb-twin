use super::*;
use crate::{rating, runtime::Runtime};
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proposal {
    name: String,
    #[serde(default)]
    prices: BTreeMap<String, Value>,
    adjustments: Option<Vec<Value>>,
}

/// Only the private, scope-checked Unix socket can invoke these commands.
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Action {
    Record {
        source: String,
        line: Box<Line>,
    },
    InvoiceLine {
        source: String,
        invoice: String,
        line: String,
        #[serde(default)]
        implementation: bool,
    },
    Lock {
        key: String,
        month: Date,
        status: Transition,
    },
    History,
    Report {
        currency: String,
        start: Date,
        end: Date,
        #[serde(default)]
        monthly: bool,
        #[serde(default)]
        axes: Vec<Axis>,
    },
    Aging {
        currency: String,
        as_of: Date,
    },
    Simulate {
        name: String,
        start: Instant,
        end: Instant,
        subscriptions: Vec<String>,
        scenarios: Vec<Proposal>,
    },
    CappedTiers {
        quantity: String,
        tiers: Value,
    },
}

impl Action {
    pub(crate) fn run(self, runtime: &Runtime) -> Result<Value> {
        match self {
            Self::Record { source, line } => {
                runtime.transaction(|s| Ok(json!({"recorded":record(s,source,*line)?})))
            }
            Self::InvoiceLine {
                source,
                invoice,
                line,
                implementation,
            } => runtime.transaction(|s| {
                let (line, basis) = journal::from_invoice(
                    s,
                    &invoice,
                    &line,
                    implementation,
                    &runtime.fixture()["timezone"],
                )?;
                Ok(json!({"recorded":record_revision(s,source,line,basis)?}))
            }),
            Self::Lock { key, month, status } => runtime.transaction(|s| {
                transition(s, runtime, month, status, &key)?;
                history(s)
            }),
            Self::History => runtime.read(history),
            Self::Report {
                currency,
                start,
                end,
                monthly,
                axes,
            } => runtime.read(|s| report(s, &currency, start, end, monthly, &axes)),
            Self::Aging { currency, as_of } => runtime.read(|s| aging::live(s, &currency, as_of)),
            Self::CappedTiers { quantity, tiers } => {
                let amount = rating::capped_tiers(&tiers, &decimal(&json!(quantity))?)?;
                Ok(json!({"amount":display(&amount)}))
            }
            Self::Simulate {
                name,
                start,
                end,
                subscriptions,
                scenarios,
            } => {
                let mut names = BTreeSet::new();
                let mut proposals = vec![];
                for p in scenarios {
                    ensure!(!p.name.is_empty() && names.insert(p.name.clone()));
                    proposals.push(rating::Scenario {
                        name: p.name,
                        prices: p.prices,
                        adjustments: p.adjustments,
                    });
                }
                let cohort: Vec<_> = subscriptions.iter().map(String::as_str).collect();
                runtime.read(|s| rating::simulate(s, &name, start, end, &cohort, &proposals))
            }
        }
    }
}
