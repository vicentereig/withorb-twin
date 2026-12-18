//! Exercise the real SQLite-backed service and signed loopback receiver.
use super::*;

#[path = "queued_workers.rs"]
mod workers;

const DROP: &str = "customer.credit_balance_dropped";

fn start(db: &Path) -> Run {
    Run::configured(db, "queued", START, json!({"execution":{"mode":"queued"}}))
}

fn subscribe(s: &Run, auto: bool) -> (String, String, Value) {
    let c = s.customer("queued");
    grant(s, &c, "credits", 100);
    let mut price = s.price("calls");
    price["currency"] = json!("credits");
    price["unit_config"]["unit_amount"] = json!("2");
    price["conversion_rate"] = json!(0.25);
    let sub = s.subscribe(json!([{"price":price}]), auto);
    s.drain();
    (c, sub, price)
}

fn alert(s: &Run) -> String {
    let row = s.post(
        &format!("/alerts/external_customer_id/{ALIAS}"),
        json!({"type":"credit_balance_dropped","currency":"credits","thresholds":[{"value":20}]}),
    );
    format!("/alerts/{}", id(&row))
}

fn balance(s: &Run, c: &str) -> Value {
    s.get(&format!("{c}/credits/balance?currency=credits"))["balance"].clone()
}

fn debits(s: &Run, c: &str) -> Value {
    s.get(&format!(
        "{c}/credits/ledger?currency=credits&entry_type=decrement"
    ))["data"]
        .clone()
}

fn upcoming(s: &Run, sub: &str) -> Value {
    s.get(&format!(
        "/invoices/upcoming?subscription_id={}",
        sub.rsplit('/').next().unwrap()
    ))["line_items"][0]
        .clone()
}

fn delay(s: &Run, stage: &str, seconds: u32) {
    s.c.ok(json!({"op":"delay","stage":stage,"seconds":seconds}));
}

fn retry(s: &Run, stage: &str) {
    s.c.ok(json!({"op":"arrange","operation":"stage","stage":stage,"outcomes":["timeout"]}));
}

fn set_time(s: &Run, seconds: u32, before: bool) {
    let t = if before {
        format!("2026-03-01T00:00:{:02}.999999999Z", seconds - 1)
    } else {
        format!("2026-03-01T00:00:{seconds:02}Z")
    };
    s.c.ok(json!({"op":"advance","to":t}));
}

fn drops(s: &Run) -> usize {
    s.c.inspect()["outbox"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["event_type"] == DROP)
        .count()
}

#[test]
fn usage_rating_posting_invoice_alert_and_delivery_have_distinct_deadlines() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = start(&dir.path().join("steps.db"));
    let (c, sub, mut price) = subscribe(&s, true);
    let config = alert(&s);
    let secret = s.register(DROP);
    let receiver = Recorder::attach(&s.c, URL, [500, 204]);
    for (stage, seconds) in [
        ("metering", 2),
        ("rating", 2),
        ("ledger", 2),
        ("invoice", 1),
        ("alert", 30),
        ("webhook", 1),
    ] {
        delay(&s, stage, seconds);
    }
    price["currency"] = json!("USD");
    price.as_object_mut().unwrap().remove("conversion_rate");
    let rated = |s: &Run| {
        let v = s.ok(
            "/prices/evaluate",
            json!({"external_customer_id":ALIAS,
            "timeframe_start":START, "timeframe_end":END, "price_evaluations":[{"price":price}]}),
        );
        v["data"][0]["price_groups"][0]["quantity"].clone()
    };
    for (index, (key, units, prior, next, old, new)) in [
        ("first", 40, 0, 40, 100, 20),
        ("cross", 5, 40, 45, 20, 10),
        ("overage", 15, 45, 60, 10, 0),
    ]
    .into_iter()
    .enumerate()
    {
        let t = index as u32 * 7;
        s.report(json!([event(key, units)]));
        set_time(&s, t + 2, true);
        assert_eq!(rows(&s.search(json!([key]))).len(), 1);
        assert_eq!(s.usage(&sub), prior);
        assert_eq!(balance(&s, &c), old);
        set_time(&s, t + 2, false);
        assert_eq!(s.usage(&sub), next);
        set_time(&s, t + 4, true);
        assert_eq!(rated(&s), prior);
        assert_eq!(balance(&s, &c), old);
        set_time(&s, t + 4, false);
        assert_eq!(rated(&s), next);
        set_time(&s, t + 6, true);
        s.post("/items", json!({"name":"Unrelated"}));
        assert_eq!(balance(&s, &c), old);
        assert_eq!(upcoming(&s, &sub)["quantity"], prior);
        set_time(&s, t + 6, false);
        assert_eq!(balance(&s, &c), new);
        set_time(&s, t + 7, true);
        s.search(json!([key]));
        let draft = upcoming(&s, &sub);
        assert_eq!(draft["quantity"], prior);
        assert_eq!(draft["credits_applied"], format!("{}.00", 100 - old));
        set_time(&s, t + 7, false);
        let draft = upcoming(&s, &sub);
        assert_eq!(draft["quantity"], next);
        assert_eq!(draft["credits_applied"], format!("{}.00", 100 - new));
        assert_eq!(draft["amount"], if new == 0 { "5.00" } else { "0.00" });
        assert_eq!(drops(&s), 0);
        receiver.empty();
        if key == "cross" {
            let inspection = s.c.inspect();
            s.report(json!([event(key, units)]));
            assert_eq!(inspection, s.c.inspect());
            assert_eq!(balance(&s, &c), 10);
        }
    }
    let posted = debits(&s, &c);
    assert_eq!(posted.as_array().unwrap().len(), 1);
    assert_eq!(posted[0]["amount"], 100);
    let in_alert = || s.get(&config)["balance_alert_status"][0]["in_alert"].clone();
    assert_eq!(in_alert(), false);
    set_time(&s, 36, false);
    assert_eq!(in_alert(), false);
    assert_eq!(drops(&s), 0);
    set_time(&s, 43, true);
    assert_eq!(drops(&s), 0);
    set_time(&s, 43, false);
    assert_eq!(in_alert(), true);
    assert_eq!(drops(&s), 1);
    set_time(&s, 44, true);
    receiver.empty();
    set_time(&s, 44, false);
    let first = receiver.next();
    let payload = first.checked(&secret);
    assert_eq!(payload["type"], DROP);
    assert_eq!(payload["properties"]["balance_threshold"], "20");
    assert_eq!(
        payload["properties"]["alert_configuration"]["id"],
        s.get(&config)["id"]
    );
    set_time(&s, 49, true);
    receiver.empty();
    set_time(&s, 49, false);
    let second = receiver.next();
    assert_eq!(second.checked(&secret), payload);
    assert_eq!(first.raw, second.raw);
    assert_ne!(first.signature, second.signature);
    set_time(&s, 50, false);
    assert_eq!(drops(&s), 1);
    assert_eq!(debits(&s, &c), posted);
    let trace = s.c.inspect();
    assert_eq!(
        trace["queue"]["revisions"],
        json!({"metering":3,"rating":3,"ledger":3,"invoice":3,"alert":3})
    );
    let job = |stage: &str| {
        trace["executed"]
            .as_array()
            .unwrap()
            .iter()
            .find(|j| j["stage"] == stage && j["input_revision"] == 2)
            .unwrap()
    };
    for (stage, parent) in [
        ("rating", "metering"),
        ("ledger", "rating"),
        ("invoice", "ledger"),
        ("alert", "ledger"),
        ("webhook", "alert"),
    ] {
        assert_eq!(job(stage)["parent"], job(parent)["id"]);
        assert_eq!(job(stage)["cause"], "http");
    }
    s.advance("2026-04-01T12:01:00Z");
    let bill = s.invoice();
    assert_eq!(bill["currency"], "USD");
    assert_eq!(bill["status"], "issued");
    assert_eq!(bill["amount_due"], "5.00");
    let line = &bill["line_items"][0];
    assert_eq!(line["quantity"], 60);
    assert_eq!(line["adjusted_subtotal"], "120.00");
    assert_eq!(line["credits_applied"], "100.00");
    assert_eq!(line["amount"], "5.00");
    assert_eq!(balance(&s, &c), 0);
    assert_eq!(drops(&s), 1);
    receiver.empty();
}

#[test]
fn failed_attempts_and_restart_keep_each_publication_atomic() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("retry.db");
    let s = start(&db);
    let (c, sub, _) = subscribe(&s, true);
    let config = alert(&s);
    let secret = s.register(DROP);
    for stage in ["rating", "ledger", "invoice", "alert"] {
        retry(&s, stage);
    }
    s.report(json!([event("usage", 60)]));
    s.drain();
    assert_eq!(s.c.inspect()["queue"]["revisions"], json!({"metering":1}));
    assert_eq!(balance(&s, &c), 100);
    set_time(&s, 1, false);
    assert_eq!(
        s.c.inspect()["queue"]["revisions"],
        json!({"metering":1,"rating":1})
    );
    assert_eq!(s.usage(&sub), 60);
    assert!(debits(&s, &c).as_array().unwrap().is_empty());
    assert_eq!(balance(&s, &c), 100);
    let pending = s.c.inspect()["pending"].clone();
    drop(s);
    let s = start(&db);
    assert_eq!(s.c.inspect()["pending"], pending);
    let receiver = Recorder::attach(&s.c, URL, [204]);
    set_time(&s, 2, false);
    assert_eq!(
        s.c.inspect()["queue"]["revisions"],
        json!({"metering":1,"rating":1,"ledger":1})
    );
    let entries = debits(&s, &c);
    assert_eq!(entries.as_array().unwrap().len(), 1);
    assert_eq!(balance(&s, &c), 0);
    s.post("/items", json!({"name":"Unrelated"}));
    assert_eq!(upcoming(&s, &sub)["quantity"], 0);
    assert_eq!(s.get(&config)["balance_alert_status"][0]["in_alert"], false);
    assert_eq!(drops(&s), 0);
    receiver.empty();
    set_time(&s, 3, false);
    assert_eq!(upcoming(&s, &sub)["amount"], "5.00");
    assert_eq!(debits(&s, &c), entries);
    assert_eq!(drops(&s), 1);
    assert_eq!(receiver.next().checked(&secret)["type"], DROP);
    receiver.empty();
    let trace = s.c.inspect();
    assert_eq!(trace["queue"]["exhausted"], json!([]));
    let events = trace["queue"]["events"].as_array().unwrap();
    for stage in ["rating", "ledger", "invoice", "alert"] {
        let retries: Vec<_> = events
            .iter()
            .filter(|e| e["job"]["stage"] == stage && e["transition"] == "retry")
            .collect();
        assert_eq!(retries.len(), 1);
        let id = &retries[0]["job"]["id"];
        assert!(events.iter().any(|e| e["job"]["id"] == *id
            && e["job"]["attempt"] == 2
            && e["transition"] == "completed"));
    }
}

#[test]
fn delayed_crossing_survives_recovery_before_alert_and_a_shorter_later_delay() {
    let dir = tempfile::tempdir().unwrap();
    let s = start(&dir.path().join("edges.db"));
    let (c, sub, _) = subscribe(&s, true);
    let config = alert(&s);
    let secret = s.register(DROP);
    let receiver = Recorder::attach(&s.c, URL, [204]);
    delay(&s, "alert", 10);
    s.report(json!([event("usage", 45)]));
    s.drain();
    assert_eq!(balance(&s, &c), 10);
    delay(&s, "alert", 0);
    grant(&s, &c, "credits", 30);
    assert_eq!(balance(&s, &c), 40);
    s.drain();
    let unchanged = s.c.inspect();
    assert_eq!(drops(&s), 0);
    assert_eq!(s.usage(&sub), 45);
    set_time(&s, 10, true);
    receiver.empty();
    assert_eq!(s.c.inspect()["pending"], unchanged["pending"]);
    set_time(&s, 10, false);
    assert_eq!(drops(&s), 1);
    let wire = receiver.next().checked(&secret);
    assert_eq!(wire["type"], DROP);
    assert_eq!(
        wire["properties"]["alert_configuration"]["balance_alert_status"][0]["in_alert"],
        true
    );
    assert_eq!(s.get(&config)["balance_alert_status"][0]["in_alert"], false);
    assert_eq!(balance(&s, &c), 40);
    receiver.empty();
}

#[test]
fn close_waits_for_publication_and_rechecks_after_corrections_and_backfills() {
    for auto in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut s = start(&dir.path().join("close.db"));
        let (c, sub, _) = subscribe(&s, auto);
        s.c.ok(json!({"op":"pause","stage":"metering"}));
        s.report(json!([event("waiting", 60)]));
        s.advance(READY);
        s.search(json!(["waiting"]));
        let draft = s.get("/invoices?status=draft")["data"][0].clone();
        assert_eq!(draft["status"], "draft");
        assert_eq!(draft["line_items"][0]["quantity"], 0);
        let issue = format!("/invoices/{}/issue", id(&draft));
        s.call("POST", &issue, Value::Null, &[], 400);
        assert_eq!(balance(&s, &c), 100);
        for stage in ["rating", "ledger", "invoice"] {
            s.c.ok(json!({"op":"pause","stage":stage}));
        }
        for stage in ["metering", "rating", "ledger"] {
            s.c.ok(json!({"op":"resume","stage":stage}));
            s.drain();
            s.post("/items", json!({"name":"Other"}));
            s.call("POST", &issue, Value::Null, &[], 400);
            let held = s.get(&format!("/invoices/{}", id(&draft)));
            assert_eq!(held["status"], "draft");
            assert_eq!(held["line_items"][0]["quantity"], 0);
            assert_eq!(balance(&s, &c), if stage == "ledger" { 0 } else { 100 });
        }
        s.c.ok(json!({"op":"resume","stage":"invoice"}));
        s.drain();
        if !auto {
            s.ok(&issue, Value::Null);
        }
        let bill = s.invoice();
        assert_eq!(bill["amount_due"], "5.00");
        assert_eq!(bill["status"], "issued");
        assert_eq!(bill["id"], draft["id"]);
        s.call("PUT", "/events/waiting/deprecate", Value::Null, &[], 400);
        let bf=s.ok("/events/backfills",json!({"external_customer_id":ALIAS,"timeframe_start":START,"timeframe_end":"2026-03-02T00:00:00Z"}));
        s.ok(
            &format!("/ingest?backfill_id={}", id(&bf)),
            json!({"events":[event("revised",7)]}),
        );
        for (action, prior, next, units) in [("close", 0, 86, 7), ("revert", 86, 0, 60)] {
            s.c.ok(json!({"op":"pause","stage":"ledger"}));
            s.ok(
                &format!("/events/backfills/{}/{action}", id(&bf)),
                Value::Null,
            );
            s.drain();
            assert_eq!(s.usage(&sub), units);
            s.search(json!(["waiting", "revised"]));
            assert_eq!(balance(&s, &c), prior);
            s.c.ok(json!({"op":"resume","stage":"ledger"}));
            s.drain();
            assert_eq!(balance(&s, &c), next);
            s.readback(&bill, &s.invoice());
        }
    }
}

#[test]
fn corrected_rows_and_exhausted_postings_do_not_leak_into_other_writes() {
    let dir = tempfile::tempdir().unwrap();
    let s = start(&dir.path().join("corrections.db"));
    let (c, sub, _) = subscribe(&s, true);
    s.report(json!([event("original", 7)]));
    s.drain();
    assert_eq!(balance(&s, &c), 86);
    delay(&s, "ledger", 5);
    let mut amendment = event("original", 11);
    amendment.as_object_mut().unwrap().remove("idempotency_key");
    s.call("PUT", "/events/original", amendment, &[], 200);
    s.drain();
    assert_eq!(s.usage(&sub), 11);
    set_time(&s, 5, true);
    s.search(json!(["original"]));
    assert_eq!(balance(&s, &c), 86);
    assert_eq!(upcoming(&s, &sub)["quantity"], 7);
    set_time(&s, 5, false);
    assert_eq!(balance(&s, &c), 78);
    assert_eq!(upcoming(&s, &sub)["quantity"], 11);
    delay(&s, "ledger", 0);
    s.c.ok(json!({"op":"arrange","operation":"stage","stage":"ledger","outcomes":["timeout","timeout","rejection"]}));
    s.report(json!([event("exhausted", 40)]));
    s.drain();
    set_time(&s, 8, false);
    assert_eq!(s.c.inspect()["queue"]["exhausted"][0]["stage"], "ledger");
    s.report(json!([event("other", 4)]));
    s.drain();
    assert_eq!(s.usage(&sub), 55);
    s.search(json!(["exhausted", "other"]));
    assert_eq!(balance(&s, &c), 70);
    assert_eq!(upcoming(&s, &sub)["quantity"], 15);
}

#[test]
fn amendment_supersedes_stale_rated_row_without_losing_its_batch_mate() {
    let dir = tempfile::tempdir().unwrap();
    let s = start(&dir.path().join("amend.db"));
    let (c, sub, _) = subscribe(&s, true);
    alert(&s);
    delay(&s, "ledger", 5);
    s.report(json!([event("corrected", 45), event("other", 1)]));
    s.drain();
    assert_eq!(s.c.inspect()["queue"]["revisions"]["rating"], 1);
    delay(&s, "ledger", 10);
    let mut amendment = event("corrected", 3);
    amendment.as_object_mut().unwrap().remove("idempotency_key");
    s.call("PUT", "/events/corrected", amendment, &[], 200);
    s.drain();
    assert_eq!(s.usage(&sub), 4);
    set_time(&s, 5, false);
    assert_eq!(balance(&s, &c), 98);
    assert_eq!(upcoming(&s, &sub)["quantity"], 1);
    set_time(&s, 10, true);
    assert_eq!(balance(&s, &c), 98);
    set_time(&s, 10, false);
    assert_eq!(balance(&s, &c), 92);
    assert_eq!(upcoming(&s, &sub)["quantity"], 4);
    assert_eq!(drops(&s), 0);
}

#[test]
fn posting_revalidates_late_customer_and_terms_and_serializes_shared_pool() {
    let dir = tempfile::tempdir().unwrap();
    let s = Run::configured(
        &dir.path().join("shared.db"),
        "pool",
        START,
        json!({"execution":{"mode":"queued"},"flags":{"customer_hierarchy":true}}),
    );
    let (payer, sub, _) = subscribe(&s, true);
    let parent = s.get(&payer);
    let child = |alias: Value| {
        s.post(
            "/customers",
            json!({
                "name":"Child","external_customer_id":alias,"email":"a@example.invalid",
                "hierarchy":{"parent_customer_id":parent["id"]}
            }),
        )
    };
    let late = child(Value::Null);
    let excluded = child(json!("excluded"));
    let second = child(json!("second"));
    let price = s.get(&sub)["price_intervals"][0]["id"].clone();
    let scope = |ids: Value| {
        s.ok(
            &format!("{sub}/price_intervals"),
            json!({"edit":[{"price_interval_id":price,"usage_customer_ids":ids}]}),
        )
    };
    scope(json!([excluded["id"], late["id"], second["id"]]));
    let row = |alias: &str, n| {
        let mut row = event(alias, n);
        row["external_customer_id"] = json!(alias);
        row
    };
    delay(&s, "ledger", 5);
    delay(&s, "invoice", 10);
    s.report(json!([row("late", 35), row("excluded", 10)]));
    s.drain();
    assert_eq!(s.usage(&sub), 10);
    s.call(
        "PUT",
        &format!("/customers/{}", id(&late)),
        json!({"external_customer_id":"late"}),
        &[],
        200,
    );
    scope(json!([late["id"], second["id"]]));
    assert_eq!(s.usage(&sub), 35);
    delay(&s, "ledger", 0);
    s.report(json!([row("second", 25)]));
    s.drain();
    assert_eq!(s.usage(&sub), 60);
    assert_eq!(balance(&s, &payer), 100);
    set_time(&s, 5, false);
    assert_eq!(balance(&s, &payer), 0);
    assert_eq!(upcoming(&s, &sub)["quantity"], 0);
    let charges = debits(&s, &payer);
    assert_eq!(charges.as_array().unwrap().len(), 1);
    assert_eq!(charges[0]["amount"], 100);
    set_time(&s, 15, false);
    let line = upcoming(&s, &sub);
    assert_eq!(line["quantity"], 60);
    assert_eq!(line["credits_applied"], "100.00");
    assert_eq!(line["amount"], "5.00");
    assert_eq!(s.c.inspect()["queue"]["exhausted"], json!([]));
}

#[test]
fn unrelated_write_cannot_run_a_delayed_calendar_wake_or_paused_close() {
    let dir = tempfile::tempdir().unwrap();
    let mut s = start(&dir.path().join("calendar.db"));
    let (c, sub, _) = subscribe(&s, true);
    delay(&s, "ledger", 3);
    delay(&s, "invoice", 5);
    let mut report = event("future", 7);
    report["timestamp"] = json!("2026-03-01T00:00:17Z");
    s.report(json!([report]));
    set_time(&s, 9, false);
    retry(&s, "ledger");
    for second in [19, 20] {
        set_time(&s, second, false);
        s.search(json!(["future"]));
        assert_eq!(balance(&s, &c), 100);
        assert_eq!(upcoming(&s, &sub)["quantity"], 0);
    }
    set_time(&s, 21, false);
    assert_eq!(balance(&s, &c), 86);
    s.post("/items", json!({"name":"Other"}));
    assert_eq!(upcoming(&s, &sub)["quantity"], 0);
    set_time(&s, 22, false);
    assert_eq!(upcoming(&s, &sub)["quantity"], 7);
    s.c.ok(json!({"op":"pause","stage":"invoice"}));
    s.advance(READY);
    s.search(json!(["future"]));
    assert_eq!(s.get("/invoices")["data"], json!([]));
    assert_eq!(s.get("/invoices?status=draft")["data"], json!([]));
    s.c.ok(json!({"op":"resume","stage":"invoice"}));
    s.drain();
    let bill = s.invoice();
    assert_eq!(bill["line_items"][0]["quantity"], 7);
    assert_eq!(bill["line_items"][0]["credits_applied"], "14.00");
}
