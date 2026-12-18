//! Public readbacks supplement the synthetic invoice and clock fixtures.
//! Error text, exact timestamps and the choices in the two probes are twin-only.
use super::*;

pub(super) fn constraint(body: &Value, title: &str) {
    assert_eq!(
        body,
        &json!({"status":400,"title":title,"detail":title,
        "type":"https://docs.withorb.com/reference/error-responses#400-constraint-violation"})
    );
}

#[test]
fn usd_history_and_block_metadata_by_both_customer_ids() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let history = format!("{c}/credits/ledger?currency=USD");
    let grant = |amount: i32| {
        s.entry(
            ALIAS,
            json!({"entry_type":"increment","currency":"USD","amount":amount}),
        )
    };
    let first = grant(2);
    let mut last = grant(6);
    let page = s.get(&format!("{history}&limit=1"));
    assert_eq!(page["data"], json!([last]));
    let cursor = page["pagination_metadata"]["next_cursor"].as_str().unwrap();
    let next = s.get(&format!("{history}&limit=1&cursor={cursor}"));
    assert_eq!(next["data"], json!([first]));
    assert_eq!(
        next["pagination_metadata"],
        json!({"has_more":false,"next_cursor":null})
    );
    let b = block(&last);
    for (patch, expected) in [
        (
            json!({"source":"demo","keep":"yes"}),
            json!({"source":"demo","keep":"yes"}),
        ),
        (json!({"source":null}), json!({"keep":"yes"})),
    ] {
        let reply = s.call("PUT", &b, json!({"metadata":patch}), &[], 200);
        assert_eq!(reply.body["metadata"], expected);
        assert_eq!(s.get(&b), reply.body);
        last["metadata"] = expected;
        assert_eq!(
            s.get(&format!("{history}&limit=1000"))["data"],
            json!([last, first])
        );
        assert_eq!(
            s.get(&format!("{ALIAS}/credits?currency=USD"))["data"]
                .as_array()
                .unwrap()
                .iter()
                .find(|row| id(row) == id(&reply.body)),
            Some(&reply.body)
        );
    }
}

#[test]
fn omitted_currency_cannot_modify_a_nondefault_block() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let expiry = "2026-03-10";
    let buy = |unit: &str| {
        s.entry(
            &c,
            json!({"entry_type":"increment","amount":6,"currency":unit,"expiry_date":expiry}),
        )
    };
    let tokens = buy("tokens");
    let default = buy("credits");
    s.entry(
        ALIAS,
        json!({"entry_type":"decrement","currency":"tokens","amount":1}),
    );
    let snapshot = || {
        ["credits", "tokens"].map(|unit| {
            let path = format!("{c}/credits");
            [
                s.get(&format!("{path}?currency={unit}")),
                s.get(&format!("{path}/ledger?currency={unit}")),
                s.get(&format!("{path}/balance?currency={unit}")),
            ]
        })
    };
    let before = snapshot();
    assert_eq!(before[1][2]["balance"], 5);
    let target = id(&tokens["credit_block"]);
    for customer in [ALIAS, c.as_str()] {
        let path = format!("{customer}/credits/ledger_entry");
        for body in [
            json!({"entry_type":"void","block_id":target,"amount":1,"void_reason":"refund"}),
            json!({"entry_type":"amendment","block_id":target,"amount":1}),
            json!({"entry_type":"expiration_change","block_id":target,"amount":1,
                "expiry_date":expiry,"target_expiry_date":"2026-03-20"}),
        ] {
            let rejected = s.call("POST", &path, body, &[], 400);
            constraint(&rejected.body, "Invalid ledger operation");
            assert_eq!(snapshot(), before);
        }
    }

    // The same expiry in another unit must not make the default source ambiguous.
    let moved = s.entry(
        ALIAS,
        json!({"entry_type":"expiration_change","amount":1,
            "expiry_date":expiry,"target_expiry_date":"2026-03-20"}),
    );
    assert_eq!(moved["credit_block"], default["credit_block"]);
    assert_eq!(s.get(&block(&default))["balance"], 5);
    assert_eq!(snapshot()[1], before[1]);
}

#[test]
fn omitted_expiry_and_partial_refund_probe() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let filters = json!([{"field":"item_id","operator":"includes","values":["A"]}]);
    let e = s.entry(
        &c,
        json!({"entry_type":"increment","amount":10,"expiry_date":"2026-03-10","filters":filters}),
    );
    s.entry(
        &c,
        json!({"entry_type":"expiration_change","amount":4,
            "block_id":id(&e["credit_block"]),"target_expiry_date":"2026-03-20"}),
    );
    let blocks = s.get(&format!("{c}/credits"));
    let target = blocks["data"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["expiry_date"] == "2026-03-20T00:00:00Z")
        .unwrap();
    assert_eq!(target["filters"], filters);
    let v = s.entry(
        &c,
        json!({"entry_type":"void","amount":1.25,"block_id":id(target),"void_reason":"refund"}),
    );
    assert_eq!(v["ending_balance"], json!(8.75));
    assert_eq!(s.get(&block(&v))["balance"], json!(2.75));
    let log = s.get(&format!("{c}/credits/ledger"));
    assert_eq!(log["data"][1]["amount"], 4);
    assert_eq!(log["data"][1]["void_amount"], json!(1.25));
    assert_eq!(log["data"][0], v);
    s.control(json!({"op":"advance","to":"2026-03-10T00:00:00Z"}));
    assert_eq!(s.balance(&c)["balance"], json!(2.75));
}

#[test]
fn gated_threshold_public_settlement_and_replacement_probe() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    s.control(json!({"op":"advance","to":"2026-03-05T00:00:00Z"}));
    let path = format!("{c}/credits/top_ups");
    s.entry(&c, grant(6));
    let mut other = rule();
    other["currency"] = json!("tokens");
    s.entry(
        &c,
        json!({"entry_type":"increment","currency":"tokens","amount":7}),
    );
    let other = s.post(&path, other);
    let current = s.post(&format!("{ALIAS}/credits/top_ups"), rule());
    assert_eq!(s.get("/invoices")["data"], json!([]));
    s.entry(ALIAS, spend(1));
    let initial = s.balance(&c);
    assert_eq!(initial["balance"], 5);
    assert_eq!(initial["pending_payment_balance"], 10);
    let grant = s.get(&format!("{c}/credits/ledger?entry_type=increment"))["data"][0].clone();
    let funding = format!("{}/invoices", block(&grant));
    let pending = s.get(&funding);
    assert_eq!(pending["block"]["status"], "pending_payment");
    assert_eq!(pending["invoices"].as_array().unwrap().len(), 1);
    let invoice = format!("/invoices/{}", id(&pending["invoices"][0]));
    let issued = s.get(&invoice);
    assert_eq!(issued["status"], "issued");
    assert_eq!(issued["total"], "2.00");
    s.entry(&c, spend(1));
    assert_eq!(s.get("/invoices")["data"], json!([issued]));
    assert_eq!(s.balance(&c)["balance"], 4);
    assert_eq!(s.get(&funding), pending);
    s.control(json!({"op":"checkpoint","label":"pending"}));
    let paid = format!("{invoice}/mark_paid");
    let body = json!({"payment_received_date":"2026-03-05"});
    let headers = [("Idempotency-Key", "settle-once")];
    let payment = s.call("POST", &paid, body.clone(), &headers, 200);
    assert_eq!(s.get(&invoice), payment.body);
    assert_eq!(payment.body["status"], "paid");
    assert_eq!(payment.body["payment_received_at"], "2026-03-05T00:00:00Z");
    assert_eq!(s.get(&funding)["block"]["status"], "active");
    let replay = s.call("POST", &paid, body.clone(), &headers, 200);
    assert_eq!(replay.headers["idempotent-replayed"], "true");
    assert_eq!(replay.body, payment.body);
    let error = s.call("POST", &paid, body, &[], 400);
    constraint(&error.body, "Invalid payment or credit operation");
    assert_eq!(s.balance(&c)["balance"], 14);
    assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
    for replace in [false, true] {
        s.control(json!({"op":"restore","label":"pending"}));
        let rules = s.get(&path);
        assert_eq!(rules["data"].as_array().unwrap().len(), 2);
        if replace {
            // Local choice: replacing also voids the outstanding purchase.
            let mut next = rule();
            next["threshold"] = json!("3");
            let replacement = s.post(&path, next);
            let active = s.get(&path);
            let active = active["data"].as_array().unwrap();
            assert_eq!(active.len(), 2);
            assert!(active.contains(&other) && active.contains(&replacement));
        } else {
            s.delete(&format!("{ALIAS}/credits/top_ups/{}", id(&current)));
            assert_eq!(s.get(&path)["data"], json!([other]));
        }
        assert_eq!(s.get(&invoice)["status"], "void");
        assert_eq!(s.get(&funding)["block"]["balance"], 0);
        assert_eq!(s.balance(&c)["balance"], 4);
        assert_eq!(s.balance(&c)["pending_payment_balance"], 0);
        assert_eq!(
            s.get(&format!("{c}/credits/balance?currency=tokens"))["balance"],
            7
        );
    }
}

// Both ID forms of the block list and ledger are in the pinned cache guide.
// Fresh data is permitted. The twin uses the virtual time of each read.
#[test]
fn fresh_block_and_history_reads_report_cache_time_after_a_write() {
    let s = Server::open(None);
    let c = s.customer(NAME);
    let cache = ("Orb-Cache-Control", "cache");
    for (count, at) in ["2026-03-01T00:00:00Z", "2026-03-01T00:00:05Z"]
        .into_iter()
        .enumerate()
    {
        s.control(json!({"op":"advance","to":at}));
        for customer in [c.as_str(), ALIAS] {
            for suffix in ["credits", "credits/ledger"] {
                let path = format!("{customer}/{suffix}?currency=USD");
                let fresh = s.call("GET", &path, Value::Null, &[], 200);
                assert_eq!(fresh.body["data"].as_array().unwrap().len(), count);
                assert!(!fresh.headers.contains_key("orb-cache-updated-at"));
                for headers in [&[cache][..], &[cache, ("Orb-Cache-Max-Age-Seconds", "0")]] {
                    let result = s.call("GET", &path, Value::Null, headers, 200);
                    let updated = result.headers["orb-cache-updated-at"]
                        .to_str()
                        .unwrap()
                        .parse::<runtime::Instant>()
                        .unwrap();
                    assert_eq!(updated, at.parse::<runtime::Instant>().unwrap());
                    assert_eq!(result.body, fresh.body);
                }
            }
        }
        if count == 0 {
            s.entry(
                ALIAS,
                json!({"entry_type":"increment","currency":"USD","amount":2}),
            );
        }
    }
}
