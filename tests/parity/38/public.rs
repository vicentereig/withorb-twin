//! Synthetic loopback probes. Status, error text, exact deadlines and
//! intermediate snapshots are local expectations (spec/events.md).
use super::*;

pub(super) fn constraint_error(error: &Value, message: &str) {
    assert_eq!(
        error,
        &json!({
            "type":"https://docs.withorb.com/reference/error-responses#400-constraint-violation",
            "status":400,"title":message,"detail":message
        })
    );
}

pub(super) fn validation_error(error: &Value, field: &str) {
    assert_eq!(
        error,
        &json!({
            "type":"https://docs.withorb.com/reference/error-responses#400-request-validation-errors",
            "status":400,"title":"Invalid request","detail":"Invalid request",
            "validation_errors":[format!("Invalid or missing {field}")]
        })
    );
}

impl Test {
    pub(super) fn meter(&self, start: &str) -> String {
        self.meter_for(&self.owner, start, "monthly")
    }

    pub(super) fn meter_for(&self, owner: &str, start: &str, cadence: &str) -> String {
        let item = self.send("POST", "/items", json!({"name":"Calls"}), 201);
        let metric = self.send(
            "POST",
            "/metrics",
            json!({
                "name":"Units","description":null,"item_id":id(&item),
                "sql":"SELECT SUM(units) FROM events WHERE event_name = 'calls'"
            }),
            201,
        );
        let price = json!({"model_type":"unit","name":"Calls","item_id":id(&item),
            "cadence":cadence,"unit_config":{"unit_amount":"1"},"billable_metric_id":id(&metric)});
        let plan = self.send(
            "POST",
            "/plans",
            json!({
                "name":"Metered","currency":"USD","prices":[{"price":price}]
            }),
            201,
        );
        let sub = self.send(
            "POST",
            "/subscriptions",
            json!({
                "customer_id":owner,"plan_id":id(&plan),"start_date":start,"auto_issuance":false,
                "align_billing_with_subscription_start_date":true
            }),
            201,
        );
        id(&sub).to_owned()
    }

    pub(super) fn usage(&self, sub: &str, units: i64) {
        let result = self.get(&format!(
            "/subscriptions/{sub}/usage?timeframe_start={START}&timeframe_end={NOW}"
        ));
        assert_eq!(result["data"].as_array().unwrap().len(), 1);
        assert_eq!(
            result["data"][0]["usage"],
            json!([{
                "timeframe_start":START,"timeframe_end":NOW,"quantity":units
            }])
        );
    }
}

#[test]
fn previous_period_deprecation_stops_at_grace_even_before_issue() {
    let s = Test::new();
    let sub = s.meter("2026-02-01T00:00:00Z");
    s.ingest(json!([
        event("early", "a", 4),
        event("x", "a", 8),
        event("late", "missing", 4)
    ]));
    s.usage(&sub, 12);
    let unknown = s.send("PUT", "/events/unknown", amendment(2), 404);
    assert_eq!(
        unknown,
        json!({
            "status":404,"type":"https://docs.withorb.com/reference/error-responses#404-resource-not-found",
            "title":"Unknown event","detail":"Unknown event"
        })
    );
    s.usage(&sub, 12);
    constraint_error(
        &s.send("PUT", "/events/late", amendment(2), 400),
        "Event customer must exist",
    );
    s.usage(&sub, 12);
    s.advance("2026-03-01T11:59:59.999999999Z");
    assert_eq!(
        s.send("PUT", "/events/early/deprecate", Value::Null, 200),
        json!({"deprecated":"early"})
    );
    s.usage(&sub, 8);
    let seven = json!({"event_name":"calls","external_customer_id":"a","timestamp":AT,"properties":{"units":7}});
    assert_eq!(
        s.send("PUT", "/events/x", seven, 200),
        json!({"amended":"x"})
    );
    s.usage(&sub, 7);
    for at in [AFTER_GRACE, "2026-03-01T12:00:01Z"] {
        s.advance(at);
        for (target, body) in [
            ("/events/x/deprecate", Value::Null),
            ("/events/x", amendment(9)),
        ] {
            constraint_error(
                &s.send("PUT", target, body, 400),
                "Expected one eligible subscription period",
            );
            s.usage(&sub, 7);
        }
    }
}

#[test]
fn pending_account_backfill_blocks_reversal_until_cancelled() {
    let s = Test::new();
    let sub = s.meter(START);
    s.ingest(json!([event("x", "a", 8)]));
    s.advance(AFTER_GRACE);
    s.usage(&sub, 8);
    let original = s.post(BACKFILLS, range());
    s.usage(&sub, 8);
    s.stage(&original, json!([event("x", "a", 3)]));
    s.usage(&sub, 8);
    s.change(&original, "close", "pending");
    s.usage(&sub, 8);
    s.drain();
    let reflected = s.get(&path(&original));
    assert_eq!(reflected["status"], "reflected");
    s.usage(&sub, 3);

    // The local overlap guard also covers entering pending_revert when
    // another backfill already holds an intersecting reservation.
    let account = s.post(
        BACKFILLS,
        json!({"timeframe_start":START,"timeframe_end":NOW}),
    );
    assert_eq!(account["status"], "pending");
    s.usage(&sub, 3);
    let revert = format!("{}/revert", path(&original));
    constraint_error(
        &s.send("POST", &revert, Value::Null, 400),
        "Invalid or conflicting backfill transition",
    );
    s.drain();
    assert_eq!(s.get(&path(&original)), reflected);
    assert_eq!(s.get(&path(&account)), account);
    s.usage(&sub, 3);

    s.change(&account, "revert", "reverted");
    s.usage(&sub, 3);
    s.change(&original, "revert", "pending_revert");
    s.usage(&sub, 3);
    s.drain();
    assert_eq!(s.get(&path(&original))["status"], "reverted");
    s.usage(&sub, 8);
}

#[test]
fn west_filter_excludes_late_west_and_keeps_late_east() {
    let s = Test::new();
    let sub = s.meter(START);
    s.ingest(json!([event("initial", "a", 8)]));
    s.usage(&sub, 8);
    let mut body = json!({"timeframe_start":START,"timeframe_end":NOW,"external_customer_id":"a",
        "deprecation_filter":"region = 'west'","replace_existing_events":false});
    validation_error(
        &s.send("POST", BACKFILLS, body.clone(), 400),
        "deprecation_filter",
    );
    assert_eq!(s.get(BACKFILLS)["data"], json!([]));
    s.usage(&sub, 8);
    body["replace_existing_events"] = json!(true);
    let bf = s.post(BACKFILLS, body);
    s.usage(&sub, 8);
    s.stage(&bf, json!([event("replacement", "a", 3)]));
    s.usage(&sub, 8);
    s.change(&bf, "close", "pending");
    s.usage(&sub, 8);
    s.drain();
    assert_eq!(s.get(&path(&bf))["status"], "reflected");
    s.usage(&sub, 3);
    s.advance("2026-03-01T00:00:01Z");
    s.ingest(json!([event("late-west", "a", 9)]));
    s.usage(&sub, 3);
    let mut east = event("late-east", "a", 4);
    east["properties"]["region"] = json!("east");
    s.ingest(json!([east]));
    s.usage(&sub, 7);
    s.change(&bf, "revert", "pending_revert");
    s.usage(&sub, 7);
    s.drain();
    assert_eq!(s.get(&path(&bf))["status"], "reverted");
    s.usage(&sub, 21);
}

#[test]
fn open_invoice_and_credit_balance_switch_together() {
    let s = Test::new();
    let credits = format!("/customers/{}/credits", s.owner);
    s.send(
        "POST",
        &format!("{credits}/ledger_entry"),
        json!({"entry_type":"increment","currency":"USD","amount":10,"effective_date":START}),
        201,
    );
    let sub = s.meter(START);
    s.ingest(json!([event("x", "a", 7)]));
    s.advance(AFTER_GRACE);
    let check = |units| {
        s.usage(&sub, units);
        let invoice = s.get(&format!("/invoices/upcoming?subscription_id={sub}"));
        let lines = invoice["line_items"].as_array().unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["quantity"], units);
        assert_eq!(lines[0]["credits_applied"], format!("{units}.00"));
        assert_eq!(invoice["total"], "0.00");
        assert_eq!(
            s.get(&format!("{credits}/balance?currency=USD"))["balance"],
            10 - units
        );
        assert_eq!(s.get("/invoices")["data"], json!([]));
    };
    check(7);
    let cancelled = s.post(BACKFILLS, range());
    check(7);
    s.stage(&cancelled, json!([event("x", "a", 9)]));
    check(7);
    s.change(&cancelled, "revert", "reverted");
    check(7);
    let bf = s.post(BACKFILLS, range());
    check(7);
    s.stage(&bf, json!([event("x", "a", 9)]));
    check(7);
    for (action, queued, before, status, after) in [
        ("close", "pending", 7, "reflected", 9),
        ("revert", "pending_revert", 9, "reverted", 7),
    ] {
        s.change(&bf, action, queued);
        check(before);
        s.drain();
        assert_eq!(s.get(&path(&bf))["status"], status);
        check(after);
    }
}

#[test]
fn cancel_replay_survives_scheduled_close() {
    let tape = serde_json::from_str(include_str!("cancel.json")).unwrap();
    let create = json!({"method":"POST","account":"synthetic","target":BACKFILLS,"headers":{},
        "body":{"timeframe_start":START,"timeframe_end":NOW,"close_time":"2026-03-01T12:00:05Z"}});
    let stage = json!({"method":"POST","account":"synthetic","target":"/ingest?backfill_id={{id}}",
        "headers":{},"body":{"events":[{"event_name":"calls","external_customer_id":"a",
        "timestamp":AT,"properties":{"units":3},"idempotency_key":"x"}]}});
    let fetch = json!({"method":"GET","account":"synthetic","target":"/events/backfills/{{id}}","headers":{}});
    let cancel = json!({"method":"POST","account":"synthetic","target":"/events/backfills/{{id}}/revert",
        "headers":{"idempotency-key":"cancel"}});
    let close = json!({"method":"POST","account":"synthetic","target":"/events/backfills/{{id}}/close","headers":{}});
    let search = json!({"method":"POST","account":"synthetic","target":"/events/search",
        "headers":{},"body":{"event_ids":["x"]}});
    let plan = [
        (43200, create),
        (43201, stage),
        (43201, fetch.clone()),
        (43202, cancel.clone()),
        (43202, fetch.clone()),
        (43203, cancel),
        (43205, fetch.clone()),
        (43205, close),
        (43205, fetch),
        (43205, search),
    ];
    let replies = strict::replay("CORRECTIONS-06-cancel", &tape, &plan).unwrap();
    assert_eq!(replies[3]["body"]["status"], "reverted");
    assert_eq!(replies[3]["body"], replies[8]["body"]);
    assert_eq!(replies[9]["body"]["data"], json!([]));
}
