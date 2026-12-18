//! Synthetic ORB-56 probes only. Setup is outside each tape and repeated
//! after restoring the empty twin. No recording or hosted transport.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "capture_prep/usage/projection.rs"]
mod projection;
#[path = "vcr/strict.rs"]
mod strict;

use common::{Options, Reply, Twin};
use control::Client;
use projection::Bindings;
use serde_json::{Value, json};

const REPRICING: &str = include_str!("capture_prep/usage/repricing.json");
const STAGED: &str = include_str!("capture_prep/usage/staged-conflict.json");
const THRESHOLD: &str = include_str!("capture_prep/usage/threshold-equality.json");

fn create(twin: &Twin, path: &str, body: Value) -> Value {
    let reply = twin.call(
        path,
        Options {
            method: "POST",
            body: Some(body),
            ..Default::default()
        },
    );
    assert_eq!(reply.status, 201, "synthetic setup {path}");
    reply.body
}

// Same SUM and graduated tiers as tests/rating.rs and the fixed-quantity
// lifecycle in tests/subscriptions. Bill the fixed fee in arrears so a
// single upcoming line makes any leakage from staging visible.
fn setup(twin: &Twin, fixed: bool) -> Bindings {
    let mut ids = Bindings::default();
    let payer = create(
        twin,
        "/customers",
        json!({
            "name":"Synthetic","external_customer_id":"synthetic-usage","email":"usage@example.invalid",
            "currency":"USD","timezone":"UTC","auto_issuance":false,"auto_collection":false,"email_delivery":false
        }),
    );
    ids.bind("customer-1", &payer["id"]);
    let item = create(twin, "/items", json!({"name":"Calls"}));
    ids.bind("item-1", &item["id"]);
    let (price, start, end) = if fixed {
        (
            json!({"name":"Seats","cadence":"monthly","item_id":item["id"],"fixed_price_quantity":1,
            "billed_in_advance":false,"model_type":"unit","unit_config":{"unit_amount":"31"}}),
            "2026-03-01T00:00:00Z",
            "2026-04-01T00:00:00Z",
        )
    } else {
        let metric = create(
            twin,
            "/metrics",
            json!({"name":"Calls","description":null,"item_id":item["id"],
            "sql":"SELECT SUM(units) FROM events WHERE event_name = 'calls'"}),
        );
        ids.bind("metric-1", &metric["id"]);
        (
            json!({"name":"Calls","cadence":"monthly","item_id":item["id"],"billable_metric_id":metric["id"],
            "model_type":"tiered","tiered_config":{"tiers":[
                {"first_unit":0,"last_unit":10,"unit_amount":"0.50"},
                {"first_unit":10,"last_unit":null,"unit_amount":"0.10"}]}}),
            "2026-02-15T00:00:00Z",
            "2026-03-15T00:00:00Z",
        )
    };
    let plan = create(
        twin,
        "/plans",
        json!({"name":"Synthetic","currency":"USD","prices":[{"price":price}]}),
    );
    ids.bind("price-1", &plan["prices"][0]["id"]);
    let sub = create(
        twin,
        "/subscriptions",
        json!({"customer_id":payer["id"],"plan_id":plan["id"],
        "start_date":start,"align_billing_with_subscription_start_date":true,"auto_issuance":false}),
    );
    ids.bind("subscription-1", &sub["id"]);
    assert!(
        sub["customer"]["id"] == payer["id"]
            && sub["price_intervals"][0]["price"]["id"] == plan["prices"][0]["id"]
    );
    assert!(sub["status"] == "active" && sub["auto_issuance"] == false);
    assert!(
        sub["current_billing_period_start_date"] == start
            && sub["current_billing_period_end_date"] == end
    );
    ids
}

fn requests(area: &str) -> Vec<(i64, Value)> {
    let manifest: Value = serde_json::from_str(include_str!("capture_prep/manifest.json")).unwrap();
    assert_eq!(manifest["source"], "synthetic");
    assert_eq!(manifest["hosted"], "blocked");
    assert_eq!(manifest["anchor"], strict::ANCHOR);
    assert_eq!(
        manifest["poll"],
        json!({"attempts":6,"interval_seconds":5,"deadline_seconds":30})
    );
    let case = manifest["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["area"] == area)
        .unwrap();
    let mut tokens = Bindings::default();
    for (token, label) in [
        ("{customer_id}", "customer-1"),
        ("{subscription_id}", "subscription-1"),
        ("{price_id}", "price-1"),
        ("{subscription_change_id}", "change-1"),
        ("{metric_id}", "metric-1"),
        ("{item_id}", "item-1"),
    ] {
        tokens.bind(token, &json!(label));
    }
    let mut offset = 0;
    case["steps"]
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, step)| {
            let name = step.as_str().unwrap();
            let mut req = manifest["requests"][name].clone();
            req["account"] = manifest["account"].clone();
            if req.get("headers").is_none() {
                req["headers"] = json!({});
            }
            tokens.expand(&mut req);
            let at = offset;
            offset += if area == "repricing" && i > 1 && matches!(name, "usage" | "upcoming") {
                30
            } else {
                2
            };
            (at, req)
        })
        .collect()
}

fn send(client: &Client, req: &Value, at: &str) -> Reply {
    client.ok(json!({"op":"advance","to":at}));
    let headers = req["headers"]
        .as_object()
        .unwrap()
        .iter()
        .map(|(name, v)| (name.as_str(), v.as_str().unwrap()))
        .collect::<Vec<_>>();
    client.twin.call(
        req["target"].as_str().unwrap(),
        Options {
            method: req["method"].as_str().unwrap(),
            headers: &headers,
            body: req.get("body").cloned(),
            ..Default::default()
        },
    )
}

fn instant(offset: i64) -> String {
    let anchor = strict::ANCHOR
        .parse::<orb_twin::runtime::Instant>()
        .unwrap();
    (anchor + chrono::TimeDelta::seconds(offset))
        .to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

fn observe(
    area: &str,
    step: usize,
    row: &Value,
    mut read: impl FnMut(&str) -> Value,
    trace: &mut Vec<(String, Value)>,
) -> Result<(), strict::Difference> {
    let offset = row["offset_seconds"].as_i64().unwrap();
    let poll = row.get("poll");
    if let Some(poll) = poll {
        assert_eq!(
            poll["retry_offsets"],
            json!((1..6).map(|i| offset + 5 * i).collect::<Vec<_>>())
        );
        assert_eq!(poll["intermediate"].as_array().unwrap().len(), 1);
    }
    let attempts = if poll.is_some() { 6 } else { 1 };
    for i in 0..attempts {
        let at = instant(offset + i * 5);
        let actual = read(&at);
        trace.push((at.clone(), actual.clone()));
        if i + 1 == attempts || actual != row["poll"]["intermediate"][0] {
            return strict::compare(area, step, &at, &row["reply"], &actual);
        }
    }
    unreachable!()
}

fn run(area: &str, fixture: &str) {
    let tape: Value = serde_json::from_str(fixture).unwrap();
    let requests = requests(area);
    let expected = strict::playback(area, &tape, &requests).unwrap();
    let clean = || {
        Client::start(
            None,
            json!({"run":area,"account":"synthetic","mode":"test"}),
        )
    };
    let exercise = |client: &Client| {
        let mut ids = setup(&client.twin, area == "staged-conflict");
        let mut trace = Vec::new();
        let mut keyed = std::collections::BTreeMap::new();
        for (i, (_, template)) in requests.iter().enumerate() {
            let mut req = template.clone();
            ids.expand(&mut req);
            let row = &tape["interactions"][i];
            assert_eq!(
                row.get("poll").is_some(),
                area == "repricing" && matches!(i, 3 | 4 | 8 | 9)
            );
            assert!(
                req["headers"].get("idempotency-key")
                    == expected[i]["headers"].get("idempotency-key")
            );
            observe(
                area,
                i + 1,
                row,
                |at| {
                    let reply = send(client, &req, at);
                    if area == "staged-conflict" && i == 3 && reply.status == 200 {
                        ids.bind("change-1", &reply.body["pending_subscription_change"]["id"]);
                    }
                    // A replay must match even fields omitted by the projection.
                    // Check in memory, without including either body in a failure.
                    if let Some(key) = req["headers"]["idempotency-key"].as_str() {
                        let prior = keyed.insert(key.to_owned(), (req.clone(), reply.body.clone()));
                        assert_eq!(
                            prior.is_some(),
                            expected[i]["headers"]["idempotent-replayed"] == "true"
                        );
                        if let Some((original, body)) = prior {
                            assert!(
                                original == req && body == reply.body,
                                "{area} step {} changed replay",
                                i + 1
                            );
                        }
                    }
                    ids.reply(&expected[i], &reply)
                },
                &mut trace,
            )
            .unwrap();
        }
        trace
    };
    std::thread::scope(|scope| {
        let isolated = scope.spawn(|| exercise(&clean()));
        let client = clean();
        client.ok(json!({"op":"checkpoint","label":"clean"}));
        let first = json!(exercise(&client));
        client.ok(json!({"op":"restore","label":"clean"}));
        let restored = json!(exercise(&client));
        strict::compare(area, 0, strict::ANCHOR, &first, &restored).unwrap();
        strict::compare(
            area,
            0,
            strict::ANCHOR,
            &first,
            &json!(isolated.join().unwrap()),
        )
        .unwrap();
    });
}

#[test]
fn repricing() {
    run("repricing", REPRICING)
}
#[test]
fn staged_conflict() {
    run("staged-conflict", STAGED)
}
#[test]
fn threshold_equality() {
    run("threshold-equality", THRESHOLD)
}

#[test]
fn stale_reads_must_reach_the_terminal_projection() {
    let tape: Value = serde_json::from_str(REPRICING).unwrap();
    let row = &tape["interactions"][3];
    let stale = &row["poll"]["intermediate"][0];
    let mut trace = Vec::new();
    let failure = observe("repricing", 4, row, |_| stale.clone(), &mut trace).unwrap_err();
    assert_eq!(trace.len(), 6);
    assert_eq!(failure.at, "2026-03-01T00:00:31.000Z");
    assert_eq!(failure.field, "state.body.data[0].usage[0].quantity");
    let mut replies = [stale, stale, &row["reply"]].into_iter();
    trace.clear();
    observe(
        "repricing",
        4,
        row,
        |_| replies.next().unwrap().clone(),
        &mut trace,
    )
    .unwrap();
    assert_eq!(trace.len(), 3);
    assert_eq!(trace[0].1, *stale);
    assert_eq!(trace[1].0, "2026-03-01T00:00:11.000Z");
    assert_eq!(trace[2].1, row["reply"]);
    trace.clear();
    let mut unexpected = stale.clone();
    unexpected["body"]["data"][0]["usage"][0]["quantity"] = json!(9);
    assert!(observe("repricing", 4, row, |_| unexpected.clone(), &mut trace).is_err());
    assert_eq!(trace.len(), 1);
}

#[test]
fn reject_changed_references_and_replay_markers_without_logging_values() {
    let tape: Value = serde_json::from_str(STAGED).unwrap();
    let expected = &tape["interactions"][9]["reply"];
    let mut ids = Bindings::default();
    for (alias, raw) in [
        ("change-1", "canary-change"),
        ("price-1", "canary-price"),
        ("subscription-1", "canary-sub"),
        ("customer-1", "canary-payer"),
    ] {
        ids.bind(alias, &json!(raw));
    }
    let mut reply = Reply {
        status: 200,
        body: expected["body"].clone(),
        headers: Default::default(),
    };
    ids.expand(&mut reply.body);
    reply.body["customer"]["email"] = json!("canary@example.invalid");
    reply.body["metadata"] = json!({"hosted_url":"https://canary.invalid"});
    reply
        .headers
        .insert("set-cookie", "canary".parse().unwrap());
    reply
        .headers
        .insert("idempotency-key", "stage".parse().unwrap());
    let check = |reply: &Reply| {
        let projected = ids.reply(expected, reply);
        assert!(!projected.to_string().contains("canary"));
        strict::compare("staged-conflict", 10, &instant(18), expected, &projected)
    };
    assert_eq!(
        check(&reply).unwrap_err().field,
        "state.headers.idempotent-replayed"
    );
    reply
        .headers
        .insert("idempotent-replayed", "true".parse().unwrap());
    check(&reply).unwrap();
    reply
        .headers
        .append("idempotent-replayed", "true".parse().unwrap());
    assert!(check(&reply).is_err());
    reply
        .headers
        .insert("idempotent-replayed", "true".parse().unwrap());
    reply
        .headers
        .insert("idempotency-key", "canary".parse().unwrap());
    assert_eq!(
        check(&reply).unwrap_err().field,
        "state.headers.idempotency-key"
    );
    reply
        .headers
        .insert("idempotency-key", "stage".parse().unwrap());
    reply.body["pending_subscription_change"]["id"] = json!("canary-other");
    let diff = check(&reply).unwrap_err();
    assert_eq!(diff.field, "state.body.pending_subscription_change.id");
    assert!(!format!("{diff:?}").contains("canary"));
}

#[test]
fn withhold_unreviewed_problems_and_detect_financial_drift() {
    let tape: Value = serde_json::from_str(THRESHOLD).unwrap();
    let expected = &tape["interactions"][3]["reply"];
    let mut reply = Reply {
        status: 400,
        headers: Default::default(),
        body: expected["body"].clone(),
    };
    reply.body["detail"] = json!("canary@example.invalid");
    let mut ids = Bindings::default();
    let actual = ids.reply(expected, &reply);
    assert_eq!(actual["body"]["type"], "#400-constraint-violation");
    assert!(!actual.to_string().contains("canary"));
    let diff =
        strict::compare("threshold-equality", 4, &instant(6), expected, &actual).unwrap_err();
    assert_eq!(diff.field, "state.body.detail");
    let tape: Value = serde_json::from_str(REPRICING).unwrap();
    let expected = &tape["interactions"][9]["reply"];
    ids.bind("price-1", &json!("canary-price"));
    ids.bind("customer-1", &json!("canary-customer"));
    ids.bind("subscription-1", &json!("canary-subscription"));
    let mut reply = Reply {
        status: 200,
        headers: Default::default(),
        body: expected["body"].clone(),
    };
    ids.expand(&mut reply.body);
    reply.body["line_items"][0]["subtotal"] = json!("5.100");
    let actual = ids.reply(expected, &reply);
    assert_eq!(actual["body"]["line_items"][0]["subtotal"], "5.100");
    let diff = strict::compare("repricing", 10, &instant(102), expected, &actual).unwrap_err();
    assert_eq!(diff.field, "state.body.line_items[0].subtotal");
    assert!(!format!("{diff:?}").contains("5.100"));
}
