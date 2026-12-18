use super::*;
use orb_twin::alerts::producers;

#[derive(Deserialize, Serialize)]
pub(super) struct Plan {
    info: Value,
    phases: Vec<Value>,
    versions: Vec<Terms>,
    default_version: usize,
    draft: Option<Draft>,
}

#[derive(Deserialize, Serialize)]
struct Draft {
    description: Value,
    terms: Terms,
}

#[derive(Clone, Deserialize, Serialize, PartialEq, Eq, Hash)]
struct Link {
    id: String,
    phase: Value,
}

#[derive(Clone, Deserialize, Serialize)]
struct Terms {
    created_at: Instant,
    prices: Vec<Link>,
    adjustments: Vec<Value>,
}

impl Plan {
    fn new(input: &Input, state: &mut State, body: &Value) -> Result<Self> {
        let mut phases = array(&body["plan_phases"]).to_vec();
        phases.sort_by_key(|p| p["order"].as_u64());
        let count = phases.len();
        for (i, p) in phases.iter_mut().enumerate() {
            if p["order"] != i + 1
                || p["duration"].is_null() != (i + 1 == count)
                || (i + 1 < count && p["duration_unit"].is_null())
            {
                return Err(Invalid("plan_phases"));
            }
            *p = json!({"id":state.allocate("phase")?, "name":format!("Phase {}", i+1),
                "description":null, "order":i+1,"duration":p["duration"],"duration_unit":p["duration_unit"],
                "align_billing_with_phase_start_date":p["align_billing_with_phase_start_date"]==true});
        }
        let currency = required(body, "currency")?;
        let mut info = json!({
            "id":state.allocate("plan")?, "created_at":state.now(), "status":body["status"].as_str().unwrap_or("active"),
            "currency":currency, "invoicing_currency":currency, "net_terms":body["net_terms"],
            "default_invoice_memo":body["default_invoice_memo"], "external_plan_id":null,
            "billing_entity_id":null, "description":"",
            "trial_config":{"trial_period":null,"trial_period_unit":"days"},
            "base_plan":null,"base_plan_id":null,"minimum":null,"maximum":null,
            "minimum_amount":null,"maximum_amount":null,"discount":null,
            "product":{"id":state.allocate("product")?, "created_at":state.now(),"name":body["name"]}
        });
        edit(input, state, &mut info, body)?;
        Ok(Self {
            info,
            phases,
            versions: Vec::new(),
            default_version: 1,
            draft: None,
        })
    }

    fn phase(&self, wrapper: &Value) -> Result<Value> {
        let order = &wrapper["plan_phase_order"];
        if self.phases.is_empty() && order.is_null()
            || self.phases.iter().any(|p| p["order"] == *order)
        {
            Ok(order.clone())
        } else {
            Err(Invalid("plan_phase_order"))
        }
    }

    fn render(&self, book: &Catalog, version: usize) -> Value {
        let mut row = self.info.clone();
        let terms = self.version(book, version);
        for key in ["plan_phases", "prices", "adjustments", "version"] {
            row[key] = terms[key].clone();
        }
        // Only the Plan shape has the five legacy phase adjustment fields.
        if let Some(phases) = row["plan_phases"].as_array_mut() {
            for phase in phases {
                for key in [
                    "minimum",
                    "maximum",
                    "minimum_amount",
                    "maximum_amount",
                    "discount",
                ] {
                    phase[key] = Value::Null;
                }
            }
        }
        row["has_draft"] = json!(self.draft.is_some());
        row
    }

    fn version(&self, book: &Catalog, number: usize) -> Value {
        let mut row = self.versions[number - 1].render(book, self);
        row["version"] = json!(number);
        row
    }

    fn draft(&self, book: &Catalog) -> Result<Value> {
        let draft = self.draft.as_ref().ok_or(Missing)?;
        let mut row = draft.terms.render(book, self);
        row["description"] = draft.description.clone();
        row["base_version"] = json!(self.versions.len());
        row["plan_id"] = self.info["id"].clone();
        Ok(row)
    }
}

fn edit(input: &Input, state: &mut State, row: &mut Value, body: &Value) -> Result<()> {
    if body.get("name").is_some() {
        row["name"] = json!(required(body, "name")?);
    }
    if let Some(desc) = body.get("description") {
        row["description"] = json!(desc.as_str().unwrap_or(""));
    }
    if let Some(alias) = body.get("external_plan_id") {
        if !alias.is_null() {
            required(body, "external_plan_id")?;
        }
        row["external_plan_id"] = alias.clone();
    }
    if let Some(entity) = body.get("billing_entity_id") {
        if let Some(id) = entity.as_str()
            && !orb_twin::customers::sellers::active_for_plan(input, state, id)
        {
            return Err(Invalid("billing_entity_id"));
        }
        row["billing_entity_id"] = entity.clone();
    }
    metadata(row, body);
    Ok(())
}

impl Terms {
    fn render(&self, book: &Catalog, plan: &Plan) -> Value {
        let mut phases = plan.phases.clone();
        for phase in &mut phases {
            phase
                .as_object_mut()
                .unwrap()
                .remove("align_billing_with_phase_start_date");
            let ids: Vec<_> = self
                .prices
                .iter()
                .filter(|l| l.phase == phase["order"])
                .map(|l| &l.id)
                .collect();
            phase["price_ids"] = json!(ids);
        }
        let prices: Vec<_> = self
            .prices
            .iter()
            .map(|link| {
                let mut row = book.prices[&link.id].row.clone();
                row["plan_phase_order"] = link.phase.clone();
                row
            })
            .collect();
        json!({"created_at":self.created_at,"prices":prices,"adjustments":self.adjustments,
            "plan_phases":if phases.is_empty() {Value::Null} else {json!(phases)}})
    }

    fn apply(
        &mut self,
        book: &mut Catalog,
        input: &Input,
        state: &mut State,
        plan: &Plan,
        body: &Value,
    ) -> Result<()> {
        let creating = plan.versions.is_empty();
        let currency = required(&plan.info, "currency")?;
        let mut references = BTreeMap::new();
        let mut replacements = BTreeMap::new();
        for remove in array(&body["remove_prices"]) {
            let phase = plan.phase(remove)?;
            let index = self
                .prices
                .iter()
                .position(|l| remove["price_id"] == l.id && phase == l.phase)
                .ok_or(Invalid("price_id"))?;
            self.prices.remove(index);
        }
        for change in array(&body["replace_prices"]) {
            let phase = plan.phase(change)?;
            let link = self
                .prices
                .iter_mut()
                .find(|l| change["replaces_price_id"] == l.id && phase == l.phase)
                .ok_or(Invalid("replaces_price_id"))?;
            let next = book.inline(input, state, change, currency, &mut references)?;
            replacements.insert(link.id.clone(), next.clone());
            link.id = next;
        }
        for add in array(&body[if creating { "prices" } else { "add_prices" }]) {
            let phase = plan.phase(add)?;
            let id = book.inline(input, state, add, currency, &mut references)?;
            self.prices.push(Link { id, phase });
        }
        // The quickstart's price_id union isn't in AddPlanPriceParams. Only
        // explicitly configured fixture plans can append existing price links.
        if creating
            && let Some(alias) = plan.info["external_plan_id"].as_str()
            && let Some(entries) = input
                .providers
                .get("catalog")
                .and_then(|p| p["shared_prices"].get(alias))
        {
            for entry in entries.as_array().ok_or(Invalid("shared_prices"))? {
                let id = match (
                    entry["price_id"].as_str(),
                    entry["external_price_id"].as_str(),
                ) {
                    (Some(id), None) => id.to_owned(),
                    (None, Some(alias)) => book.price_by_alias(alias).ok_or(Invalid("price_id"))?,
                    _ => return Err(Invalid("price_id")),
                };
                let price = book.prices.get(&id).ok_or(Invalid("price_id"))?;
                if price.archived_at.is_some()
                    || price.row["currency"] != currency
                    || self.prices.iter().any(|l| l.id == id)
                {
                    return Err(Invalid("price_id"));
                }
                self.prices.push(Link {
                    id,
                    phase: plan.phase(entry)?,
                });
            }
        }
        for remove in array(&body["remove_adjustments"]) {
            let phase = plan.phase(remove)?;
            let i = self
                .adjustments
                .iter()
                .position(|a| a["id"] == remove["adjustment_id"] && a["plan_phase_order"] == phase)
                .ok_or(Invalid("adjustment_id"))?;
            self.adjustments.remove(i);
        }
        for adjustment in &mut self.adjustments {
            adjustments::remap(adjustment, &replacements);
        }
        for change in array(&body["replace_adjustments"]) {
            let phase = plan.phase(change)?;
            let prev = self
                .adjustments
                .iter_mut()
                .find(|a| {
                    a["id"] == change["replaces_adjustment_id"] && a["plan_phase_order"] == phase
                })
                .ok_or(Invalid("replaces_adjustment_id"))?;
            *prev = book.adjustment(state, change, &references)?;
        }
        for add in array(
            &body[if creating {
                "adjustments"
            } else {
                "add_adjustments"
            }],
        ) {
            plan.phase(add)?;
            self.adjustments
                .push(book.adjustment(state, add, &references)?);
        }
        Ok(())
    }

    fn validate_licenses(&self, book: &Catalog) -> Result<()> {
        let rows = self.prices.iter().map(|link| &book.prices[&link.id].row);
        // A license type on a usage price selects allocation eligibility.
        // Only a fixed fee provisions licenses, across all phases of the plan.
        let fees = rows
            .clone()
            .filter(|row| row["price_type"] == "fixed_price" && !row["license_type"].is_null())
            .count();
        match fees {
            0 => return Ok(()),
            1 => {}
            _ => return Err(Invalid("license_type_id")),
        }
        for row in rows {
            match row["price_type"].as_str() {
                Some("fixed_price") => {}
                Some("usage_price") if row["model_type"] == "unit" => {
                    if !row["invoice_grouping_key"].is_null() {
                        return Err(Invalid("invoice_grouping_key"));
                    }
                }
                _ => return Err(Invalid("model_type")),
            }
        }
        Ok(())
    }

    fn validate_publication(&self, book: &Catalog, base: Option<&Terms>) -> Result<()> {
        self.validate_licenses(book)?;
        for link in &self.prices {
            if book.prices[&link.id].archived_at.is_some()
                && !base.is_some_and(|b| b.prices.iter().any(|p| p.id == link.id))
            {
                return Err(Invalid("price_id"));
            }
        }
        for adj in &self.adjustments {
            for filter in array(&adj["filters"])
                .iter()
                .filter(|f| f["field"] == "price_id")
            {
                if array(&filter["values"]).iter().any(|id| {
                    !self
                        .prices
                        .iter()
                        .any(|l| *id == l.id && adj["plan_phase_order"] == l.phase)
                }) {
                    return Err(Invalid("applies_to_price_ids"));
                }
            }
        }
        Ok(())
    }
}

impl Catalog {
    /// Resolve a subscription pin while the catalog is in the caller's transaction.
    pub(super) fn subscription_plan(&self, body: &Value) -> Result<(Value, Vec<Value>)> {
        let key = match (body["plan_id"].as_str(), body["external_plan_id"].as_str()) {
            (Some(_), None) => "plan_id",
            (None, Some(_)) => "external_plan_id",
            _ => return Err(Invalid("plan_id")),
        };
        let field = if key == "plan_id" { "id" } else { key };
        let plan = self
            .plans
            .iter()
            .rev()
            .find(|p| p.info[field] == body[key] && p.info["status"] == "active")
            .ok_or(Invalid(key))?;
        let number = if body["plan_version_number"].is_null() {
            plan.default_version
        } else {
            orb_twin::subscriptions::whole_number(&body["plan_version_number"])
                .ok()
                .filter(|n| (1..=plan.versions.len() as u64).contains(n))
                .ok_or(Invalid("plan_version_number"))? as usize
        };
        Ok((plan.render(self, number), plan.phases.clone()))
    }

    pub(super) fn inline(
        &mut self,
        input: &Input,
        state: &mut State,
        wrapper: &Value,
        currency: &str,
        refs: &mut BTreeMap<String, String>,
    ) -> Result<String> {
        let mut keys = ["price", "allocation_price", "license_allocation_price"]
            .into_iter()
            .filter(|k| !wrapper[*k].is_null());
        let key = keys.next().ok_or(Invalid("price"))?;
        if keys.next().is_some() {
            return Err(Invalid("price"));
        }
        let mut def = if key == "allocation_price" {
            self.allocation(state, &wrapper[key], currency)?
        } else {
            wrapper[key].clone()
        };
        if key == "license_allocation_price" {
            required(&def, "license_type_id")?;
            let mut units = std::collections::BTreeSet::new();
            for pool in array(&def["license_allocations"]) {
                if !units.insert(required(pool, "currency")?) {
                    return Err(Invalid("license_allocations"));
                }
                prices::decimal(&pool["amount"])?;
                orb_twin::rating::decimal(&pool["amount"]).map_err(|_| Invalid("amount"))?;
            }
            if !def["billable_metric_id"].is_null() {
                return Err(Invalid("billable_metric_id"));
            }
        }
        if def["currency"].is_null() {
            def["currency"] = json!(currency);
        }
        def["plan_phase_order"] = wrapper["plan_phase_order"].clone();
        def["replaces_price_id"] = wrapper["replaces_price_id"].clone();
        let id = self.insert_price(input, state, &def)?;
        if let Some(reference) = def["reference_id"].as_str()
            && (reference.is_empty() || refs.insert(reference.to_owned(), id.clone()).is_some())
        {
            return Err(Invalid("reference_id"));
        }
        Ok(id)
    }

    fn allocation(
        &mut self,
        state: &mut State,
        allocation: &Value,
        currency: &str,
    ) -> Result<Value> {
        prices::decimal(&allocation["amount"])?;
        let amount = orb_twin::ledger::validate_allocation(allocation, currency)
            .map_err(|_| Invalid("allocation_price"))?;
        let unit = required(allocation, "currency")?;
        let name = format!("Included Allocation ({unit})");
        let item = if let Some(id) = allocation["item_id"].as_str() {
            id.to_owned()
        } else if let Some(id) = self.allocation_items.get(unit)
            && self.items[id]["archived_at"].is_null()
        {
            id.clone()
        } else {
            let row = new_item(state, &name)?;
            let id = required(&row, "id")?.to_owned();
            self.items.insert(id.clone(), row);
            self.allocation_items.insert(unit.to_string(), id.clone());
            id
        };
        if !allocation["custom_expiration"].is_null()
            && !allocation["expires_at_end_of_cadence"].is_null()
        {
            return Err(Invalid("custom_expiration"));
        }
        Ok(
            json!({"name":name, "item_id":item,"metadata":allocation["metadata"],"allocation":allocation,
            "currency":currency, "cadence":allocation["cadence"], "model_type":"unit",
            "billed_in_advance":true, "fixed_price_quantity":amount,
            "unit_config":{"unit_amount":allocation["per_unit_cost_basis"].as_str().unwrap_or("0.00")},
            "credit_allocation":{"currency":unit,"allows_rollover":allocation["expires_at_end_of_cadence"]!=true,
                "custom_expiration":allocation["custom_expiration"],"filters":array(&allocation["filters"]),
                "license_type_id":allocation["license_type_id"]}}),
        )
    }

    fn list_plans(&self, input: &Input) -> Result<Reply> {
        let mut rows = Vec::new();
        for plan in &self.plans {
            if input
                .param("status")
                .is_some_and(|s| plan.info["status"] != s)
            {
                continue;
            }
            let created = plan.versions[0].created_at;
            let mut matched = true;
            for op in ["gt", "gte", "lt", "lte"] {
                if let Some(bound) = input.param(&format!("created_at[{op}]")) {
                    let time = bound
                        .parse::<Instant>()
                        .map_err(|_| Invalid("created_at"))?;
                    matched &= match op {
                        "gt" => created > time,
                        "gte" => created >= time,
                        "lt" => created < time,
                        _ => created <= time,
                    };
                }
            }
            if matched {
                rows.push(plan.render(self, plan.default_version));
            }
        }
        Ok(input.page(rows)?)
    }

    fn plan_index(&self, input: &Input) -> Result<usize> {
        if let Some(id) = input.params.get("plan_id") {
            return self
                .plans
                .iter()
                .position(|p| p.info["id"] == *id)
                .ok_or(Missing);
        }
        let alias = &input.params["external_plan_id"];
        self.plans
            .iter()
            .enumerate()
            .filter(|(_, p)| p.info["external_plan_id"] == *alias)
            .max_by_key(|(_, p)| match p.info["status"].as_str() {
                Some("active") => 2,
                Some("draft") => 1,
                _ => 0,
            })
            .map(|(i, _)| i)
            .ok_or(Missing)
    }

    pub(super) fn plan(&mut self, input: &Input, state: &mut State, body: &Value) -> Result<Reply> {
        if input.operation == "list-plans" {
            return self.list_plans(input);
        }
        if input.operation == "create-plan" {
            let mut plan = Plan::new(input, state, body)?;
            let mut terms = Terms {
                created_at: state.now(),
                prices: Vec::new(),
                adjustments: Vec::new(),
            };
            terms.apply(self, input, state, &plan, body)?;
            terms.validate_publication(self, None)?;
            plan.versions.push(terms);
            let row = plan.render(self, 1);
            producers::plan(state, &row, "created", json!({}))?;
            self.plans.push(plan);
            return Ok(http::json(201, row));
        }
        let index = self.plan_index(input)?;
        let plan = &self.plans[index];
        let latest = plan.versions.len();
        let requested_version = || {
            orb_twin::subscriptions::whole_number(&body["version"])
                .ok()
                .and_then(|n| usize::try_from(n).ok())
                .ok_or(Invalid("version"))
        };
        let op = input
            .operation
            .trim_end_matches("-external-id")
            .trim_end_matches("-external");
        match op {
            "fetch-plan" => return Ok(http::json(200, plan.render(self, plan.default_version))),
            "fetch-plan-version" => {
                let n = input.params["version"]
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (1..=latest).contains(n))
                    .ok_or(Missing)?;
                return Ok(http::json(200, plan.version(self, n)));
            }
            "fetch-plan-version-draft" => return Ok(http::json(200, plan.draft(self)?)),
            "update-plan" => {
                let prior = plan.info.clone();
                edit(input, state, &mut self.plans[index].info, body)?;
                let p = &self.plans[index];
                producers::edited(
                    state,
                    "plan",
                    &prior,
                    &p.render(self, p.default_version),
                    &[
                        "name",
                        "description",
                        "metadata",
                        "external_plan_id",
                        "billing_entity_id",
                        "status",
                    ],
                )?;
            }
            "set-default-version" => {
                if plan.info["status"] != "active" {
                    return Err(Invalid("status"));
                }
                let old = plan.default_version;
                let version = requested_version()?;
                if !(1..=latest).contains(&version) {
                    return Err(Invalid("version"));
                }
                self.plans[index].default_version = version;
                let p = &self.plans[index];
                if old != p.default_version {
                    producers::plan(
                        state,
                        &p.info,
                        "default_version_set",
                        json!({"previous_default_version_number":old,"new_default_version_number":p.default_version}),
                    )?;
                }
            }
            "discard-plan-version-draft" => {
                let draft = self.plans[index].draft.take().ok_or(Missing)?;
                producers::plan(
                    state,
                    &self.plans[index].info,
                    "version_draft_discarded",
                    json!({"base_version":latest,"plan_version_description":draft.description}),
                )?;
                return Ok(http::json(204, Value::Null));
            }
            "create-plan-version" | "save-plan-version-draft" | "publish-plan-version-draft" => {
                if plan.info["status"] != "active" {
                    return Err(Invalid("status"));
                }
                if op == "create-plan-version"
                    && (plan.draft.is_some() || requested_version()? != latest + 1)
                {
                    return Err(Invalid("version"));
                }
                // Temporarily take the plan out of the book while creating price and
                // adjustment records. The dispatcher discards everything on failure.
                let mut plan = self.plans.remove(index);
                let previous = plan.default_version;
                let desc = plan
                    .draft
                    .as_ref()
                    .map_or_else(|| body["description"].clone(), |d| d.description.clone());
                let base = &plan.versions[latest - 1];
                let mut next = if op == "publish-plan-version-draft" {
                    plan.draft.take().ok_or(Missing)?.terms
                } else {
                    let mut next = base.clone();
                    next.apply(self, input, state, &plan, body)?;
                    next
                };
                let reply = if op == "save-plan-version-draft" {
                    next.created_at = plan
                        .draft
                        .as_ref()
                        .map_or(state.now(), |d| d.terms.created_at);
                    producers::plan(
                        state,
                        &plan.info,
                        if plan.draft.is_some() {
                            "version_draft_updated"
                        } else {
                            "version_draft_created"
                        },
                        json!({"base_version":latest,"plan_version_description":body["description"]}),
                    )?;
                    plan.draft = Some(Draft {
                        terms: next,
                        description: body["description"].clone(),
                    });
                    http::json(200, plan.draft(self)?)
                } else {
                    next.validate_publication(self, Some(base))?;
                    let published: std::collections::HashSet<_> = next.prices.iter().collect();
                    let retained: Vec<_> = base
                        .prices
                        .iter()
                        .filter(|old| published.contains(old))
                        .map(|link| &self.prices[&link.id].row)
                        .collect();
                    orb_twin::alerts::publish_version(state, &plan.info, latest, &retained)?;
                    next.created_at = state.now();
                    plan.versions.push(next);
                    if body["set_as_default"] == true {
                        plan.default_version = latest + 1;
                    }
                    producers::plan(
                        state,
                        &plan.info,
                        "version_created",
                        json!({"plan_version_number":latest+1,"plan_version_description":desc}),
                    )?;
                    if previous != plan.default_version {
                        producers::plan(
                            state,
                            &plan.info,
                            "default_version_set",
                            json!({"previous_default_version_number":previous,"new_default_version_number":plan.default_version}),
                        )?;
                    }
                    http::json(201, plan.version(self, latest + 1))
                };
                self.plans.insert(index, plan);
                return Ok(reply);
            }
            _ => unreachable!(),
        }
        let plan = &self.plans[index];
        Ok(http::json(200, plan.render(self, plan.default_version)))
    }
}
