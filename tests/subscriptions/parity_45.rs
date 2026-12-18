//! CHANGES-01..07. All requests use synthetic local data. The precise
//! validation text, clock, concurrency outcome and worker timing are twin-only.
use super::*;
#[path = "../vcr/strict.rs"]
mod strict;

#[test]
fn coupon_duration_replay_and_archive() {
    let tape = serde_json::from_str(include_str!("../parity/45/coupon.json")).unwrap();
    let mut create = json!({"method":"POST","account":"synthetic","target":"/coupons","headers":{},
        "body":{"redemption_code":"ONCE","discount":{"discount_type":"percentage","percentage_discount":0.25},
        "duration_in_months":0,"max_redemptions":1}});
    let read =
        |target: &str| json!({"method":"GET","account":"synthetic","target":target,"headers":{}});
    let mut requests = vec![(0, create.clone()), (0, read("/coupons"))];
    create["body"]["duration_in_months"] = json!(1);
    create["headers"] = json!({"idempotency-key":"once"});
    requests.extend([(0,create.clone()),(1,create),
        (2,json!({"method":"POST","account":"synthetic","target":"/coupons/{{coupon}}/archive","headers":{}})),
        (2,read("/coupons/{{coupon}}")),(2,read("/coupons"))]);
    let replies = strict::replay("CHANGES-04-05", &tape, &requests).unwrap();
    assert_eq!(replies[2]["body"], replies[3]["body"]);
    assert_eq!(replies[3]["headers"]["idempotent-replayed"], "true");
    assert_eq!(replies[4]["body"], replies[5]["body"]);
    assert_eq!(replies[6]["body"]["data"], json!([]));
}

#[test]
fn coupon_percentage_checks_the_full_decimal() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let mut body = json!({"redemption_code":"EDGE","discount":{"discount_type":"percentage"}});
    for (value, field) in [
        (
            serde_json::from_str("1.000000000000000000001").unwrap(),
            "discount",
        ),
        (json!(-1e-21), "discount"),
        (json!("0.25"), "body.discount"),
    ] {
        body["discount"]["percentage_discount"] = value;
        invalid(call(t, "POST", "/coupons", body.clone(), 400), field);
        assert!(data(&get(t, "/coupons")).is_empty());
    }
    for (code, number) in [("EDGE", 1.0), ("ZERO", 0.0)] {
        body["redemption_code"] = json!(code);
        body["discount"]["percentage_discount"] = json!(number);
        let valid = post(t, "/coupons", body.clone());
        assert_eq!(valid["discount"], body["discount"]);
        assert_eq!(get(t, &coupon_path(&valid)), valid);
    }
}

fn public_state(t: &Twin) -> Value {
    json!({"subscriptions":get(t,"/subscriptions"),"invoices":get(t,"/invoices"),
        "drafts":get(t,"/invoices?status=draft"),"voids":get(t,"/invoices?status=void"),
        "credit_notes":get(t,"/credit_notes"),
        "balance":get(t,"/customers/external_customer_id/payer")["balance"]})
}

#[test]
fn payable_preview_filters_corrections_without_persisting() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    plan(t, &id, "B");
    let s = subscribe(t, "A");
    advance(&c, "2026-03-16T12:00:00Z");
    let before = public_state(t);
    let invoice = &before["invoices"]["data"][0];
    assert_eq!(invoice["total"], "60.00");
    assert!(data(&before["credit_notes"]).is_empty());
    let preview = |op: &str, body: Value| {
        let url = format!("{}/{op}", path(&s));
        let run = |mode| {
            let r = send(t, &url, body.clone(), &[mode, ("Dry-Run", "True")], 200);
            assert_eq!(public_state(t), before);
            r["changed_resources"].clone()
        };
        let full = run(ALL);
        let payable = run(PAYABLE);
        // No preexisting credit note can be voided in these previews.
        assert_eq!(full["voided_credit_notes"], json!([]));
        let due: Vec<_> = full["created_invoices"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|doc| doc["is_payable_now"] == true)
            .map(|doc| (&doc["total"], &doc["currency"], &doc["invoice_date"]))
            .collect();
        let actual: Vec<_> = payable["created_invoices"]
            .as_array()
            .unwrap()
            .iter()
            .map(|doc| {
                assert_eq!(doc["is_payable_now"], true);
                (&doc["total"], &doc["currency"], &doc["invoice_date"])
            })
            .collect();
        assert_eq!(actual, due);
        for key in [
            "created_credit_notes",
            "voided_credit_notes",
            "voided_invoices",
        ] {
            assert_eq!(payable[key], json!([]));
        }
        full
    };
    let credit = preview(
        "schedule_plan_change",
        json!({"external_plan_id":"B","change_option":"immediate"}),
    );
    assert_eq!(credit["created_invoices"][0]["total"], "30.97");
    assert_eq!(credit["created_invoices"][0]["is_payable_now"], true);
    assert_eq!(
        credit["created_credit_notes"][0]["invoice_id"],
        invoice["id"]
    );
    assert_eq!(credit["created_credit_notes"][0]["total"], "30.97");
    let replace = preview(
        "price_intervals",
        json!({"add_adjustments":[{"start_date":"2026-03-01",
        "adjustment":{"adjustment_type":"percentage_discount","percentage_discount":0.25,"applies_to_all":true}}]}),
    );
    assert_eq!(replace["voided_invoices"][0]["id"], invoice["id"]);
    assert_eq!(replace["created_invoices"][0]["total"], "45.00");
    let future = preview(
        "schedule_plan_change",
        json!({"external_plan_id":"B","change_option":"end_of_subscription_term"}),
    );
    assert_eq!(future["created_invoices"][0]["is_payable_now"], false);
}

#[test]
fn staged_coupon_cannot_be_substituted_after_code_reuse() {
    let c = client(None, json!({}));
    let t = &c.twin;
    basic(t);
    let original = coupon(t);
    let mut body = creation();
    body["coupon_redemption_code"] = json!("ONCE");
    let staged = send(t, "/subscriptions", body.clone(), &[STAGE, ALL], 201);
    let key = change(&staged);
    let pending = get(t, &key);
    assert_eq!(pending["status"], "pending");
    assert_eq!(staged["redeemed_coupon"]["coupon_id"], original["id"]);
    assert_eq!(
        staged["changed_resources"]["created_invoices"][0]["total"],
        "45.00"
    );

    // Twin-only. An archived ID must not resolve to the new owner of the code.
    let archived = action(t, &coupon_path(&original), "archive", Value::Null);
    let replacement = post(
        t,
        "/coupons",
        json!({
            "redemption_code":"ONCE",
            "discount":{"discount_type":"amount","amount_discount":"10"}
        }),
    );
    let before = public_state(t);
    let customer = get(t, "/customers/external_customer_id/payer");
    let transactions = format!(
        "/customers/{}/balance_transactions",
        customer["id"].as_str().unwrap()
    );
    invalid(
        call(
            t,
            "POST",
            &format!("{key}/apply"),
            json!({"mark_as_paid":true,"previously_collected_amount":"50"}),
            400,
        ),
        "coupon_id",
    );
    assert_eq!(get(t, &key), pending);
    assert_eq!(t.get(&path(&staged)).status, 404);
    assert_eq!(public_state(t), before);
    assert_eq!(get(t, "/customers/external_customer_id/payer"), customer);
    assert!(data(&get(t, &transactions)).is_empty());
    for coupon in [&archived, &replacement] {
        let url = coupon_path(coupon);
        assert_eq!(coupon["times_redeemed"], 0);
        assert_eq!(get(t, &url), *coupon);
        assert!(data(&get(t, &format!("{url}/subscriptions"))).is_empty());
    }
    action(t, &key, "cancel", Value::Null);
    let live = send(t, "/subscriptions", body, &[ALL], 201);
    assert_eq!(live["redeemed_coupon"]["coupon_id"], replacement["id"]);
    assert_eq!(
        live["changed_resources"]["created_invoices"][0]["total"],
        "50.00"
    );
    assert_eq!(get(t, &coupon_path(&replacement))["times_redeemed"], 1);
    assert_eq!(get(t, &coupon_path(&original)), archived);
}

#[test]
fn one_slot_race_and_archive_keep_distinct_redemptions() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("slot.db");
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    let item = basic(t);
    plan(t, &item, "B");
    let old = coupon(t);
    let cp = coupon_path(&old);
    let s1 = subscribe(t, "A");
    let s2 = subscribe(t, "A");
    let before = public_state(t);
    let schedule = format!("{}/schedule", path(&s1));
    let history = get(t, &schedule);
    invalid(
        call(
            t,
            "POST",
            "/subscriptions",
            json!({"external_customer_id":"payer","external_plan_id":"A","coupon_redemption_code":"BAD"}),
            400,
        ),
        "coupon_id",
    );
    assert_eq!(public_state(t), before);
    invalid(
        call(
            t,
            "POST",
            &format!("{}/schedule_plan_change", path(&s1)),
            json!({"external_plan_id":"B","change_option":"end_of_subscription_term","coupon_redemption_code":"BAD"}),
            400,
        ),
        "coupon_id",
    );
    assert_eq!(public_state(t), before);
    assert_eq!(get(t, &schedule), history);
    assert_eq!(get(t, &cp), old);
    // Twin-only contention probe. Either subscription may win.
    let gate = std::sync::Barrier::new(2);
    let redeem = |sub: &Value| {
        let url = format!("{}/redeem_coupon", path(sub));
        let body = json!({"coupon_id":old["id"],"change_option":"immediate"});
        gate.wait();
        t.call(
            &url,
            Options {
                method: "POST",
                body: Some(body),
                ..Default::default()
            },
        )
    };
    let (a, b) = std::thread::scope(|scope| {
        let first = scope.spawn(|| redeem(&s1));
        let second = redeem(&s2);
        (first.join().unwrap(), second)
    });
    let (winner, loser, success, error) = if a.status == 200 {
        (&s1, &s2, a, b)
    } else {
        (&s2, &s1, b, a)
    };
    assert_eq!(success.status, 200, "{}", success.body);
    assert_eq!(success.body["id"], winner["id"]);
    assert_eq!(error.status, 400);
    invalid(error.body, "coupon_id");
    assert_eq!(
        get(t, &path(winner))["redeemed_coupon"]["coupon_id"],
        old["id"]
    );
    assert_eq!(get(t, &path(loser)), *loser);
    assert_eq!(get(t, &cp)["times_redeemed"], 1);
    drop(c);
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    let request = json!({"coupon_id":old["id"],"change_option":"immediate"});
    let route = format!("{}/redeem_coupon", path(loser));
    let settled = public_state(t);
    invalid(call(t, "POST", &route, request, 400), "coupon_id");
    assert_eq!(public_state(t), settled);
    let archived = action(t, &cp, "archive", Value::Null);
    assert!(archived["archived_at"].is_string());
    assert_eq!(get(t, &cp), archived);
    assert!(data(&get(t, "/coupons")).is_empty());
    let new = coupon(t);
    assert_ne!(new["id"], old["id"]);
    let denied = json!({"coupon_id":old["id"],"change_option":"immediate"});
    invalid(call(t, "POST", &route, denied, 400), "coupon_id");
    assert_eq!(get(t, &path(loser)), *loser);
    assert_eq!(get(t, &coupon_path(&new))["times_redeemed"], 0);
    action(
        t,
        &path(loser),
        "redeem_coupon",
        json!({"coupon_id":new["id"],"change_option":"immediate"}),
    );
    for (cp, sub) in [(&old, winner), (&new, loser)] {
        let list = get(t, &format!("{}/subscriptions", coupon_path(cp)));
        assert_eq!(data(&list).len(), 1);
        assert_eq!(list["data"][0]["id"], sub["id"]);
        assert_eq!(list["data"][0]["redeemed_coupon"]["coupon_id"], cp["id"]);
        assert_eq!(get(t, &coupon_path(cp))["times_redeemed"], 1);
    }
}

#[test]
fn migration_filters_pending_creations_and_scheduled_arrivals() {
    let c = client(None, json!({"clock":"2026-04-15T17:00:00Z"}));
    let t = &c.twin;
    let owner = customer(t, "payer", "America/Los_Angeles");
    let id = item(t);
    let a = plan(t, &id, "A");
    plan(t, &id, "B");
    let active = subscribe(t, "A");
    let future = post(
        t,
        "/subscriptions",
        json!({"customer_id":owner["id"],"plan_id":a["id"],"start_date":"2026-04-25T07:00:00Z"}),
    );
    let pending = send(
        t,
        "/subscriptions",
        json!({"customer_id":owner["id"],"plan_id":a["id"]}),
        &[STAGE, ALL],
        201,
    );
    let arrival = subscribe(t, "B");
    action(
        t,
        &path(&arrival),
        "schedule_plan_change",
        json!({"plan_id":a["id"],"change_option":"requested_date","change_date":"2026-04-26"}),
    );
    let schedule = format!("{}/schedule", path(&arrival));
    let prior = get(t, &schedule);
    assert_eq!(data(&prior).len(), 2);
    let base = format!("/plans/{}", a["id"].as_str().unwrap());
    let mut rate = unit(&id, "New");
    rate["unit_config"]["unit_amount"] = json!("73.19");
    post(
        t,
        &format!("{base}/versions"),
        json!({"version":2,
        "replace_prices":[{"replaces_price_id":a["prices"][0]["id"],"price":rate}]}),
    );
    assert_eq!(get(t, &base)["version"], 1);
    assert_eq!(
        action(t, &base, "set_default_version", json!({"version":2}))["version"],
        2
    );
    assert_eq!(get(t, &base)["version"], 2);
    assert_eq!(get(t, &schedule), prior);
    for s in [&active, &future] {
        assert_eq!(get(t, &path(s))["plan"]["version"], 1);
    }
    let body = json!({"plan_id":a["id"],"target_plan_version_number":2,"effective_time":"requested_date","effective_date":"2026-05-01"});
    let mut bad = body.clone();
    bad["included_subscription_ids"] = json!([active["id"]]);
    bad["excluded_subscription_ids"] = json!([future["id"]]);
    invalid(
        call(t, "POST", "/migrations", bad, 400),
        "included_subscription_ids",
    );
    assert!(data(&get(t, "/migrations")).is_empty());
    let cut = "2026-05-01T07:00:00Z";
    let schedule_job = |b: Value, sub: &Value, at: &str| {
        let job = post(t, "/migrations", b);
        let m = migration_path(&job);
        let list = format!("{m}/subscriptions");
        assert!(data(&get(t, &list)).is_empty());
        assert_eq!(get(t, &format!("{base}{m}")), job);
        advance(&c, at);
        let info = get(t, &m);
        assert_eq!(info["status"], "completed");
        assert_eq!(get(t, &format!("{base}{m}")), info);
        assert_eq!(get(t, "/migrations"), get(t, &format!("{base}/migrations")));
        let result = get(t, &list);
        assert_eq!(data(&result).len(), 1);
        let row = &result["data"][0];
        assert_eq!(row["subscription_id"], sub["id"]);
        assert_eq!(row["status"], "scheduled");
        assert_eq!(row["effective_date"], cut);
        assert!(row["failure_reason"].is_null());
        assert_eq!(get(t, &path(sub))["plan"]["version"], 1);
        list
    };
    let default_rows = schedule_job(body.clone(), &active, "2026-04-15T17:05:00Z");
    let mut filter = body;
    filter["statuses"] = json!(["upcoming"]);
    let upcoming_rows = schedule_job(filter, &future, "2026-04-15T17:10:00Z");
    assert_eq!(t.get(&path(&pending)).status, 404);
    assert_eq!(get(t, &change(&pending))["status"], "pending");
    assert_eq!(get(t, &schedule), prior);
    advance(&c, "2026-05-01T06:59:59Z");
    for s in [&active, &future, &arrival] {
        let live = get(t, &path(s));
        assert_eq!(live["plan"]["id"], a["id"]);
        assert_eq!(live["plan"]["version"], 1);
    }
    advance(&c, cut);
    for (sub, rows) in [(&active, default_rows), (&future, upcoming_rows)] {
        assert_eq!(get(t, &rows)["data"][0]["status"], "completed");
        let s = get(t, &path(sub));
        assert_eq!(s["plan"]["version"], 2);
        assert_eq!(s["price_intervals"][1]["start_date"], cut);
        assert_eq!(
            s["price_intervals"][1]["price"]["unit_config"]["unit_amount"],
            "73.19"
        );
    }
    assert_eq!(get(t, &path(&arrival))["plan"]["version"], 1);
    advance(&c, "2026-05-01T07:00:01Z");
    for (sub, fee) in [(&active, "73.19"), (&future, "73.19"), (&arrival, "60.00")] {
        let docs = get(
            t,
            &format!("/invoices?subscription_id={}", sub["id"].as_str().unwrap()),
        );
        let mut renewals = data(&docs).iter().filter(|d| d["invoice_date"] == cut);
        assert_eq!(renewals.next().unwrap()["total"], fee);
        assert!(renewals.next().is_none());
    }
}

#[test]
fn immediate_migration_splits_usage_and_fixed_fee_in_customer_time() {
    let c = client(None, json!({"clock":"2026-03-01T08:00:00Z"}));
    let t = &c.twin;
    customer(t, "payer", "America/Los_Angeles");
    let id = item(t);
    let a = plan(t, &id, "A");
    let sub = subscribe(t, "A");
    post(
        t,
        &format!("/plans/{}/versions", a["id"].as_str().unwrap()),
        json!({"version":2,
        "add_prices":[{"price":unit(&id,"Added")},{"price":usage(&id)}]}),
    );
    let now = "2026-03-08T19:37:00Z";
    advance(&c, now);
    let m = migration_path(&post(
        t,
        "/migrations",
        json!({"plan_id":a["id"],"target_plan_version_number":2,
        "effective_time":"immediately","skip_grace_period":true}),
    ));
    drain(&c);
    assert_eq!(get(t, &m)["status"], "completed");
    let result = get(t, &format!("{m}/subscriptions"));
    assert_eq!(result["data"][0]["effective_date"], now);
    let s = get(t, &path(&sub));
    let intervals = s["price_intervals"].as_array().unwrap();
    let start = |name: &str| {
        &intervals
            .iter()
            .find(|p| p["price"]["name"] == name)
            .unwrap()["start_date"]
    };
    // Spring forward occurs after local midnight. At the request time
    // Los Angeles is already UTC-7 but midnight was still UTC-8.
    assert_eq!(start("Added"), "2026-03-08T08:00:00Z");
    assert_eq!(start("Calls"), now);
}
