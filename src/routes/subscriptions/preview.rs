//! Select changed resources for the requested preview mode and reconcile
//! external checkout payments inside the subscription transaction.
use super::*;

/// Keep reserved IDs private until apply. Transform only the response, so
/// staging and subsequent detail reads agree even across a restart.
pub(super) fn disposable_ids(body: &mut Value, dry_run: bool) {
    let subscription = if body.get("subscription").is_some() {
        &mut body["subscription"]
    } else {
        body
    };
    let pending = subscription["pending_subscription_change"]["id"].is_string();
    let prefix = match (dry_run, pending) {
        (false, false) => return,
        (false, true) => "pending_",
        (true, false) => "preview_",
        (true, true) => "preview_pending_",
    };
    let Some(resources) = subscription.get_mut("changed_resources") else {
        return;
    };
    for (field, number) in [
        ("created_invoices", "invoice_number"),
        ("created_credit_notes", "credit_note_number"),
    ] {
        let Some(docs) = resources[field].as_array_mut() else {
            continue;
        };
        for doc in docs {
            let Some(id) = doc["id"].as_str() else {
                continue;
            };
            let projected = json!(format!("{prefix}{id}"));
            let original = doc["id"].take();
            doc["id"] = projected.clone();
            doc[number] = projected.clone();
            if let Some(lines) = doc["line_items"].as_array_mut() {
                for line in lines {
                    if let Some(id) = line["id"].as_str() {
                        line["id"] = json!(format!("{prefix}{id}"));
                    }
                }
            }
            // Checkout creates these transactions with the invoice. Leave
            // links to existing documents (including credit bases) intact.
            if let Some(transactions) = doc
                .get_mut("customer_balance_transactions")
                .and_then(Value::as_array_mut)
            {
                for transaction in transactions {
                    if let Some(id) = transaction["id"].as_str() {
                        transaction["id"] = json!(format!("{prefix}{id}"));
                    }
                    if transaction["invoice"]["id"] == original {
                        transaction["invoice"]["id"] = projected.clone();
                    }
                }
            }
        }
    }
}

pub(super) enum Mode {
    Off,
    All,
    Payable,
}
pub(super) fn mode(input: &Input) -> Result<Mode> {
    match header(input, "include-changed-resources")?.as_str() {
        "true" => Ok(Mode::All),
        "payable_invoices" => Ok(Mode::Payable),
        "false" => Ok(Mode::Off),
        _ => Err(Invalid("Include-Changed-Resources")),
    }
}
pub(super) fn include(response: &mut Value, mut resources: Value, mode: Mode) {
    match mode {
        Mode::Off => {
            response
                .as_object_mut()
                .unwrap()
                .remove("changed_resources");
            return;
        }
        Mode::Payable => {
            resources["created_invoices"]
                .as_array_mut()
                .unwrap()
                .retain(|v| v["is_payable_now"] == true);
            for k in [
                "voided_invoices",
                "created_credit_notes",
                "voided_credit_notes",
            ] {
                resources[k] = json!([]);
            }
        }
        Mode::All => {}
    }
    response["changed_resources"] = resources;
}
pub(super) fn post(
    input: &Input,
    state: &mut State,
    s: &Subscription,
    resources: &Value,
    body: &Value,
) -> Result<Value> {
    let mut charges = resources.clone();
    let paid = body["mark_as_paid"] == true;
    let owner = required(&s.customer, "id")?;
    if !paid
        && [
            "payment_received_date",
            "payment_external_id",
            "payment_notes",
        ]
        .iter()
        .any(|k| !body[*k].is_null())
    {
        return Err(Invalid("mark_as_paid"));
    }
    if !body["previously_collected_amount"].is_null() {
        prices::decimal(&body["previously_collected_amount"])?;
    }
    invoices::checkout(
        state,
        &mut charges,
        owner,
        body,
        &invoices::Config::request(input),
    )
    .map_err(|_| Invalid("payment"))?;
    Ok(charges)
}
