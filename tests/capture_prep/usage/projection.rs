//! Synthetic-only, one set of bindings per clean run. The reviewed tape is
//! also the field and string allowlist. Never serialize the raw response.
use crate::common::Reply;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Bindings(BTreeMap<&'static str, String>);

impl Bindings {
    pub fn bind(&mut self, alias: &'static str, raw: &Value) {
        let id = raw.as_str().expect("missing fixture ID");
        assert!(
            !id.is_empty()
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_-".contains(&b))
        );
        assert!(!self.0.values().any(|other| other == id));
        assert!(self.0.insert(alias, id.into()).is_none());
    }

    pub fn expand(&self, req: &mut Value) {
        match req {
            Value::String(s) => {
                for (alias, id) in &self.0 {
                    *s = s.replace(alias, id);
                }
            }
            Value::Object(o) => o.values_mut().for_each(|v| self.expand(v)),
            Value::Array(a) => a.iter_mut().for_each(|v| self.expand(v)),
            _ => {}
        }
    }

    // Only tape-selected objects and leaves can enter a projection. Keep
    // missing distinct from null and never silently drop extra array rows.
    fn project(&self, shape: &Value, raw: &Value) -> Value {
        match (shape, raw) {
            (Value::Object(fields), Value::Object(row)) => Value::Object(
                fields
                    .iter()
                    .filter_map(|(key, child)| {
                        row.get(key).map(|v| (key.clone(), self.project(child, v)))
                    })
                    .collect(),
            ),
            (Value::Array(fields), Value::Array(rows)) => Value::Array(
                rows.iter()
                    .enumerate()
                    .map(|(i, row)| {
                        fields
                            .get(i)
                            .map_or(Value::Null, |field| self.project(field, row))
                    })
                    .collect(),
            ),
            (Value::String(label), Value::String(s)) => {
                if let Some(id) = self.0.get(label.as_str()) {
                    if id == s {
                        return json!(label);
                    }
                } else if label == s
                    || (label.starts_with("#400-")
                        && s.strip_prefix("https://docs.withorb.com/reference/error-responses")
                            == Some(label))
                {
                    return json!(label);
                } else if money(label) && money(s) {
                    return json!(s);
                }
                json!({"withheld":true})
            }
            (Value::Number(_), Value::Number(_))
            | (Value::Bool(_), Value::Bool(_))
            | (Value::Null, Value::Null) => raw.clone(),
            _ => json!({"withheld":true}),
        }
    }

    pub fn reply(&self, expected: &Value, reply: &Reply) -> Value {
        let mut headers = json!({});
        for name in [
            "idempotency-key",
            "idempotent-replayed",
            "transient-error",
            "orb-dry-run",
            "orb-cache-updated-at",
            "orb-change",
            "retry-after",
        ] {
            let mut values = reply.headers.get_all(name).iter();
            if let Some(value) = values.next() {
                headers[name] = match value.to_str() {
                    Ok(s) if values.next().is_none() && expected["headers"][name] == s => json!(s),
                    _ => json!({"withheld":true}),
                };
            }
        }
        let body = self.project(&expected["body"], &reply.body);
        json!({"status":reply.status,"headers":headers,"body":body})
    }
}

fn money(s: &str) -> bool {
    s.split_once('.').is_some_and(|(whole, fraction)| {
        !whole.is_empty()
            && !fraction.is_empty()
            && whole
                .bytes()
                .chain(fraction.bytes())
                .all(|b| b.is_ascii_digit())
    })
}
