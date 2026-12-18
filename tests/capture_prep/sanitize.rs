//! Purpose-limited projection for the balance probe. No raw serialization,
//! generic string passthrough, or diagnostics derived from untrusted input.
use crate::common::Reply;
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::collections::HashMap;

// Exercise the acceptance boundary with invented canaries. This complements
// the field allowlist, and is not a scanner for arbitrary hosted secrets.
pub fn scan(text: &str) -> Result<()> {
    let lower = text.to_ascii_lowercase();
    ensure!(
        ![
            "canary",
            "@",
            "://",
            "bearer ",
            "provider_token",
            "set-cookie",
            "x-orb-signature",
            "synthetic-capture-retry",
            crate::common::KEY
        ]
        .iter()
        .any(|needle| lower.contains(needle)),
        "unsafe projection"
    );
    Ok(())
}

// Only known problem codes and the presence of reviewed field names may
// enter a status diagnostic. Never use an arbitrary suffix as a label.
fn problem(raw: &Value) -> Value {
    let mut out = json!({});
    if let Some(kind) = raw.get("type") {
        out["type"] = json!(match kind.as_str().and_then(|s| s.rsplit_once('#')) {
            Some((_, "409-resource-conflict")) => "#409-resource-conflict",
            Some((_, "400-request-validation-errors")) => "#400-request-validation-errors",
            _ => "[withheld]",
        });
    }
    if let Some(status) = raw.get("status") {
        out["status"] = match status.as_u64() {
            Some(code @ 400..=599) => json!(code),
            _ => json!("[withheld]"),
        };
    }
    for field in ["title", "detail"] {
        if let Some(value) = raw.get(field) {
            out[field] = if value == "Request key already in use" {
                value.clone()
            } else {
                json!("[withheld]")
            };
        }
    }
    out
}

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
    pub fn bound(payer: &str, key: &str) -> Result<Self> {
        let mut projection = Self::default();
        projection.alias("customer", payer)?;
        projection.alias("key", key)?;
        Ok(projection)
    }

    fn alias(&mut self, kind: &'static str, raw: &str) -> Result<String> {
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

    pub fn checked(&mut self, step: &str, retry: bool, reply: &Reply) -> Result<Value> {
        ensure!(
            self.aliases.contains_key("customer") && self.aliases.contains_key("key"),
            "missing identity bindings"
        );
        let out = self.reply(step, reply)?;
        // The echo on conflict is a twin-only expectation.
        let mut markers = json!({});
        if matches!(step, "increment" | "conflict") {
            markers["idempotency-key"] = json!("key-1");
        }
        if retry {
            markers["idempotent-replayed"] = json!("true");
        }
        ensure!(out["headers"] == markers, "unexpected response markers");
        let body = &out["body"];
        match step {
            "customer" => ensure!(body["id"] == "customer-1", "unexpected payer"),
            "increment" => ensure!(body["id"] == "transaction-1", "unexpected adjustment"),
            "history" => ensure!(
                body["data"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|row| row["id"] == "transaction-1"),
                "unexpected history reference"
            ),
            _ => {}
        }
        Ok(out)
    }

    pub fn reply(&mut self, step: &str, reply: &Reply) -> Result<Value> {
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
            _ => {
                let safe = problem(raw);
                if step != "conflict"
                    || reply.status != 409
                    || safe["status"] != 409
                    || safe["type"] != "#409-resource-conflict"
                {
                    let summary = json!({"status":reply.status,"problem":safe}).to_string();
                    scan(&summary)?;
                    anyhow::bail!("unexpected response: {summary}");
                }
                safe
            }
        };
        let mut headers = json!({});
        // The balance plan has no caching, change preview or delayed retry.
        for name in ["orb-cache-updated-at", "orb-change", "retry-after"] {
            ensure!(
                !reply.headers.contains_key(name),
                "unexpected response marker"
            );
        }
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
        let out = json!({"status":reply.status,"headers":headers,"body":body});
        scan(&out.to_string())?;
        Ok(out)
    }
}

#[test]
fn first_echo_must_match_prebound_identity_and_replay_markers_are_unique() {
    let entries = &crate::cassette()["interactions"];
    let mut projection = Projection::bound("payer", "expected").unwrap();
    let mut reply = Reply {
        status: 200,
        headers: Default::default(),
        body: entries[0]["reply"]["body"].clone(),
    };
    assert!(projection.checked("customer", false, &reply).is_err());
    reply.body["id"] = json!("payer");
    projection.checked("customer", false, &reply).unwrap();

    reply.body = entries[2]["reply"]["body"].clone();
    let key = "idempotency-key";
    let replay = "idempotent-replayed";
    assert!(projection.checked("increment", false, &reply).is_err());
    reply.headers.insert(key, "canary".parse().unwrap());
    assert!(projection.checked("increment", false, &reply).is_err());
    reply.headers.insert(key, "expected".parse().unwrap());
    reply.headers.append(key, "expected".parse().unwrap());
    assert!(projection.checked("increment", false, &reply).is_err());
    reply.headers.insert(key, "expected".parse().unwrap());
    projection.checked("increment", false, &reply).unwrap();
    for name in ["orb-cache-updated-at", "orb-change", "retry-after"] {
        reply.headers.insert(name, "canary".parse().unwrap());
        let err = projection.checked("increment", false, &reply).unwrap_err();
        scan(&err.to_string()).unwrap();
        reply.headers.remove(name);
    }
    assert!(projection.checked("increment", true, &reply).is_err());
    reply.headers.insert(replay, "false".parse().unwrap());
    assert!(projection.checked("increment", true, &reply).is_err());
    reply.headers.insert(replay, "true".parse().unwrap());
    assert!(projection.checked("increment", false, &reply).is_err());
    projection.checked("increment", true, &reply).unwrap();
    reply.headers.append(replay, "true".parse().unwrap());
    assert!(projection.checked("increment", true, &reply).is_err());
    reply.headers.insert(replay, "true".parse().unwrap());
    reply.body["id"] = json!("canary");
    assert!(projection.checked("increment", true, &reply).is_err());
    reply.headers.clear();
    reply.body = entries[10]["reply"]["body"].clone();
    reply.body["data"][0]["id"] = json!("canary");
    assert!(projection.checked("history", false, &reply).is_err());
}

#[test]
fn unfamiliar_problem_text_is_withheld_and_wrong_status_stops_replay() {
    let mut projection = Projection::bound("payer", "expected").unwrap();
    let mut reply = Reply {
        status: 409,
        headers: Default::default(),
        body: json!({"status":409, "type":"https://canary.invalid/#409-resource-conflict",
            "title":"canary", "extra":{"token":"canary"}}),
    };
    assert!(projection.checked("conflict", false, &reply).is_err());
    reply
        .headers
        .insert("idempotency-key", "expected".parse().unwrap());
    let safe = projection.checked("conflict", false, &reply).unwrap();
    assert_eq!(
        safe["body"],
        json!({"status":409,"type":"#409-resource-conflict","title":"[withheld]"})
    );
    for (step, status) in [
        ("conflict", 200),
        ("increment", 409),
        ("history", 429),
        ("customer", 503),
    ] {
        reply.status = status;
        let error = projection
            .checked(step, false, &reply)
            .unwrap_err()
            .to_string();
        scan(&error).unwrap();
        assert!(error.contains(&format!(r#""status":{status}"#)));
        assert!(error.contains("#409-resource-conflict"));
        assert!(error.contains("[withheld]"));
        assert!(!error.contains("detail"));
    }
    reply.status = 409;
    reply.body["type"] = json!("#canary");
    scan(
        &projection
            .checked("conflict", false, &reply)
            .unwrap_err()
            .to_string(),
    )
    .unwrap();
}
