//! Synthetic, offline HTTP replay and local-only runtime guarantees.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "vcr/strict.rs"]
mod strict;

use control::Client;
use serde_json::{Value, json};
use strict::{ANCHOR, compare, playback, replay};

fn cash() -> Value {
    serde_json::from_str(include_str!("vcr/harness/cash.json")).unwrap()
}

fn cash_requests() -> Vec<(i64, Value)> {
    let customer = "/customers/{{customer}}";
    let transactions = "/customers/{{customer}}/balance_transactions";
    let create = json!({"method":"POST","target":"/customers","account":"synthetic","headers":{},
        "body":{"name":"Synthetic","email":"a@example.invalid","currency":"USD","external_customer_id":"shared"}});
    let increment = |amount: &str| {
        json!({"method":"POST","target":transactions,"account":"synthetic",
        "headers":{"idempotency-key":"cash"},"body":{"type":"increment","amount":amount}})
    };
    let get =
        |target: &str| json!({"method":"GET","target":target,"account":"synthetic","headers":{}});
    [
        create,
        increment("12.00"),
        increment("12.00"),
        increment("13.00"),
        get(customer),
        get(transactions),
    ]
    .into_iter()
    .map(|req| (0, req))
    .collect()
}

#[test]
fn keyed_cash_retry_and_conflict_leave_one_transaction() {
    let replies = replay("cash", &cash(), &cash_requests()).unwrap();
    let tx = &replies[1]["body"];
    assert_eq!(tx["starting_balance"], "0.00");
    assert_eq!(tx["ending_balance"], "12.00");
    assert_eq!(&replies[2]["body"], tx);
    assert_eq!(replies[2]["headers"]["idempotent-replayed"], "true");
    assert_eq!(replies[3]["status"], 409);
    assert_eq!(replies[3]["body"]["status"], 409);
    assert_eq!(replies[4]["body"]["balance"], "12.00");
    assert_eq!(replies[4]["body"]["currency"], "USD");
    assert_eq!(replies[4]["body"]["id"], replies[0]["body"]["id"]);
    assert_eq!(replies[5]["body"]["data"], json!([tx]));
}

#[test]
fn first_divergence_is_the_balance_even_when_history_also_differs() {
    let mut tape = cash();
    tape["interactions"][4]["reply"]["body"]["balance"] = json!("120.00");
    tape["interactions"][5]["reply"]["body"]["data"][0]["id"] = json!("private-marker");
    let err = replay("cash", &tape, &cash_requests()).unwrap_err();
    assert_eq!(
        serde_json::to_value(err).unwrap(),
        json!({"scenario":"cash","step":5,"at":ANCHOR,"field":"reply.body.balance"})
    );
    tape["interactions"][4]["reply"]["body"]["balance"] = json!("12.00");
    let err = replay("cash", &tape, &cash_requests()).unwrap_err();
    assert_eq!(err.step, 6);
    assert_eq!(err.field, "reply.body.data[0].id");
    assert!(!format!("{err:?}").contains("private-marker"));
}

#[test]
fn strict_identity_and_redacted_differences() {
    let req = json!({"method":"POST","account":"synthetic","target":"/plans?x=a&x=b",
        "headers":{"dry-run":"true","include-changed-resources":"true","idempotency-key":"key","create-pending-subscription-change":"true"},
        "body":{"date":"2026-02-28","amount":"1.00","items":[null,2],"optional":null}});
    let mut tape = cash();
    tape["interactions"] = json!([{"offset_seconds":7,"request":req,
        "reply":{"status":400,"headers":{},"body":{"status":400}}}]);
    let check = |request| playback("identity", &tape, &[(7, request)]);
    let mut reordered = req.clone();
    reordered["body"] =
        json!({"optional":null,"items":[null,2],"amount":"1.00","date":"2026-02-28"});
    check(reordered).unwrap();
    for (pointer, value, field) in [
        ("/target", json!("/plans?x=b&x=a"), "target"),
        ("/target", json!("/plans?x=a"), "target"),
        ("/target", json!("//private-marker.invalid"), "target"),
        ("/method", json!("GET"), "method"),
        ("/account", json!("other"), "account"),
        ("/body/amount", json!("1.0"), "body.amount"),
        ("/body/amount", json!(1.00), "body.amount"),
        ("/body/date", json!("2026-03-01"), "body.date"),
        ("/body/items", json!([2, null]), "body.items[0]"),
    ] {
        let mut changed = req.clone();
        *changed.pointer_mut(pointer).unwrap() = value;
        let err = check(changed).unwrap_err();
        assert_eq!(err.field, format!("request.{field}"));
        assert_eq!(
            (err.scenario.as_str(), err.step, err.at.as_str()),
            ("identity", 1, "2026-03-01T00:00:07.000Z")
        );
    }
    for name in req["headers"].as_object().unwrap().keys() {
        let mut changed = req.clone();
        changed["headers"].as_object_mut().unwrap().remove(name);
        assert_eq!(
            check(changed).unwrap_err().field,
            format!("request.headers.{name}")
        );
    }
    let mut absent = req.clone();
    absent["body"].as_object_mut().unwrap().remove("optional");
    assert_eq!(check(absent).unwrap_err().field, "request.body.optional");
    let mut no_body = req.clone();
    no_body.as_object_mut().unwrap().remove("body");
    let mut null_body = no_body.clone();
    null_body["body"] = Value::Null;
    tape["interactions"][0]["request"] = null_body;
    assert_eq!(
        playback("identity", &tape, &[(7, no_body)])
            .unwrap_err()
            .field,
        "request.body"
    );
    let expected = json!({"ledger":[{"amount":"12.00","currency":"USD"}]});
    for (key, value) in [("amount", "12.0"), ("currency", "EUR")] {
        let mut changed = expected.clone();
        changed["ledger"][0][key] = json!(value);
        let err = compare("state", 3, ANCHOR, &expected, &changed).unwrap_err();
        assert_eq!(err.field, format!("state.ledger[0].{key}"));
    }
    let err = compare(
        "state",
        3,
        ANCHOR,
        &json!({"metadata":{"private-marker":"value"}}),
        &json!({"metadata":{}}),
    )
    .unwrap_err();
    assert_eq!(err.field, "state.metadata.*");
}

#[test]
fn both_sides_malformed_unused_or_out_of_scope_still_fail_closed() {
    let mut requests = cash_requests();
    for (pointer, value, field) in [
        ("/target", json!("/v1/ping"), "request.target"),
        (
            "/target",
            json!("https://private-marker.invalid"),
            "request.target",
        ),
        (
            "/headers",
            json!({"authorization":"Bearer private-marker"}),
            "request.headers",
        ),
        ("/method", json!("private-marker"), "request.method"),
        ("/account", Value::Null, "request.account"),
    ] {
        let mut tape = cash();
        *tape["interactions"][0]["request"]
            .pointer_mut(pointer)
            .unwrap() = value;
        requests[0].1 = tape["interactions"][0]["request"].clone();
        let err = playback("cash", &tape, &requests).unwrap_err();
        assert_eq!(err.field, field);
        assert!(!format!("{err:?}").contains("private-marker"));
    }
    let requests = cash_requests();
    let err = playback("cash", &cash(), &requests[..5]).unwrap_err();
    assert_eq!(
        (err.scenario.as_str(), err.step, err.field.as_str()),
        ("cash", 6, "unused")
    );
    let mut tape = cash();
    tape["interactions"][0]
        .as_object_mut()
        .unwrap()
        .remove("bind");
    assert_eq!(
        playback("cash", &tape, &requests).unwrap_err().field,
        "unbound alias"
    );
    let mut rebound = cash();
    rebound["interactions"][1]["bind"] = json!({"/body/id":"{{customer}}"});
    rebound["interactions"][1]["reply"]["body"]["id"] = json!("{{customer}}");
    assert_eq!(
        playback("cash", &rebound, &requests).unwrap_err().field,
        "bind"
    );
    let mut tape = cash();
    tape["interactions"][1]["bind"] = json!({"/body/ending_balance":"{{balance}}"});
    tape["interactions"][1]["reply"]["body"]["ending_balance"] = json!("{{balance}}");
    assert_eq!(
        playback("cash", &tape, &requests).unwrap_err().field,
        "bind"
    );
}

#[test]
fn scheduled_backfill_requires_terminal_read_within_budget() {
    let mut tape: Value = serde_json::from_str(include_str!("vcr/harness/backfill.json")).unwrap();
    let requests = [
        (
            0,
            json!({"method":"POST","account":"synthetic","target":"/events/backfills","headers":{},
        "body":{"timeframe_start":"2026-02-01T00:00:00Z","timeframe_end":"2026-02-02T00:00:00Z","close_time":"2026-03-01T00:00:02Z"}}),
        ),
        (
            0,
            json!({"method":"GET","account":"synthetic","target":"/events/backfills/{{backfill}}","headers":{}}),
        ),
    ];
    let run = |t: &Value| replay("reflection", t, &requests);
    let replies = run(&tape).unwrap();
    assert_eq!(replies[0]["body"]["status"], "pending");
    assert_eq!(replies[1]["body"]["status"], "reflected");
    for offsets in [json!([]), json!([1, 1]), json!([i64::MAX])] {
        tape["interactions"][1]["poll"]["retry_offsets"] = offsets;
        let err = playback("reflection", &tape, &requests).unwrap_err();
        assert_eq!(err.step, 2);
        assert!(err.field.starts_with("poll"));
    }
    tape["interactions"][1]["poll"]["retry_offsets"] = json!([1]);
    let err = run(&tape).unwrap_err();
    assert_eq!(
        (err.step, err.field.as_str(), err.at.as_str()),
        (2, "reply.body.status", "2026-03-01T00:00:01.000Z")
    );
    tape["interactions"][1]["poll"]["retry_offsets"] = json!([1, 2]);
    tape["interactions"][1]["poll"]["intermediate"][0]["body"]["status"] = json!("reverted");
    let err = run(&tape).unwrap_err();
    assert_eq!(
        (err.step, err.field.as_str(), err.at.as_str()),
        (2, "reply.body.status", ANCHOR)
    );
}

// These are local runtime controls. No hosted clock, fault injection or
// callback receiver is exposed in the public request sequence.
fn cash_write(c: &Client, path: &str, amount: &str) -> common::Reply {
    c.twin.call(
        path,
        common::Options {
            method: "POST",
            headers: &[("idempotency-key", "shared-write")],
            body: Some(json!({"amount":amount,"type":"increment"})),
            ..Default::default()
        },
    )
}

#[test]
fn restored_and_restarted_retries_do_not_cross_scopes_or_duplicate_cash() {
    use sha2::{Digest, Sha256};
    let root = tempfile::tempdir().unwrap();
    let db = root.path().join("shared.db");
    let start = |account: &str| {
        Client::start(
            Some(&db),
            json!({"run":"retry","account":account,"mode":"test"}),
        )
    };
    let accounts = [("synthetic", "12.00"), ("other", "17.00")];
    let clients = accounts.map(|(account, _)| start(account));
    let waiting = std::thread::scope(|scope| {
        let jobs=[0,1].map(|i|{
            let c=&clients[i];
            let amount=accounts[i].1;
            scope.spawn(move || {
                let customer = c.twin.call("/customers",common::Options{
                    method:"POST",headers:&[("idempotency-key","shared-create")],
                    body:Some(cash_requests()[0].1["body"].clone()),..Default::default()
                });
                assert_eq!(customer.status,201);
                let path=format!("/customers/{}/balance_transactions",customer.body["id"].as_str().unwrap());
                c.ok(json!({"op":"drain","limit":10}));
                c.ok(json!({"op":"arrange","operation":"deliver","outcomes":["rejection","success"]}));
                let tx = cash_write(c,&path,amount);
                assert_eq!(tx.status,200);
                assert_eq!(tx.body["ending_balance"],amount);
                assert_eq!(c.ok(json!({"op":"drain","limit":10}))["next_due"],"2026-03-01T00:00:05Z");
                c.ok(json!({"op":"checkpoint","label":"queued"}));
                let queued=c.inspect();
                assert_eq!(queued["pending"].as_array().unwrap().len(),1);
                assert_eq!(queued["attempts"][1]["outcome"],"rejection");
                (path,tx.body,queued)
            })
        });
        jobs.map(|job| job.join().unwrap())
    });
    drop(clients);
    assert_ne!(waiting[0].0, waiting[1].0);
    let restarted = accounts.map(|(account, _)| start(account));
    for (i, c) in restarted.iter().enumerate() {
        let (path, tx, queued) = &waiting[i];
        let (name, amount) = accounts[i];
        compare(name, 1, ANCHOR, queued, &c.inspect()).unwrap();
        let other = &restarted[1 - i];
        assert!(
            c.send(json!({"scope":other.scope,"command":{"op":"inspect"}}))["error"].is_string()
        );
        assert_eq!(c.twin.get(&waiting[1 - i].0).status, 404);
        let mut completed = None;
        for branch in 0..2 {
            if branch == 1 {
                c.ok(json!({"op":"restore","label":"queued"}));
                compare(name, 2, ANCHOR, queued, &c.inspect()).unwrap();
            }
            let replayed = cash_write(c, path, amount);
            assert_eq!(replayed.status, 200);
            assert_eq!(replayed.headers["idempotent-replayed"], "true");
            compare(name, 3, ANCHOR, tx, &replayed.body).unwrap();
            let at = "2026-03-01T00:00:05Z";
            assert_eq!(c.ok(json!({"op":"advance","to":at}))["count"], 1);
            let customer = c.twin.get("/customers/external_customer_id/shared").body;
            assert_eq!(customer["balance"], amount);
            let history = c.twin.get(path);
            assert_eq!(history.status, 200);
            compare(name, 4, at, &json!([tx]), &history.body["data"]).unwrap();
            let done = c.inspect();
            assert_eq!(done["pending"], json!([]));
            assert_eq!(done["outbox"].as_array().unwrap().len(), 2);
            assert_eq!(done["callbacks"].as_array().unwrap().len(), 3);
            assert_eq!(done["attempts"][2]["outcome"], "success");
            // First callback is customer creation. Both subsequent deliveries
            // must carry exactly this scope's balance and transaction.
            let payload = json!({"type":"customer.balance_transaction_created","customer":customer,
                "properties":{"balance_transaction":tx}});
            let digest = format!(
                "{:x}",
                Sha256::digest(serde_json::to_vec(&payload).unwrap())
            );
            for (index, callback) in done["callbacks"].as_array().unwrap().iter().enumerate() {
                assert_eq!(callback["correlation"], customer["id"]);
                assert_eq!(callback["id"], done["outbox"][index.min(1)]["id"]);
                if index > 0 {
                    assert_eq!(callback["payload_sha256"], digest);
                }
            }
            if let Some(first) = completed.as_ref() {
                compare(name, 5, at, first, &done).unwrap();
            }
            completed = Some(done);
        }
    }
}
