use super::*;
use orb_twin::rating;

const GROUP: &str = "dimensional_price_group_id";
const ALIAS: &str = "external_dimensional_price_group_id";
const DIM: &str = "dimensional_price_configuration";

#[derive(Deserialize, Serialize)]
pub(super) struct Price {
    pub row: Value,
    pub archived_at: Option<Instant>,
    pub(super) addon: bool,
    // Inline subscription add-ons can be reused without appearing in GET /prices.
    #[serde(default)]
    pub(super) subscription_addon: bool,
    // Keep exact allocation strings and license terms beyond the wire Price.
    allocation: Value,
}

impl Price {
    fn in_group(&self, id: &str) -> bool {
        // Inline subscription overrides are still readable by price ID, but
        // are excluded from both the group's list and its active price count.
        !self.subscription_addon && self.row[DIM][GROUP] == id
    }
}

fn metric(input: &Input, state: &State, body: &Value) -> Result<String> {
    let id = required(body, "billable_metric_id")?;
    if let Some(row) = orb_twin::metrics::lookup(input, state, id) {
        return (row["status"] == "active")
            .then(|| id.to_owned())
            .ok_or(Invalid("billable_metric_id"));
    }
    if id != "metric_synthetic"
        && input
            .providers
            .get("catalog")
            .is_none_or(|p| p["metrics"].get(id).is_none())
    {
        return Err(Invalid("billable_metric_id"));
    }
    Ok(id.into())
}

fn cycle(body: &Value) -> Result<Value> {
    let custom = &body["billing_cycle_configuration"];
    for config in [custom, &body["invoicing_cycle_configuration"]] {
        if !config.is_null() && config["duration"].as_i64().unwrap_or(0) <= 0 {
            return Err(Invalid("duration"));
        }
    }
    let duration = match body["cadence"].as_str() {
        Some("monthly" | "one_time") => 1,
        Some("quarterly") => 3,
        Some("semi_annual") => 6,
        Some("annual") => 12,
        Some("custom") if !custom.is_null() => return Ok(custom.clone()),
        _ => return Err(Invalid("billing_cycle_configuration")),
    };
    if !custom.is_null() {
        return Err(Invalid("billing_cycle_configuration"));
    }
    Ok(json!({"duration":duration,"duration_unit":"month"}))
}

fn tiers(rows: &[Value]) -> Result<()> {
    if rows.is_empty() {
        return Err(Invalid("tiers"));
    }
    let mut lower = rating::Amount::default();
    for (i, tier) in rows.iter().enumerate() {
        if rating::decimal(&tier["first_unit"]).map_err(|_| Invalid("first_unit"))? != lower {
            return Err(Invalid("first_unit"));
        }
        let last = &tier["last_unit"];
        if last.is_null() != (i + 1 == rows.len()) {
            return Err(Invalid("last_unit"));
        }
        if !last.is_null() {
            let upper = rating::decimal(last).map_err(|_| Invalid("last_unit"))?;
            if upper <= lower {
                return Err(Invalid("last_unit"));
            }
            lower = upper;
        }
    }
    Ok(())
}

pub(super) fn decimal(value: &Value) -> Result<&str> {
    let text = value.as_str().ok_or(Invalid("amount"))?;
    let (whole, part) = text.split_once('.').unwrap_or((text, "0"));
    if whole.is_empty()
        || part.is_empty()
        || !whole
            .bytes()
            .chain(part.bytes())
            .all(|b| b.is_ascii_digit())
    {
        return Err(Invalid("amount"));
    }
    Ok(text)
}

// Expand exponent notation exactly. Remove the display helper's cents
// padding without changing plain input lexemes such as 0.10.
fn amount_string(amount: &Value) -> Result<String> {
    let text = amount.to_string();
    if text.contains(['e', 'E']) {
        let value = rating::decimal(amount).map_err(|_| Invalid("amount"))?;
        return Ok(rating::display(&value)
            .trim_end_matches('0')
            .trim_end_matches('.')
            .into());
    }
    Ok(text)
}

fn duplicate_alias() -> Reply {
    http::problem(
        400,
        "duplicate-resource-creation",
        "External ID already exists",
    )
}

impl Catalog {
    fn group_id(&self, id: &Value, alias: &Value) -> Option<String> {
        match (id.as_str(), alias.as_str()) {
            (Some(id), None) => self.groups.contains_key(id).then(|| id.into()),
            (None, Some(alias)) => self
                .groups
                .iter()
                .find(|(_, g)| g[ALIAS] == alias)
                .map(|(id, _)| id.clone()),
            _ => None,
        }
    }

    fn group_row(&self, id: &str) -> Value {
        let mut row = self.groups[id].clone();
        row["price_count"] = json!(
            self.prices
                .values()
                .filter(|p| p.in_group(id) && p.archived_at.is_none())
                .count()
        );
        row
    }

    pub(super) fn group(
        &mut self,
        input: &Input,
        state: &mut State,
        body: &Value,
    ) -> Result<Reply> {
        if input.operation == "list-dimensional-price-groups" {
            let rows = self
                .groups
                .iter()
                .filter(|(_, g)| {
                    input
                        .param("billable_metric_id")
                        .is_none_or(|m| g["billable_metric_id"] == m)
                })
                .map(|(id, _)| self.group_row(id));
            let mut page = input.page(rows)?;
            // Group responses lack the creation timestamp used by the keyset cursor.
            if let Some(data) = page.body["data"].as_array_mut() {
                for g in data {
                    g.as_object_mut().unwrap().remove("created_at");
                }
            }
            return Ok(page);
        }
        let create = input.operation == "create-dimensional-price-group";
        let id = if create {
            state.allocate("dpg")?
        } else {
            self.group_id(
                &json!(input.params.get(GROUP)),
                &json!(input.params.get(ALIAS)),
            )
            .ok_or(Missing)?
        };
        match input.operation {
            "create-dimensional-price-group-prices" => return self.batch(input, state, body, &id),
            "list-dimensional-price-group-prices" => {
                let status = input.param("status").unwrap_or("active");
                return Ok(input.page(
                    self.prices
                        .values()
                        .filter(|p| {
                            p.in_group(&id)
                                && (status == "all"
                                    || (status == "archived") == p.archived_at.is_some())
                        })
                        .map(|p| p.row.clone()),
                )?);
            }
            _ => {}
        }
        if !body[ALIAS].is_null() {
            required(body, ALIAS)?;
            if self
                .group_id(&Value::Null, &body[ALIAS])
                .is_some_and(|other| other != id)
            {
                if create {
                    return Ok(duplicate_alias());
                }
                return Err(Invalid(ALIAS));
            }
        }
        if create {
            if array(&body["dimensions"])
                .iter()
                .any(|d| d.as_str().unwrap_or("").trim().is_empty())
            {
                return Err(Invalid("dimensions"));
            }
            self.groups.insert(
                id.clone(),
                json!({
                    "id":id, "created_at":state.now(), "name":required(body,"name")?,
                    "billable_metric_id":metric(input,state,body)?, "dimensions":body["dimensions"],
                    "external_dimensional_price_group_id":null
                }),
            );
        }
        let group = self.groups.get_mut(&id).ok_or(Missing)?;
        metadata(group, body);
        if let Some(alias) = body.get(ALIAS) {
            group[ALIAS] = alias.clone();
        }
        let mut row = self.group_row(&id);
        row.as_object_mut().unwrap().remove("created_at");
        Ok(http::json(if create { 201 } else { 200 }, row))
    }

    fn batch(&mut self, input: &Input, state: &mut State, body: &Value, id: &str) -> Result<Reply> {
        let bounds = array(&body["tiers"]);
        let unit = body["model_type"] == "unit";
        if unit {
            if !body["tiers"].is_null() {
                return Err(Invalid("tiers"));
            }
        } else {
            tiers(bounds)?;
        }
        let mut data = Vec::new();
        for row in array(&body["prices"]) {
            let amounts = array(&row["amounts"]);
            if amounts.len() != if unit { 1 } else { bounds.len() } {
                return Err(Invalid("amounts"));
            }
            let values = &row["dimension_values"];
            let name = row["name"].as_str().map(str::to_owned).unwrap_or_else(|| {
                array(values)
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            });
            let mut def = json!({
                "name":name, "item_id":body["item_id"],"cadence":body["cadence"],
                "currency":body["currency"], "model_type":body["model_type"],
                "billable_metric_id":self.groups[id]["billable_metric_id"],
                "dimensional_price_configuration":{"dimensional_price_group_id":id,"dimension_values":values}
            });
            if unit {
                def["unit_config"] = json!({"unit_amount":amount_string(&amounts[0])?});
            } else {
                let mut priced = bounds.to_vec();
                for (tier, amount) in priced.iter_mut().zip(amounts) {
                    tier["unit_amount"] = json!(amount_string(amount)?);
                }
                def["tiered_config"] = json!({"tiers":priced});
            }
            let key = self.insert_price(input, state, &def)?;
            data.push(self.prices[&key].row.clone());
        }
        Ok(http::json(201, json!({"data":data})))
    }

    pub(super) fn price_by_alias(&self, alias: &str) -> Option<String> {
        self.prices
            .iter()
            .find(|(_, p)| p.row["external_price_id"] == alias)
            .map(|(id, _)| id.clone())
    }

    pub(super) fn price(
        &mut self,
        input: &Input,
        state: &mut State,
        body: &Value,
    ) -> Result<Reply> {
        match input.operation {
            "list-prices" => {
                return Ok(input.page(
                    self.prices
                        .values()
                        .filter(|p| p.addon)
                        .map(|p| p.row.clone()),
                )?);
            }
            "create-price" => {
                let id = match self.insert_price(input, state, body) {
                    Err(Invalid("external_price_id"))
                        if body["external_price_id"]
                            .as_str()
                            .is_some_and(|alias| self.price_by_alias(alias).is_some()) =>
                    {
                        return Ok(duplicate_alias());
                    }
                    result => result?,
                };
                return Ok(http::json(201, self.prices[&id].row.clone()));
            }
            _ => {}
        }
        let id = input
            .params
            .get("price_id")
            .cloned()
            .or_else(|| self.price_by_alias(&input.params["external_price_id"]))
            .ok_or(Missing)?;
        let price = self.prices.get_mut(&id).ok_or(Missing)?;
        if input.method == Method::PUT {
            let prior = price.row.clone();
            metadata(&mut price.row, body);
            orb_twin::alerts::producers::edited(state, "price", &prior, &price.row, &["metadata"])?;
        }
        Ok(http::json(200, price.row.clone()))
    }

    fn dimension_config(&self, def: &Value) -> Result<Value> {
        let config = &def[DIM];
        if config.is_null() {
            return Ok(Value::Null);
        }
        let id = self
            .group_id(&config[GROUP], &config[ALIAS])
            .ok_or(Invalid(GROUP))?;
        let group = &self.groups[&id];
        let values = &config["dimension_values"];
        if group["billable_metric_id"] != def["billable_metric_id"]
            || array(values).len() != array(&group["dimensions"]).len()
        {
            return Err(Invalid(DIM));
        }
        Ok(json!({"dimensional_price_group_id":id,"dimension_values":values}))
    }

    pub(super) fn insert_price(
        &mut self,
        input: &Input,
        state: &mut State,
        def: &Value,
    ) -> Result<String> {
        let item_id = required(def, "item_id")?;
        let item = self
            .items
            .get(item_id)
            .filter(|v| v["archived_at"].is_null())
            .ok_or(Invalid("item_id"))?;
        if !def["external_price_id"].is_null()
            && self
                .price_by_alias(required(def, "external_price_id")?)
                .is_some()
        {
            return Err(Invalid("external_price_id"));
        }
        let model = required(def, "model_type")?;
        let config = format!("{model}_config");
        match model {
            "unit" => {
                decimal(&def[&config]["unit_amount"])?;
            }
            "tiered" => {
                let rows = array(&def[&config]["tiers"]);
                tiers(rows)?;
                for tier in rows {
                    decimal(&tier["unit_amount"])?;
                }
            }
            _ => {}
        }
        let usage = !def["billable_metric_id"].is_null();
        let composite = matches!(model, "percent" | "minimum_composite");
        let advance = def["billed_in_advance"] == true;
        if usage {
            let key = metric(input, state, def)?;
            let seed = input
                .providers
                .get("catalog")
                .and_then(|p| p["metrics"][&key].as_str());
            // Published metrics may change items for future prices. Keep
            // the first-item binding only for legacy catalog fixtures.
            if let Some(row) = orb_twin::metrics::lookup(input, state, &key) {
                if row["item"]["id"] != item_id {
                    return Err(Invalid("item_id"));
                }
            } else if seed.is_some_and(|s| s != item_id)
                || self
                    .metric_items
                    .entry(key)
                    .or_insert_with(|| item_id.into())
                    != item_id
            {
                return Err(Invalid("item_id"));
            }
            if composite
                || advance
                || !def["fixed_price_quantity"].is_null()
                || (!def["license_type_id"].is_null() && model != "unit")
            {
                return Err(Invalid("billable_metric_id"));
            }
        }
        if def["fixed_price_quantity"]
            .as_f64()
            .is_some_and(|q| q < 0.0)
        {
            return Err(Invalid("fixed_price_quantity"));
        }
        let license = if let Some(id) = def["license_type_id"].as_str() {
            if !usage && !def["fixed_price_quantity"].is_null() {
                orb_twin::subscriptions::whole_number(&def["fixed_price_quantity"])
                    .map_err(|_| Invalid("fixed_price_quantity"))?;
            }
            orb_twin::licenses::lookup(input, state, id).ok_or(Invalid("license_type_id"))?
        } else {
            Value::Null
        };
        let id = state.allocate("price")?;
        let mut row = json!({
            "id":id, "created_at":state.now(), "name":required(def,"name")?,
            "item":{"id":item_id, "name":item["name"]}, "external_price_id":def["external_price_id"],
            "model_type":model, "cadence":def["cadence"], "currency":required(def,"currency")?,
            "billing_cycle_configuration":cycle(def)?, "invoicing_cycle_configuration":def["invoicing_cycle_configuration"],
            "billing_mode":if advance {"in_advance"} else {"in_arrear"},
            "billable_metric":if usage {json!({"id":def["billable_metric_id"]})} else {Value::Null},
            "dimensional_price_configuration":self.dimension_config(def)?,
            "price_type":if usage {"usage_price"} else if composite {"composite_price"} else {"fixed_price"},
            "fixed_price_quantity":def["fixed_price_quantity"], "invoice_grouping_key":def["invoice_grouping_key"],
            "license_type":license, "credit_allocation":def["credit_allocation"],
            "conversion_rate":def["conversion_rate"], "conversion_rate_config":def["conversion_rate_config"],
            "composite_price_filters":null, "plan_phase_order":def["plan_phase_order"],
            "replaces_price_id":def["replaces_price_id"], "discount":null,
            "maximum":null, "minimum":null, "minimum_amount":null, "maximum_amount":null
        });
        row[&config] = def[&config].clone();
        metadata(&mut row, def);
        self.prices.insert(
            id.clone(),
            Price {
                row,
                addon: input.operation == "create-price",
                subscription_addon: matches!(
                    input.operation,
                    "create-subscription" | "schedule-plan-change" | "add-edit-price-intervals"
                ),
                archived_at: None,
                allocation: def
                    .get("allocation")
                    .unwrap_or(&def["license_allocations"])
                    .clone(),
            },
        );
        Ok(id)
    }
}
