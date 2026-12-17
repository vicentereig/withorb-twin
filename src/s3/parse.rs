use super::Fixture;
use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::collections::BTreeSet;

// A bad value can be attributed to one record once framing is known.
// Never persist the decoder error, which may contain the original value.
pub(super) type Row = Result<Value, &'static str>;

// csv::Reader deliberately accepts unterminated quotes. Check framing before
// decoding so one broken quoted field cannot absorb the following records.
fn check_quotes(bytes: &[u8]) -> Result<()> {
    enum Field {
        Start,
        Bare,
        Quoted,
        Closed,
    }
    use Field::*;
    let mut field = Start;
    for &byte in bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes) {
        field = match (field, byte) {
            (Quoted, b'"') => Closed,
            (Quoted, _) => Quoted,
            (_, b',' | b'\r' | b'\n') => Start,
            (Start | Closed, b'"') => Quoted,
            (Bare, b'"') | (Closed, _) => bail!("Invalid CSV quote"),
            _ => Bare,
        };
    }
    ensure!(!matches!(field, Quoted), "Unterminated CSV field");
    Ok(())
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum CsvType {
    Number,
    Boolean,
    String,
}

pub(super) fn recognized(name: &str) -> bool {
    matches!(
        name,
        "event_name"
            | "timestamp"
            | "idempotency_key"
            | "customer_id"
            | "external_customer_id"
            | "properties"
    )
}

impl Fixture {
    fn map(&self, row: Value) -> Result<Value> {
        let Value::Object(input) = row else {
            bail!("Expected an event object")
        };
        let mut event = Map::new();
        let mut extras = Map::new();
        for (name, value) in input {
            let field = self.mapping.get(&name).unwrap_or(&name);
            if recognized(field) {
                ensure!(
                    event.insert(field.clone(), value).is_none(),
                    "Ambiguous mapping"
                );
            } else {
                extras.insert(name, value);
            }
        }
        let properties = event
            .entry("properties")
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .context("Expected properties object")?;
        for (key, value) in extras {
            ensure!(
                properties.insert(key, value).is_none(),
                "Ambiguous property"
            );
        }
        Ok(Value::Object(event))
    }

    fn csv_record(&self, names: &csv::StringRecord, record: &csv::StringRecord) -> Row {
        if names.len() != record.len() {
            return Err("columns");
        }
        let mut row = Map::new();
        for (name, cell) in names.iter().zip(record) {
            let value = match self.csv_types.get(name) {
                None | Some(CsvType::String) => Value::String(cell.to_owned()),
                Some(CsvType::Number) => crate::json::from_slice(cell.as_bytes())
                    .ok()
                    .filter(Value::is_number)
                    .ok_or("conversion")?,
                Some(CsvType::Boolean) => Value::Bool(cell.parse().map_err(|_| "conversion")?),
            };
            row.insert(name.to_owned(), value);
        }
        self.map(Value::Object(row)).map_err(|_| "mapping")
    }

    pub(super) fn parse(&self, key: &str, bytes: &[u8]) -> Result<Vec<Row>> {
        let rows: Vec<Row> = if key.ends_with(".jsonl") {
            std::str::from_utf8(bytes)?
                .lines()
                .map(|line| {
                    let value = crate::json::from_slice(line.as_bytes())?;
                    Ok(self.map(value).map_err(|_| "mapping"))
                })
                .collect::<Result<_>>()?
        } else if key.ends_with(".csv") {
            check_quotes(bytes)?;
            let mut reader = csv::ReaderBuilder::new().flexible(true).from_reader(bytes);
            let names = reader.headers()?.clone();
            let mut seen = BTreeSet::new();
            ensure!(
                names.iter().all(|n| !n.is_empty() && seen.insert(n)),
                "Invalid CSV header"
            );
            reader
                .records()
                .map(|record| record.map(|r| self.csv_record(&names, &r)))
                .collect::<csv::Result<_>>()?
        } else {
            bail!("Unsupported object extension");
        };
        ensure!(!rows.is_empty(), "Empty file");
        Ok(rows)
    }
}
