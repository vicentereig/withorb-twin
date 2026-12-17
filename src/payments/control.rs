//! Scope-bound synthetic inputs. These never register public API paths.
use super::*;
use crate::runtime::Runtime;
use serde::Deserialize;

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Action {
    Settlement {
        transaction: String,
        success: bool,
        received: Instant,
    },
    Notification {
        invoice: String,
        event: String,
        category: String,
        amount: String,
    },
    VoidAdjustment {
        note: String,
    },
    Mute {
        invoice: String,
        muted: bool,
    },
}

impl Action {
    pub(crate) fn apply(self, s: &mut State, r: &Runtime) -> Result<Value> {
        match self {
            Self::Settlement {
                transaction,
                success,
                received,
            } => {
                if !resolve(s, &transaction, success, received)? {
                    return Ok(json!({"applied":false}));
                }
                crate::ledger::reconcile(s, r)?;
                crate::invoices::reconcile(s, r)?;
            }
            Self::Notification {
                invoice,
                event,
                category,
                amount,
            } => {
                notify(
                    s,
                    &invoice,
                    &event,
                    &category,
                    Decimal::from_str_exact(&amount)?,
                )?;
            }
            Self::VoidAdjustment { note } => {
                void_adjustment(s, &note)?;
                reconcile(s, r.providers().get("payments").unwrap_or(&Value::Null))?;
                crate::providers::schedule_sweep(s, r)?;
            }
            Self::Mute { invoice, muted } => {
                let plan = s
                    .resources
                    .get_mut(&format!("payments.schedule.{invoice}"))
                    .context("schedule")?;
                ensure!(plan["dunning_schedule"]["status"] == "active");
                plan["muted"] = json!(muted);
            }
        }
        Ok(json!({"applied":true}))
    }
}
