//! Purpose-limited projection for the balance probe. No raw serialization,
//! generic string passthrough, or diagnostics derived from untrusted input.
use crate::common::Reply;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;

/// One instance per account and run. The alias table is memory-only.
#[derive(Default)]
pub struct Projection {
    aliases: HashMap<&'static str, HashMap<String, String>>,
}

fn decimal(value: &Value) -> Result<&str> {
    let text = value.as_str().context("missing decimal string")?;
    let unsigned = text.strip_prefix('-').unwrap_or(text);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, "0"));
    ensure!(
        !whole.is_empty()
            && !fraction.is_empty()
            && whole
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit()),
        "invalid decimal"
    );
    Ok(text)
}

impl Projection {
    pub fn alias(&mut self, kind: &'static str, raw: &str) -> Result<String> {
        ensure!(!raw.is_empty(), "empty identifier");
        let ids = self.aliases.entry(kind).or_default();
        let n = ids.len() + 1;
        Ok(ids
            .entry(raw.into())
            .or_insert_with(|| format!("{kind}-{n}"))
            .clone())
    }

    fn id(&mut self, kind: &'static str, row: &Value) -> Result<String> {
        self.alias(kind, row["id"].as_str().context("missing id")?)
    }

    fn link(&mut self, kind: &'static str, row: &Value) -> Result<Value> {
        Ok(if row.is_null() {
            Value::Null
        } else {
            json!({"id":self.id(kind, row)?})
        })
    }

    fn transaction(&mut self, row: &Value) -> Result<Value> {
        let created = row["created_at"].as_str().context("missing date")?;
        ensure!(
            chrono::DateTime::parse_from_rfc3339(created).is_ok(),
            "invalid date"
        );
        ensure!(
            matches!(row["type"].as_str(), Some("increment" | "decrement"))
                && row["action"] == "manual_adjustment",
            "unexpected adjustment"
        );
        let mut out = json!({
            "id":self.id("transaction", row)?,
            "created_at":created,
            "type":row["type"],
            "action":row["action"],
            "amount":decimal(&row["amount"])?,
            "starting_balance":decimal(&row["starting_balance"])?,
            "ending_balance":decimal(&row["ending_balance"])?,
        });
        for kind in ["invoice", "credit_note"] {
            if let Some(value) = row.get(kind) {
                out[kind] = self.link(kind, value)?;
            }
        }
        Ok(out)
    }

    fn history(&mut self, body: &Value) -> Result<Value> {
        let rows = body["data"]
            .as_array()
            .context("missing rows")?
            .iter()
            .map(|row| self.transaction(row))
            .collect::<Result<Vec<_>>>()?;
        let page = &body["pagination_metadata"];
        let mut meta = json!({"has_more":page["has_more"].as_bool().context("pagination")?});
        if let Some(cursor) = page.get("next_cursor") {
            meta["next_cursor"] = match cursor {
                Value::Null => Value::Null,
                Value::String(raw) => json!(self.alias("cursor", raw)?),
                _ => anyhow::bail!("invalid cursor"),
            };
        }
        Ok(json!({"data":rows,"pagination_metadata":meta}))
    }

    pub fn reply(&mut self, step: &str, reply: &Reply) -> Result<Value> {
        let mut headers = json!({});
        for name in [
            "idempotency-key",
            "idempotent-replayed",
            "orb-dry-run",
            "transient-error",
        ] {
            let mut values = reply.headers.get_all(name).iter();
            if let Some(value) = values.next() {
                ensure!(values.next().is_none(), "multiple response markers");
                let text = value.to_str().ok().context("invalid response marker")?;
                headers[name] = if name == "idempotency-key" {
                    json!(self.alias("key", text)?)
                } else {
                    ensure!(matches!(text, "true" | "false"), "invalid response flag");
                    json!(text)
                };
            }
        }
        let raw = &reply.body;
        let body = match (step, reply.status) {
            ("customer", 200) => {
                ensure!(raw["currency"] == "USD", "unexpected currency");
                json!({"id":self.id("customer",raw)?, "currency":"USD",
                    "balance":decimal(&raw["balance"])?,
                    "auto_collection":raw["auto_collection"].as_bool().context("collection flag")?,
                    "email_delivery":raw["email_delivery"].as_bool().context("delivery flag")?})
            }
            ("history", 200) => self.history(raw)?,
            ("increment", 200) => self.transaction(raw)?,
            ("conflict", 409) => {
                // Keep only the known public problem suffix. Other error text
                // requires manual review before this projection can expand.
                ensure!(
                    raw["status"] == 409
                        && raw["type"]
                            .as_str()
                            .is_some_and(|s| s.ends_with("#409-resource-conflict")),
                    "unknown conflict"
                );
                let mut problem = json!({"status":409, "type":"#409-resource-conflict"});
                for field in ["title", "detail"] {
                    if let Some(value) = raw.get(field) {
                        ensure!(
                            value == "Request key already in use",
                            "unreviewed error text"
                        );
                        problem[field] = value.clone();
                    }
                }
                problem
            }
            _ => anyhow::bail!("unreviewed response"),
        };
        Ok(json!({"status":reply.status,"headers":headers,"body":body}))
    }
}
