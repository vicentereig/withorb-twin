use super::*;

const TAPE: &str = include_str!("issued-backfill.json");

fn issued(p: &mut Probe) {
    p.customer(json!({}));
    let payer = p.ids.0["@customer_id"].clone();
    let credit = p.setup(
        "POST",
        &format!("/customers/{payer}/credits/ledger_entry"),
        json!({"entry_type":"increment","currency":"USD","amount":3,"effective_date":"2026-01-15"}),
        201,
    );
    p.ids.bind("@grant", &credit["id"]);
    p.ids.bind("@block", &credit["credit_block"]["id"]);
    let item = p.setup("POST", "/items", json!({"name":"Requests"}), 201);
    let metric = p.setup(
        "POST",
        "/metrics",
        json!({"name":"Calls","description":null,"item_id":item["id"],
        "sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
        201,
    );
    p.ids.bind("@metric", &metric["id"]);
    let price = json!({
        "name":"Requests","cadence":"monthly","item_id":item["id"],"billable_metric_id":metric["id"],
        "model_type":"unit","unit_config":{"unit_amount":"1"}});
    let plan = p.setup(
        "POST",
        "/plans",
        json!({"name":"Metered","currency":"USD","prices":[{"price":price}]}),
        201,
    );
    p.ids.bind("@price", &plan["prices"][0]["id"]);
    // Seed historical usage through its own closed layer, keeping the strict
    // fixture clock and grace window intact.
    let seed = p.setup(
        "POST",
        "/events/backfills",
        json!({"customer_id":payer,"timeframe_start":"2026-02-01T00:00:00Z",
        "timeframe_end":"2026-02-02T00:00:00Z","replace_existing_events":false}),
        200,
    );
    let id = seed["id"].as_str().unwrap();
    let original = json!({"customer_id":payer,
        "idempotency_key":"original","timestamp":"2026-02-01T10:00:00Z","event_name":"calls","properties":{"units":7}});
    let ingest = p.setup(
        "POST",
        &format!("/ingest?backfill_id={id}"),
        json!({"events":[original]}),
        200,
    );
    assert!(ingest["validation_failed"] == json!([]));
    p.setup(
        "POST",
        &format!("/events/backfills/{id}/close"),
        Value::Null,
        200,
    );
    p.advance(0);
    let subscription = p.setup(
        "POST",
        "/subscriptions",
        json!({"customer_id":payer,"plan_id":plan["id"],
        "start_date":"2026-01-15T00:00:00Z","billing_cycle_anchor_configuration":{"day":15,"month":1,"year":2026},"auto_issuance":false,"auto_collection":false}),
        201,
    );
    p.ids.bind("@subscription_id", &subscription["id"]);
    p.advance(0);
    let docs = p.setup("GET", "/invoices?status=draft", Value::Null, 200);
    assert_eq!(docs["data"].as_array().unwrap().len(), 1);
    p.ids.bind("@invoice_id", &docs["data"][0]["id"]);
    p.setup(
        "POST",
        &format!("/invoices/{}/issue", p.ids.0["@invoice_id"]),
        Value::Null,
        200,
    );
    p.step("customer");
    readback(p);
}

fn readback(p: &mut Probe) {
    for name in ["past_reports", "past_usage", "invoice", "ledger"] {
        p.step(name);
    }
}

#[test]
fn issued_backfill() {
    Probe::replay("issued-backfill", TAPE, exercise);
}

fn exercise(p: &mut Probe) {
    issued(p);
    p.step("replace");
    p.retry("stage_rows");
    for action in ["close", "revert"] {
        p.step(action);
        assert_eq!(p.steps[p.index], "backfill");
        let observations = poll(p, p.index).expect("backfill timed out");
        assert_eq!(observations.len(), 2);
        assert_eq!(observations[1].0 - observations[0].0, 5);
        p.index += 1;
        readback(p);
    }
}

// Observe once before running due work, then allow five virtual retries.
// Keep the ordered safe observations even if no terminal reply arrives.
type Observations = Vec<(i64, Value)>;
fn poll(p: &Probe, index: usize) -> Result<Observations, Observations> {
    let row = &p.rows[index];
    let start = row["offset_seconds"].as_i64().unwrap();
    let pending = &row["poll"]["intermediate"][0];
    let terminal = &row["reply"];
    let mut observations = Vec::new();
    assert_eq!(
        row["poll"]["retry_offsets"],
        json!([start + 5, start + 10, start + 15, start + 20, start + 25])
    );
    for attempt in 0..6 {
        let offset = start + 5 * attempt;
        if attempt > 0 {
            p.advance(offset);
        }
        let reply = p.send(&row["request"]);
        let complete = reply.body["status"] == terminal["body"]["status"];
        let expected = if complete { terminal } else { pending };
        let projected = p.ids.reply(expected, &reply);
        strict::compare(p.area, index + 1, &at(offset), expected, &projected).unwrap();
        observations.push((offset, projected));
        if complete {
            return Ok(observations);
        }
    }
    Err(observations)
}

fn unchanged(p: &Probe, offset: i64) {
    for (i, row) in p.rows[1..5].iter().enumerate() {
        p.check(p.index + i, offset, &row["reply"], &p.send(&row["request"]));
    }
}

fn discard_pending(p: &Probe) {
    let target = format!("/events/backfills/{}", p.ids.0["@backfill_id"]);
    p.setup("POST", &format!("{target}/revert"), Value::Null, 200);
    let read = p.setup("GET", &target, Value::Null, 200);
    assert!(read["id"] == p.ids.0["@backfill_id"] && read["status"] == "reverted");
}

#[test]
fn overlapping_replacement_is_rejected_without_changing_history() {
    let mut p = Probe::new("issued-backfill", TAPE);
    issued(&mut p);
    // Deliberate competing layer in this disposable process only. The actual
    // keyed replace request must be rejected before attempting to stage rows.
    let mut rival = p.rows[p.index]["request"].clone();
    rival["headers"] = json!({});
    let created = p.send(&rival);
    assert_eq!(created.status, 200);
    p.ids.bind("@backfill_id", &created.body["id"]);
    let denied = p.send(&p.rows[p.index]["request"]);
    let expected = json!({"status":400,"headers":{"idempotency-key":"replace"},"body":{
        "status":400,"type":"#400-constraint-violation","title":"Overlapping pending backfill",
        "detail":"Overlapping pending backfill"}});
    p.check(p.index, 0, &expected, &denied);
    p.index += 1;
    unchanged(&p, 0);
    discard_pending(&p);
}

#[test]
fn open_layer_times_out_without_dependent_writes() {
    let mut p = Probe::new("issued-backfill", TAPE);
    issued(&mut p);
    p.step("replace");
    p.retry("stage_rows");
    // Omit close to force a genuinely pending GET across the entire budget.
    let observations = poll(&p, p.index + 1).unwrap_err();
    assert_eq!(observations.len(), 6);
    assert_eq!(observations.last().unwrap().0, 25);
    assert!(
        observations
            .iter()
            .all(|(_, r)| r["body"]["status"] == "pending")
    );
    unchanged(&p, 25);
    discard_pending(&p);
    unchanged(&p, 25);
}
