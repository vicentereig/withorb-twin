use super::*;

pub fn register(routes: &mut Routes) -> Result<()> {
    for root in [
        "/customers/{customer_id}/credits",
        "/customers/external_customer_id/{external_customer_id}/credits",
    ] {
        for (method, suffix) in [
            (Method::GET, ""),
            (Method::GET, "/balance"),
            (Method::GET, "/ledger"),
            (Method::POST, "/ledger_entry"),
            (Method::GET, "/top_ups"),
            (Method::POST, "/top_ups"),
            (Method::DELETE, "/top_ups/{top_up_id}"),
        ] {
            routes.add(method, &format!("{root}{suffix}"), handle)?;
        }
    }
    for method in [Method::GET, Method::POST] {
        routes.add(
            method,
            "/customers/{customer_id}/balance_transactions",
            handle,
        )?;
    }
    for method in [Method::GET, Method::PUT, Method::DELETE] {
        routes.add(method, "/credit_blocks/{block_id}", handle)?;
    }
    routes.add(Method::GET, "/credit_blocks/{block_id}/invoices", handle)
}

fn missing() -> Reply {
    problem(404, "resource-not-found", "Ledger resource not found")
}

fn handle(input: &Input, state: &mut State) -> Result<Reply> {
    let owner = input
        .params
        .get("block_id")
        .and_then(|id| state.resources.get(&format!("ledger.owner.{id}")))
        .and_then(Value::as_str);
    let Some(customer) = customers::resolve(
        state,
        owner.or_else(|| input.params.get("customer_id").map(String::as_str)),
        input.params.get("external_customer_id").map(String::as_str),
    ) else {
        return Ok(missing());
    };
    let mut account = Account::load(state, customer)?;
    let result = account.dispatch(input);
    match result {
        Ok(mut reply) => {
            // These four list routes recompute from the current book. A fresh
            // read satisfies any requested cache age, including zero.
            if reply.status == 200
                && matches!(
                    input.operation.trim_end_matches("-external-id"),
                    "fetch-customer-credits" | "fetch-customer-credits-ledger"
                )
                && input
                    .headers
                    .get("orb-cache-control")
                    .is_some_and(|v| v == "cache")
            {
                reply = reply.header("orb-cache-updated-at", &account.state.now().to_rfc3339());
            }
            if input.method != Method::GET && reply.status < 300 {
                account.save()?;
            }
            Ok(reply)
        }
        // OpenAPI has validated types. Economic constraints and decimal/date
        // parsing errors discard the whole working transaction.
        Err(_) => Ok(problem(
            400,
            "constraint-violation",
            "Invalid ledger operation",
        )),
    }
}

fn in_range(input: &Input, field: &str, at: Instant) -> bool {
    ["gt", "gte", "lt", "lte"].iter().all(|op| {
        let Some(s) = input.param(&format!("{field}[{op}]")) else {
            return true;
        };
        let Ok(bound) = s.parse::<Instant>() else {
            return false;
        };
        match *op {
            "gt" => at > bound,
            "gte" => at >= bound,
            "lt" => at < bound,
            _ => at <= bound,
        }
    })
}

// Blocks and rules use the shared cursor but do not expose creation timestamps.
fn page(input: &Input, rows: impl Iterator<Item = (Instant, Value)>) -> Result<Reply> {
    let mut reply = input.page(rows.map(|(at, mut row)| {
        row["created_at"] = json!(at);
        row
    }))?;
    if let Some(data) = reply.body["data"].as_array_mut() {
        for item in data {
            item.as_object_mut().unwrap().remove("created_at");
        }
    }
    Ok(reply)
}

impl Account<'_> {
    fn dispatch(&mut self, input: &Input) -> Result<Reply> {
        let body = input.body.as_ref().unwrap_or(&Value::Null);
        let unit = input.param("currency").unwrap_or(DEFAULT_UNIT);
        let now = self.state.now();
        match input.operation.trim_end_matches("-external-id") {
            "fetch-customer-credits" => {
                let all = input.param("include_all_blocks") == Some("true");
                page(
                    input,
                    self.book
                        .blocks
                        .iter()
                        .filter(|b| {
                            !b.deleted
                                && b.unit == unit
                                && (all || b.balance > ZERO && b.expiry.is_none_or(|t| t > now))
                                && in_range(input, "effective_date", b.effective)
                        })
                        .map(|b| (b.created, b.wire())),
                )
            }
            "fetch-customer-credit-balance-summary" => {
                let mut pending = ZERO;
                let mut expiry = BTreeMap::new();
                for b in self
                    .book
                    .blocks
                    .iter()
                    .filter(|b| b.unit == unit && !b.deleted)
                {
                    if b.pending && b.expiry.is_none_or(|t| t > now) {
                        pending += b.balance;
                    }
                    if b.available(now)
                        && let Some(t) = b.expiry
                    {
                        *expiry.entry(t).or_insert(ZERO) += b.balance;
                    }
                }
                let next = expiry.first_key_value();
                let currency = input.param("currency").or_else(|| {
                    self.book
                        .entries
                        .iter()
                        .any(|e| e["currency"] == unit)
                        .then_some(unit)
                });
                Ok(json(
                    200,
                    json!({"currency":currency,"balance":number(self.available(unit)),
                    "pending_payment_balance":number(pending),"next_expiry_date":next.map(|(t,_)|t),
                    "next_expiry_balance":next.map(|(_,d)|number(*d))}),
                ))
            }
            "fetch-customer-credits-ledger" => {
                let min = input
                    .param("minimum_amount")
                    .map(|s| decimal(&json!(s)))
                    .transpose()?
                    .unwrap_or(ZERO);
                input.page(
                    self.book
                        .entries
                        .iter()
                        .filter(|row| {
                            row["currency"] == unit
                                && ["entry_type", "entry_status"]
                                    .iter()
                                    .all(|k| input.param(k).is_none_or(|v| row[*k] == v))
                                && decimal(&row["amount"]).is_ok_and(|amount| amount >= min)
                                && in_range(
                                    input,
                                    "created_at",
                                    serde_json::from_value(row["created_at"].clone()).unwrap(),
                                )
                        })
                        .map(|row| {
                            // Effective time is internal. The pinned REST row
                            // exposes creation time and the grouped price ID.
                            let mut row = row.clone();
                            row.as_object_mut().unwrap().remove("effective_date");
                            row
                        }),
                )
            }
            "create-ledger-entry" => Ok(json(201, self.write_entry(body, &input.api_key_id)?)),
            "list-top-ups" => page(
                input,
                self.book
                    .rules
                    .values()
                    .map(|r| (r.created, r.wire.clone())),
            ),
            "create-top-up" => Ok(json(201, self.create_rule(body)?)),
            "delete-top-up" => {
                let id = &input.params["top_up_id"];
                let Some(unit) = self
                    .book
                    .rules
                    .iter()
                    .find(|(_, rule)| rule.wire["id"] == *id)
                    .map(|(unit, _)| unit.clone())
                else {
                    return Ok(missing());
                };
                self.deactivate(&unit)?;
                Ok(json(204, Value::Null))
            }
            "list-balance-transactions" => input.page(
                self.book
                    .cash
                    .iter()
                    .filter(|row| {
                        in_range(
                            input,
                            "operation_time",
                            serde_json::from_value(row["created_at"].clone()).unwrap(),
                        )
                    })
                    .cloned(),
            ),
            "create-customer-balance-transaction" => {
                let amount = positive(&body["amount"])?;
                ensure!(amount.scale() <= 2);
                Ok(json(
                    200,
                    self.post_cash(
                        if body["type"] == "increment" {
                            amount
                        } else {
                            -amount
                        },
                        "manual_adjustment",
                        None,
                        None,
                        body["description"].clone(),
                    )?,
                ))
            }
            _ => self.block_route(input, body),
        }
    }

    fn block_route(&mut self, input: &Input, body: &Value) -> Result<Reply> {
        let id = &input.params["block_id"];
        let Some(i) = self.book.blocks.iter().position(|b| b.id == *id) else {
            return Ok(missing());
        };
        let block = &mut self.book.blocks[i];
        if block.deleted && input.method != Method::GET {
            return Ok(missing());
        }
        match input.operation {
            "fetch-credit-block" => Ok(json(200, block.wire())),
            "list-credit-block-invoices" => {
                let invoices:Vec<_>=block.funding.iter().filter_map(|id| self.state.resources.get(&invoice_key(id)))
                    .map(|inv|json!({"id":inv["id"],"invoice_number":inv["invoice_number"],
                        "status":inv["status"],"customer":inv["customer"],"subscription":inv["subscription"]})).collect();
                Ok(json(200, json!({"block":block.wire(),"invoices":invoices})))
            }
            "update-credit-block" => {
                if let Some(patch) = body.get("metadata") {
                    block.metadata = metadata(block.metadata.take(), patch);
                    for entry in &mut self.book.entries {
                        if entry["entry_type"] == "increment" && entry["credit_block"]["id"] == *id
                        {
                            entry["metadata"] = block.metadata.clone();
                        }
                    }
                }
                Ok(json(200, block.wire()))
            }
            "delete-credit-block" => {
                self.delete_block(i)?;
                Ok(json(204, Value::Null))
            }
            _ => unreachable!(),
        }
    }
}
