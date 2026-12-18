//! Public /v1 probes against the compiled service. Only setup, the clock and
//! inspection use the private control socket. Readbacks use a read-only key.
use super::{Instant, KEY, Options, Reply, control::Client, customer, problem};
use serde_json::{Value, json};

const READER: &str = "twin-http-reader";
const START: &str = "2026-03-01T00:00:00Z";
const END: &str = "2026-03-01T01:00:00Z";

fn launch(throttle: bool) -> Client {
    let c = Client::launch(
        None,
        json!({"run":"http-policy","account":"synthetic","mode":"test"}),
    );
    c.ok(json!({"op":"initialize","revision":"synthetic-1","settings":{
        "flags":{"throttle":throttle},"keys":[KEY,READER],
        "permissions":{(READER):{"resources":{"customers":"read","events":"read","subscriptions":"read"}}}
    }}));
    c
}

fn read(c: &Client, path: &str, headers: &[(&str, &str)]) -> Reply {
    c.twin.call(
        path,
        Options {
            key: Some(READER),
            headers,
            ..Default::default()
        },
    )
}

fn get(c: &Client, path: &str) -> Value {
    let r = read(c, path, &[]);
    assert_eq!(r.status, 200, "{path} {r:?}");
    r.body
}

fn post(c: &Client, path: &str, body: Value, headers: &[(&str, &str)]) -> Reply {
    c.twin.call(
        path,
        Options {
            method: "POST",
            body: Some(body),
            headers,
            ..Default::default()
        },
    )
}

fn create(c: &Client, path: &str, body: Value) -> Value {
    let r = post(c, path, body, &[]);
    assert_eq!(r.status, 201, "{path} {r:?}");
    r.body
}

#[test]
fn validation_cassette_keeps_the_customer_list_empty() {
    // Error wording, item format and key echo on failures are synthetic.
    let tape = serde_json::from_str(include_str!("../parity/34/customer-validation.json")).unwrap();
    let get = |target| json!({"method":"GET","target":target,"account":"synthetic","headers":{}});
    let post = |body| {
        json!({"method":"POST","target":"/customers","account":"synthetic",
        "headers":{"idempotency-key":"validation"},"body":body})
    };
    let requests = [
        (0, get("/ping")),
        (0, post(json!({"name":"A"}))),
        (0, get("/customers")),
        (
            0,
            post(json!({"name":"A","email":"a@example.invalid","undeclared":true})),
        ),
        (0, get("/customers")),
    ];
    let rows = super::strict::replay("HTTP-02", &tape, &requests).unwrap();
    for pair in rows[1..].chunks_exact(2) {
        assert_eq!(pair[0]["status"], 400);
        assert!(pair[0]["body"]["validation_errors"].is_array());
        assert_eq!(pair[1]["body"]["data"], json!([]));
    }
}

#[test]
fn ping_permissions_and_ignored_replay_key() {
    let c = launch(false);
    let before = c.inspect();
    assert_eq!(get(&c, "/ping")["response"], "pong");
    for headers in [
        &[][..],
        &[("Authorization", "Bearer")],
        &[("Authorization", "Basic bogus")],
        &[("Authorization", "Bearer invalid")],
    ] {
        problem(
            &c.twin.call(
                "/ping",
                Options {
                    key: None,
                    headers,
                    ..Default::default()
                },
            ),
            401,
            "authentication-error",
        );
    }
    problem(&read(&c, "/missing-route", &[]), 404, "url-not-found");
    problem(
        &read(&c, "/customers/missing", &[]),
        404,
        "resource-not-found",
    );
    assert_eq!(before, c.inspect());

    let key = [("Idempotency-Key", "only-once")];
    let created = post(&c, "/customers", customer(), &key);
    assert_eq!(created.status, 201);
    let committed = c.inspect();
    for (body, headers) in [(customer(), &key[..]), (json!({"name":"A"}), &[][..])] {
        let denied = c.twin.call(
            "/customers",
            Options {
                key: Some(READER),
                method: "POST",
                body: Some(body),
                headers,
            },
        );
        problem(&denied, 403, "");
        assert!(!denied.headers.contains_key("idempotent-replayed"));
        let page = read(&c, "/customers", &key);
        assert_eq!(page.status, 200);
        assert_eq!(page.body["data"], json!([created.body]));
        assert!(!page.headers.contains_key("idempotent-replayed"));
        assert!(!page.headers.contains_key("idempotency-key"));
        assert_eq!(committed, c.inspect());
    }
    c.ok(json!({"op":"revoke","key":KEY}));
    problem(&c.twin.get("/ping"), 401, "authentication-error");
    assert_eq!(get(&c, "/customers")["data"], json!([created.body]));
}

#[test]
fn customer_page_limits_and_resume_after_an_insert() {
    let c = launch(false);
    let mut rows: Vec<_> = (0..21)
        .map(|_| create(&c, "/customers", customer()))
        .collect();
    // The local clock ties all 21 rows. Descending ID is the twin tie-breaker.
    rows.sort_by(|a, b| b["id"].as_str().unwrap().cmp(a["id"].as_str().unwrap()));
    let first = get(&c, "/customers");
    assert_eq!(first["data"], json!(rows[..20]));
    assert_eq!(first["pagination_metadata"]["has_more"], true);
    let cursor = first["pagination_metadata"]["next_cursor"]
        .as_str()
        .unwrap();
    let next = format!("/customers?cursor={cursor}");
    let end = json!({"has_more":false,"next_cursor":null});
    let last = json!({"data":rows[20..],"pagination_metadata":end});
    assert_eq!(get(&c, &next), last);

    c.ok(json!({"op":"advance","to":END}));
    let newest = create(&c, "/customers", customer());
    let one = get(&c, "/customers?limit=1");
    assert_eq!(one["data"], json!([newest]));
    assert_eq!(one["pagination_metadata"]["has_more"], true);
    assert!(one["pagination_metadata"]["next_cursor"].is_string());
    for limit in [0, 101] {
        problem(
            &read(&c, &format!("/customers?limit={limit}"), &[]),
            400,
            "request-validation-errors",
        );
    }
    // Rejected limits and the concurrent insertion leave the old cursor usable.
    assert_eq!(get(&c, &next), last);
    rows.insert(0, newest);
    assert_eq!(
        get(&c, "/customers?limit=100"),
        json!({"data":rows,"pagination_metadata":end})
    );
}

#[test]
fn balance_preview_rejection_commit_and_retry() {
    let c = launch(false);
    let row = create(
        &c,
        "/customers",
        json!({"name":"A","email":"a@example.invalid","currency":"USD"}),
    );
    let path = format!("/customers/{}", row["id"].as_str().unwrap());
    let txs = format!("{path}/balance_transactions");
    let snapshot = || (get(&c, &path), get(&c, &txs), c.inspect());
    let before = snapshot();
    assert_eq!(before.0["balance"], "0.00");
    assert_eq!(before.0["currency"], "USD");
    assert_eq!(before.1["data"], json!([]));
    let adjust = |headers: &[(&str, &str)]| {
        post(
            &c,
            &txs,
            json!({"type":"increment","amount":"3.00"}),
            headers,
        )
    };
    let check = |r: &Reply| {
        assert_eq!(r.status, 200, "{r:?}");
        assert_eq!(r.body["type"], "increment");
        assert_eq!(r.body["amount"], "3.00");
        assert_eq!(r.body["starting_balance"], "0.00");
        assert_eq!(r.body["ending_balance"], "3.00");
    };
    let dry = ("Dry-Run", "True");
    let key = ("Idempotency-Key", "cash");
    let preview = adjust(&[dry]);
    check(&preview);
    assert_eq!(preview.headers["orb-dry-run"], "true");
    assert_eq!(snapshot(), before);
    problem(&adjust(&[dry, key]), 400, "request-validation-errors");
    assert_eq!(snapshot(), before);
    let committed = adjust(&[key]);
    check(&committed);
    assert!(!committed.headers.contains_key("orb-dry-run"));
    assert!(!committed.headers.contains_key("idempotent-replayed"));
    assert_eq!(committed.headers["idempotency-key"], "cash");
    let after = snapshot();
    assert_eq!(after.0["balance"], "3.00");
    assert_eq!(after.0["currency"], "USD");
    assert_eq!(after.1["data"], json!([committed.body]));
    let retry = adjust(&[key]);
    assert_eq!(retry.status, 200);
    assert_eq!(retry.headers["idempotent-replayed"], "true");
    assert_eq!(retry.body, committed.body);
    assert_eq!(snapshot(), after);
}

fn search(c: &Client) -> Reply {
    c.twin.call(
        "/events/search",
        Options {
            key: Some(READER),
            method: "POST",
            body: Some(json!({"event_ids":["e1"]})),
            headers: &[],
        },
    )
}

#[test]
fn unsupported_previews_change_usage_and_customer_costs() {
    let c = launch(false);
    let row = create(&c, "/customers", customer());
    let id = row["id"].as_str().unwrap();
    let item = create(&c, "/items", json!({"name":"Calls"}));
    let metric = create(
        &c,
        "/metrics",
        json!({
            "name":"calls","item_id":item["id"],"description":null,
            "sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"
        }),
    );
    let plan = create(
        &c,
        "/plans",
        json!({
            "name":"Metered","currency":"USD","prices":[{"price":{
                "name":"calls","item_id":item["id"],"billable_metric_id":metric["id"],
                "model_type":"unit","unit_config":{"unit_amount":"2.50"},"cadence":"monthly"
            }}]
        }),
    );
    let sub = create(
        &c,
        "/subscriptions",
        json!({"customer_id":id,"plan_id":plan["id"]}),
    );
    assert_eq!(get(&c, &format!("/customers/{id}"))["currency"], "USD");
    // Search excludes the right edge. All reads and corrections share the
    // same open billing period and fixed, nonempty interval.
    c.ok(json!({"op":"advance","to":END}));
    let interval = format!("timeframe_start={START}&timeframe_end={END}");
    let usage = format!(
        "/subscriptions/{}/usage?{interval}",
        sub["id"].as_str().unwrap()
    );
    let costs = format!("/customers/{id}/costs?{interval}");
    let verify = |units: u64, total: &str| {
        let found = search(&c);
        assert_eq!(found.status, 200);
        if units == 4 {
            assert_eq!(
                found.body["data"],
                json!([{
                    "id":"e1","customer_id":id,"external_customer_id":null,"event_name":"calls",
                    "timestamp":START,"properties":{"units":4},"deprecated":false
                }])
            );
        } else {
            // EventSearchCriteria only supports unamended IDs. Returning
            // an empty array for this request is a twin-specific choice.
            assert_eq!(found.body["data"], json!([]));
        }
        let metered = get(&c, &usage);
        assert_eq!(metered["data"][0]["billable_metric"]["id"], metric["id"]);
        assert_eq!(metered["data"][0]["usage"][0]["quantity"], units);
        let fresh = get(&c, &costs);
        assert_eq!(fresh["data"].as_array().unwrap().len(), 1);
        assert_eq!(fresh["data"][0]["timeframe_start"], START);
        assert_eq!(fresh["data"][0]["timeframe_end"], END);
        assert_eq!(fresh["data"][0]["total"], total);
        assert_eq!(fresh["data"][0]["per_price_costs"][0]["quantity"], units);
        let cache = ("Orb-Cache-Control", "cache");
        for headers in [&[cache][..], &[cache, ("Orb-Cache-Max-Age-Seconds", "60")]] {
            let cached = read(&c, &costs, headers);
            assert_eq!(cached.status, 200);
            let at = cached.headers["orb-cache-updated-at"]
                .to_str()
                .unwrap()
                .parse::<Instant>()
                .unwrap();
            // This local fixture refreshes immediately. Hosted delay is unknown.
            assert_eq!(at, END.parse::<Instant>().unwrap());
            assert_eq!(cached.body, fresh);
        }
    };

    let dry = ("Dry-Run", "True");
    let mut event = json!({"customer_id":id,"event_name":"calls","timestamp":START,
        "idempotency_key":"e1","properties":{"units":4}});
    // Exercise the documented unsupported endpoint without a request key.
    let batch = json!({"events":[event]});
    let first = post(&c, "/ingest", batch.clone(), &[dry]);
    assert_eq!(first.status, 200, "{first:?}");
    assert_eq!(first.body["validation_failed"], json!([]));
    assert!(!first.headers.contains_key("orb-dry-run"));
    assert!(!first.headers.contains_key("idempotent-replayed"));
    verify(4, "10.00");

    // The twin ignores Dry-Run here even with a request key. Hosted precedence
    // is unresolved. The event key must still prevent a second usage charge.
    for (key, replay) in [("batch", false), ("batch", true), ("other", false)] {
        let reply = post(
            &c,
            "/ingest",
            batch.clone(),
            &[dry, ("Idempotency-Key", key)],
        );
        assert_eq!(reply.status, 200, "{reply:?}");
        assert_eq!(reply.body["validation_failed"], json!([]));
        assert!(!reply.headers.contains_key("orb-dry-run"));
        assert_eq!(reply.headers["idempotency-key"], key);
        assert_eq!(
            reply
                .headers
                .get("idempotent-replayed")
                .map(|v| v.to_str().unwrap()),
            replay.then_some("true")
        );
        verify(4, "10.00");
    }

    let put = |path, body| {
        let reply = c.twin.call(
            path,
            Options {
                method: "PUT",
                body,
                headers: &[dry],
                ..Default::default()
            },
        );
        assert_eq!(reply.status, 200, "{reply:?}");
        assert!(!reply.headers.contains_key("orb-dry-run"));
        reply.body
    };
    event.as_object_mut().unwrap().remove("idempotency_key");
    event["properties"]["units"] = json!(7);
    assert_eq!(put("/events/e1", Some(event)), json!({"amended":"e1"}));
    verify(7, "17.50");
    assert_eq!(
        put("/events/e1/deprecate", None),
        json!({"deprecated":"e1"})
    );
    verify(0, "0.00");
}

#[test]
fn test_mode_buckets_are_independent_and_recover_on_the_next_second() {
    let c = launch(true);
    let mut rows = vec![];
    for i in 0..5 {
        let row = create(
            &c,
            "/customers",
            json!({"name":format!("A{i}"),"email":"a@example.invalid"}),
        );
        rows.push(row);
    }
    let retry = || {
        post(
            &c,
            "/customers",
            customer(),
            &[("Idempotency-Key", "backoff")],
        )
    };
    problem(&retry(), 429, "too-many-requests");
    let first = rows[0]["id"].as_str().unwrap();
    let costs = format!("/customers/{first}/costs");
    let credits = format!("/customers/{first}/credits");
    for path in [&costs, &credits] {
        for _ in 0..5 {
            get(&c, path);
        }
        problem(&read(&c, path, &[]), 429, "too-many-requests");
    }
    // One ordinary list, 48 pings and one POST search consume 50 reads.
    let page = get(&c, "/customers");
    let listed = page["data"].as_array().unwrap();
    assert_eq!(listed.len(), rows.len());
    assert!(rows.iter().all(|row| listed.contains(row)));
    for _ in 0..48 {
        get(&c, "/ping");
    }
    assert_eq!(search(&c).status, 200);
    problem(&c.twin.get("/ping"), 429, "too-many-requests");
    problem(&search(&c), 429, "too-many-requests");
    c.ok(json!({"op":"advance","to":"2026-03-01T00:00:00.999999999Z"}));
    problem(&retry(), 429, "too-many-requests");
    c.ok(json!({"op":"advance","to":"2026-03-01T00:00:01Z"}));
    let added = retry();
    assert_eq!(added.status, 201);
    assert!(!added.headers.contains_key("idempotent-replayed"));
    let page = get(&c, "/customers");
    assert_eq!(page["data"].as_array().unwrap().len(), 6);
    assert_eq!(page["data"][0], added.body);
    for path in [&costs, &credits] {
        get(&c, path);
    }
    assert_eq!(search(&c).status, 200);
}
