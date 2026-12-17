//! Mirror Payments' decisions in the provider journal. Acknowledging a
//! processing request does not settle it. Payments owns terminal callbacks.
use super::*;

fn observe(state: &mut State, work: Work, outcome: Outcome, response: Value) -> Result<()> {
    let mut q = Queue::load(state)?;
    let id = q.enqueue(state, work)?;
    q.dispatch(state, &id, outcome, response, None)?;
    q.save(state)
}

pub(crate) fn charge(state: &mut State, doc: &Value, route: &Value, outcome: &str) -> Result<()> {
    let attempt = &doc["payment_attempts"][0];
    let destination = match field(route, "provider")? {
        "stripe" => "stripe_charge",
        "adyen" => "adyen",
        _ => anyhow::bail!("Unknown payment provider"),
    };
    // The customer's synced instruments can be replaced before settlement.
    // Retain the type at submission, including for unsuccessful attempts.
    let method_type = route["method"].as_str().and_then(|method| {
        state.resources.iter().find_map(|(key, row)| {
            (key.starts_with("customer.payment_method.")
                && row["customer_id"] == doc["customer"]["id"]
                && row["provider_type"] == route["provider"]
                && row["external_payment_method_id"] == method
                && (row["external_account_id"].is_null()
                    || row["external_account_id"] == route["account"]))
                .then(|| row["payment_method_type"].as_str())
                .flatten()
        })
    });
    let work = Work::payment(
        Kind::Charge,
        destination,
        json!({
            "id":attempt["id"],"revision":attempt["created_at"],"invoice_id":doc["id"],
            "currency":doc["currency"],"amount":attempt["amount"],"connection":route["connection"],
            "customer":route["customer"],"method":route["method"],"payment_method_type":method_type,
            "shared_token":route["token"].is_string()
        }),
    )?;
    let result = if outcome == "declined" {
        Outcome::Rejected
    } else {
        Outcome::Accepted
    };
    observe(
        state,
        work,
        result,
        json!({"transaction":attempt["payment_provider_id"],"status":outcome}),
    )
}

pub(crate) fn report(state: &mut State, doc: &Value, context: &Value) -> Result<()> {
    let Some(destination) = context["provider"].as_str().filter(|v| *v != "synthetic") else {
        return Ok(());
    };
    let mut request = context.clone();
    request["id"] = doc["id"].clone();
    request["revision"] = doc["issued_at"].clone();
    let mut taxes = vec![];
    for line in request["lines"].as_array_mut().context("tax input")? {
        taxes.push(json!({"id":line["id"],"tax":line["tax"].take()}));
        line.as_object_mut().context("tax line")?.remove("tax");
    }
    observe(
        state,
        Work::payment(Kind::TaxCalculation, destination, request)?,
        Outcome::Accepted,
        json!({"lines":taxes}),
    )?;
    let report = json!({"id":doc["id"],"revision":doc["issued_at"],"context":context});
    observe(
        state,
        Work::payment(Kind::TaxReport, destination, report)?,
        Outcome::Accepted,
        Value::Null,
    )
}

pub(crate) fn reverse(state: &mut State, resource: &Value, row: &Value) -> Result<()> {
    let Some(provider) = row["context"]["provider"]
        .as_str()
        .filter(|v| *v != "synthetic")
    else {
        return Ok(());
    };
    let request = json!({"id":resource["id"],"revision":resource["created_at"],"reversal":row});
    observe(
        state,
        Work::payment(Kind::TaxReversal, provider, request)?,
        Outcome::Accepted,
        Value::Null,
    )
}

pub(crate) fn void_credit(
    state: &mut State,
    note: &Value,
    credit: &Value,
    amount: &str,
) -> Result<()> {
    let Some(provider) = credit["context"]["provider"]
        .as_str()
        .filter(|v| *v != "synthetic")
    else {
        return Ok(());
    };
    let mut queue = Queue::load(state)?;
    let original = queue
        .jobs
        .values()
        .find(|job| {
            job.kind == Kind::TaxReversal
                && job.destination == provider
                && job.resource == note["id"]
                && job.request["reversal"]["kind"] == "credit"
        })
        .and_then(|job| queue.record(&job.id))
        .context("Missing accepted tax credit")?;
    ensure!(
        original.request["reversal"] == *credit,
        "Tax credit mismatch"
    );
    let mut reversal = credit.clone();
    reversal["kind"] = json!("void_credit");
    reversal["amount"] = json!(amount);
    let request = json!({"id":note["id"],"revision":note["voided_at"],
        "voids":original.id,"reversal":reversal});
    let mut work = Work::payment(Kind::TaxReversal, provider, request)?;
    // Issuance and void can share the same virtual instant. Only one
    // cancellation can apply to this accepted provider transaction.
    work.reference = json!(["void_credit", original.id]).to_string();
    let id = queue.enqueue(state, work)?;
    queue.dispatch(state, &id, Outcome::Accepted, Value::Null, None)?;
    queue.save(state)
}
