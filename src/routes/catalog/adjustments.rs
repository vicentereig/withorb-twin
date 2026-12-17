use super::*;
use orb_twin::rating::{price_type_filter, validate_price_type_filters};

fn resolve(values: &mut Value, refs: &BTreeMap<String, String>) {
    if let Some(ids) = values.as_array_mut() {
        for id in ids {
            if let Some(replacement) = id.as_str().and_then(|v| refs.get(v)) {
                *id = json!(replacement);
            }
        }
    }
}

pub(super) fn remap(row: &mut Value, refs: &BTreeMap<String, String>) {
    resolve(&mut row["applies_to_price_ids"], refs);
    if let Some(filters) = row["filters"].as_array_mut() {
        for filter in filters.iter_mut().filter(|f| f["field"] == "price_id") {
            resolve(&mut filter["values"], refs);
        }
    }
}

fn fraction(number: &Value) -> Result<()> {
    if !number.as_f64().is_some_and(|n| (0.0..=1.0).contains(&n)) {
        return Err(Invalid("percentage"));
    }
    Ok(())
}

fn filters(def: &Value) -> Result<Vec<Value>> {
    let shortcuts = [
        "applies_to_all",
        "applies_to_price_ids",
        "applies_to_item_ids",
        "filters",
    ];
    if shortcuts.iter().filter(|k| !def[**k].is_null()).count() > 1 {
        return Err(Invalid("filters"));
    }
    if !def["filters"].is_null() {
        if !def["price_type"].is_null() || !def["currency"].is_null() {
            return Err(Invalid("filters"));
        }
        validate_price_type_filters(&def["filters"]).map_err(|_| Invalid("filters"))?;
        return Ok(array(&def["filters"]).to_vec());
    }
    let mut result = Vec::new();
    for (field, key) in [
        ("price_id", "applies_to_price_ids"),
        ("item_id", "applies_to_item_ids"),
        ("currency", "currency"),
    ] {
        if !def[key].is_null() {
            let values = match def[key].as_str() {
                Some(value) => json!([value]),
                None => def[key].clone(),
            };
            result.push(json!({"field":field,"operator":"includes","values":values}));
        }
    }
    if let Some(t) = def["price_type"].as_str() {
        result.push(price_type_filter(t).map_err(|_| Invalid("price_type"))?);
    }
    Ok(result)
}

impl Catalog {
    pub(super) fn adjustment(
        &mut self,
        state: &mut State,
        wrapper: &Value,
        refs: &BTreeMap<String, String>,
    ) -> Result<Value> {
        let def = &wrapper["adjustment"];
        let kind = required(def, "adjustment_type")?;
        let filters = filters(def)?;
        if !kind.ends_with("percentage_discount")
            && !filters.iter().any(|f| f["field"] == "currency")
        {
            return Err(Invalid("currency"));
        }
        let id = state.allocate("adj")?;
        let mut row = json!({"id":id,"adjustment_type":kind,"reason":null,
            "replaces_adjustment_id":wrapper["replaces_adjustment_id"],"plan_phase_order":wrapper["plan_phase_order"],
            "is_invoice_level":def["is_invoice_level"].as_bool().unwrap_or(true),
            "applies_to_price_ids":array(&def["applies_to_price_ids"]),"filters":filters});
        match kind {
            "percentage_discount" => {
                fraction(&def[kind])?;
                row[kind] = def[kind].clone();
            }
            "tiered_percentage_discount" => {
                let mut tiers = array(&def["tiers"]).to_vec();
                for tier in &mut tiers {
                    fraction(&tier["percentage"])?;
                    if tier.get("upper_bound").is_none() {
                        tier["upper_bound"] = Value::Null;
                    }
                }
                row["tiers"] = json!(tiers);
            }
            "usage_discount" => row[kind] = def[kind].clone(),
            "minimum" | "maximum" | "amount_discount" => {
                let key = if kind == "amount_discount" {
                    kind.into()
                } else {
                    format!("{kind}_amount")
                };
                row[&key] = json!(prices::decimal(&def[&key])?);
                if kind == "minimum" {
                    let item = required(def, "item_id")?;
                    if !self
                        .items
                        .get(item)
                        .is_some_and(|i| i["archived_at"].is_null())
                    {
                        return Err(Invalid("item_id"));
                    }
                    row["item_id"] = json!(item);
                    row["prorated"] = json!(def["prorated"].as_bool().unwrap_or(true));
                }
            }
            _ => return Err(Invalid("adjustment_type")),
        }
        remap(&mut row, refs);
        self.adjustments.insert(id, row.clone());
        Ok(row)
    }
}
