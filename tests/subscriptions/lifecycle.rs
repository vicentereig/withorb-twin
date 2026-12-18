use super::*;

const STAGE: (&str, &str) = ("Create-Pending-Subscription-Change", "true");
const ALL: (&str, &str) = ("Include-Changed-Resources", "true");
const PAYABLE: (&str, &str) = ("Include-Changed-Resources", "payable_invoices");

fn send(t: &Twin, p: &str, b: Value, h: &[(&str, &str)], code: u16) -> Value {
    let r = t.call(
        p,
        Options {
            method: "POST",
            body: Some(b),
            headers: h,
            ..Default::default()
        },
    );
    assert_eq!(r.status, code, "{p} {}", r.body);
    if code < 300
        && h.iter()
            .any(|(k, v)| *k == "Dry-Run" && v.eq_ignore_ascii_case("true"))
    {
        assert_eq!(r.headers["orb-dry-run"], "true")
    }
    r.body
}
fn invalid(body: Value, field: &str) {
    assert_eq!(
        body,
        json!({"status":400,"title":"Invalid request","detail":"Invalid request",
        "type":"https://docs.withorb.com/reference/error-responses#400-request-validation-errors",
        "validation_errors":[format!("Invalid or missing {field}")]})
    );
}

fn change(row: &Value) -> String {
    format!(
        "/subscription_changes/{}",
        row["pending_subscription_change"]["id"].as_str().unwrap()
    )
}
fn creation() -> Value {
    json!({"external_customer_id":"payer","external_plan_id":"A"})
}
fn checkout(t: &Twin) -> Value {
    let c = customer(t, "payer", "UTC");
    let mut fee = unit(&item(t), "Fixed");
    fee["unit_config"]["unit_amount"] = json!("40");
    post(
        t,
        "/plans",
        json!({"name":"A","external_plan_id":"A","currency":"USD","prices":[{"price":fee}]}),
    );
    c
}
fn invoices(db: &Path) -> Vec<Value> {
    snapshot(db)
        .resources
        .into_iter()
        .filter(|(k, _)| k.starts_with("customer.invoice."))
        .map(|(_, v)| v)
        .collect()
}

#[test]
fn preview_stage_restart_settle_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("checkout.db");
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    let owner = checkout(t);
    let account = format!("/customers/{}", owner["id"].as_str().unwrap());
    let body =
        json!({"customer_id":owner["id"], "plan_id":get(t,"/plans/external_plan_id/A")["id"]});
    let sequence = json!(snapshot(&db))["sequence"].clone();
    invalid(
        send(
            t,
            "/subscriptions",
            body.clone(),
            &[("Dry-Run", "True"), ("Idempotency-Key", "preview")],
            400,
        ),
        "Dry-Run with Idempotency-Key",
    );
    let preview = send(
        t,
        "/subscriptions",
        body.clone(),
        &[ALL, ("Dry-Run", "True")],
        201,
    );
    let inv = &preview["changed_resources"]["created_invoices"][0];
    assert_eq!(inv["total"], "40.00");
    assert_eq!(inv["is_payable_now"], true);
    assert_eq!(inv["line_items"][0]["amount"], "40.00");
    assert!(data(&get(t, "/subscriptions")).is_empty());
    assert_eq!(t.get(&path(&preview)).status, 404);
    assert!(get(t, &account)["currency"].is_null());
    assert_eq!(json!(snapshot(&db))["sequence"], sequence);
    assert!(data(&get(t, "/invoices")).is_empty());
    assert_eq!(get(t, &account)["balance"], "0.00");
    let stage = send(t, "/subscriptions", body, &[STAGE, PAYABLE], 201);
    let staged_invoice = &stage["changed_resources"]["created_invoices"][0];
    assert_ne!(inv["id"], staged_invoice["id"]);
    assert_ne!(
        inv["line_items"][0]["id"],
        staged_invoice["line_items"][0]["id"]
    );
    let p = change(&stage);
    assert_eq!(
        stage["changed_resources"]["created_invoices"][0]["total"],
        "40.00"
    );
    assert!(data(&get(t, "/subscriptions")).is_empty());
    assert_eq!(t.get(&path(&stage)).status, 404);
    assert!(invoices(&db).is_empty());
    assert!(get(t, &account)["currency"].is_null());
    let listed = get(
        t,
        "/subscription_changes?external_customer_id=payer&status=pending",
    );
    assert_eq!(data(&listed).len(), 1);
    assert!(listed["data"][0]["subscription_id"].is_null());
    drop(c);
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    let detail = get(t, &p);
    assert_eq!(detail["subscription"], stage);
    assert_eq!(detail["expiration_time"], "2026-03-02T00:00:00Z");
    assert_eq!(listed["data"][0]["id"], detail["id"]);
    assert_eq!(
        listed["data"][0]["expiration_time"],
        detail["expiration_time"]
    );
    assert_eq!(detail["status"], "pending");
    for (amount, field) in [("-5", "amount"), ("40.001", "payment")] {
        invalid(
            send(
                t,
                &format!("{p}/apply"),
                json!({"previously_collected_amount":amount}),
                &[("Idempotency-Key", "settle")],
                400,
            ),
            field,
        );
        assert_eq!(get(t, &p), detail);
        assert!(data(&get(t, "/subscriptions")).is_empty());
        assert!(data(&get(t, "/invoices")).is_empty());
        assert!(data(&get(t, &format!("{account}/balance_transactions"))).is_empty());
        assert_eq!(get(t, &account)["balance"], "0.00");
    }
    let body = json!({"mark_as_paid":true,"previously_collected_amount":"45"});
    let dry = send(
        t,
        &format!("{p}/apply"),
        body.clone(),
        &[("Dry-Run", "true")],
        200,
    );
    let projected = &dry["subscription"]["changed_resources"]["created_invoices"][0];
    assert_eq!(dry["subscription"]["customer"]["balance"], "5.00");
    assert_ne!(projected["id"], staged_invoice["id"]);
    assert_eq!(projected["status"], "paid");
    assert!(invoices(&db).is_empty());
    assert_eq!(get(t, &account)["balance"], "0.00");
    let paid = send(
        t,
        &format!("{p}/apply"),
        body.clone(),
        &[("Idempotency-Key", "settle")],
        200,
    );
    assert_eq!(paid["status"], "applied");
    assert_eq!(paid["subscription"]["customer"], get(t, &account));
    assert_eq!(paid["subscription"]["customer"]["balance"], "5.00");
    let posted = &paid["subscription"]["changed_resources"]["created_invoices"][0];
    assert_eq!(posted["status"], "paid");
    for transient in [inv, staged_invoice, projected] {
        assert_ne!(posted["id"], transient["id"]);
        assert_ne!(posted["invoice_number"], transient["invoice_number"]);
        assert_ne!(
            posted["line_items"][0]["id"],
            transient["line_items"][0]["id"]
        );
    }
    assert_eq!(get(t, &p), paid);
    drop(c);
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    let retry = t.call(
        &format!("{p}/apply"),
        Options {
            method: "POST",
            body: Some(body.clone()),
            headers: &[("Idempotency-Key", "settle")],
            ..Default::default()
        },
    );
    assert_eq!(retry.status, 200);
    assert_eq!(retry.headers["idempotent-replayed"], "true");
    assert_eq!(retry.body, paid);
    invalid(
        send(
            t,
            &format!("{p}/apply"),
            body,
            &[("Idempotency-Key", "fresh")],
            400,
        ),
        "status",
    );
    assert_eq!(get(t, &p), paid);
    let applied = get(
        t,
        "/subscription_changes?external_customer_id=payer&status=applied",
    );
    assert_eq!(data(&applied).len(), 1);
    assert_eq!(applied["data"][0]["id"], paid["id"]);
    assert_eq!(applied["data"][0]["subscription_id"], stage["id"]);
    assert_eq!(data(&get(t, "/subscriptions")).len(), 1);
    assert_eq!(get(t, &account)["balance"], "5.00");
    assert_eq!(
        get(t, &path(&stage))["customer"],
        paid["subscription"]["customer"]
    );
    let tx = get(t, &format!("{account}/balance_transactions"));
    assert_eq!(data(&tx).len(), 1);
    assert_eq!(tx["data"][0]["type"], "increment");
    assert_eq!(tx["data"][0]["amount"], "5.00");
    assert_eq!(tx["data"][0]["ending_balance"], "5.00");
    let public = get(t, "/invoices");
    assert_eq!(data(&public).len(), 1);
    assert_eq!(public["data"][0]["id"], posted["id"]);
    assert_eq!(public["data"][0]["status"], "paid");
    assert_eq!(public["data"][0]["amount_due"], "0.00");
    assert_eq!(public["data"][0]["currency"], "USD");
    let docs = invoices(&db);
    assert_eq!(docs.len(), 1);
    assert_eq!(docs[0], *posted);
    assert_eq!(docs[0]["status"], "paid");
    assert_eq!(docs[0]["total"], "40.00");
    assert!(get(t, &path(&stage))["pending_subscription_change"].is_null());
}

#[test]
fn dry_run_collection_keeps_transaction_and_invoice_ids_together() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("collection.db");
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    let owner = checkout(t);
    let account = format!("/customers/{}", owner["id"].as_str().unwrap());
    let transactions = format!("{account}/balance_transactions");
    let p = change(&send(t, "/subscriptions", creation(), &[STAGE], 201));
    let pending = get(t, &p);
    let payment = json!({"previously_collected_amount":"45"});
    let dry = send(
        t,
        &format!("{p}/apply"),
        payment.clone(),
        &[PAYABLE, ("Dry-Run", "true")],
        200,
    );
    assert_eq!(get(t, &p), pending);
    assert!(data(&get(t, &transactions)).is_empty());
    assert!(invoices(&db).is_empty());
    assert_eq!(get(t, &account)["balance"], "0.00");
    let paid = action(t, &p, "apply", payment);
    let preview = &dry["subscription"]["changed_resources"]["created_invoices"][0];
    let posted = &paid["subscription"]["changed_resources"]["created_invoices"][0];
    for invoice in [preview, posted] {
        let tx = &invoice["customer_balance_transactions"][0];
        assert_eq!(tx["invoice"]["id"], invoice["id"]);
        assert_eq!(tx["action"], "applied_to_invoice");
        assert_eq!(tx["amount"], "40.00");
        assert_eq!(tx["ending_balance"], "5.00");
    }
    assert_ne!(preview["id"], posted["id"]);
    let projected_tx = &preview["customer_balance_transactions"][0];
    let posted_tx = &posted["customer_balance_transactions"][0];
    assert_ne!(projected_tx["id"], posted_tx["id"]);
    let ledger = get(t, &transactions);
    assert_eq!(data(&ledger).len(), 2);
    assert!(data(&ledger).contains(posted_tx));
    assert!(!data(&ledger).contains(projected_tx));
    assert_eq!(invoices(&db), std::slice::from_ref(posted));
    assert_eq!(get(t, &account)["balance"], "5.00");
}

#[test]
fn preview_credit_keeps_the_invoice_reference_only() {
    let c = client(None, json!({}));
    let t = &c.twin;
    basic(t);
    let s = send(t, "/subscriptions", creation(), &[ALL], 201);
    let invoice = &s["changed_resources"]["created_invoices"][0];
    advance(&c, "2026-03-15T12:00:00Z");
    let url = format!("{}/cancel", path(&s));
    let body = json!({"cancel_option":"immediate"});
    let preview = send(t, &url, body.clone(), &[("Dry-Run", "True"), ALL], 200);
    let committed = send(t, &url, body, &[ALL], 200);
    let dry = &preview["changed_resources"]["created_credit_notes"][0];
    let note = &committed["changed_resources"]["created_credit_notes"][0];
    assert_eq!(dry["invoice_id"], invoice["id"]);
    assert_eq!(note["invoice_id"], invoice["id"]);
    assert_eq!(dry["total"], note["total"]);
    assert_ne!(dry["id"], note["id"]);
    assert_eq!(dry["credit_note_number"], dry["id"]);
}

fn discounted_creation(t: &Twin, discount: &str) -> Value {
    post(
        t,
        "/coupons",
        json!({"redemption_code":"FLAT","duration_in_months":1,
            "discount":{"discount_type":"amount","amount_discount":discount}}),
    );
    let mut body = creation();
    body["coupon_redemption_code"] = json!("FLAT");
    body
}

fn paid_discounted_fee(t: &Twin) -> Value {
    let staged = send(
        t,
        "/subscriptions",
        discounted_creation(t, "55"),
        &[STAGE],
        201,
    );
    let applied = action(
        t,
        &change(&staged),
        "apply",
        json!({"mark_as_paid":true,"previously_collected_amount":"5.00"}),
    );
    let sub = &applied["subscription"];
    let inv = &sub["changed_resources"]["created_invoices"][0];
    assert_eq!(inv["status"], "paid");
    assert_eq!(inv["total"], "5.00");
    assert_eq!(
        get(t, "/customers/external_customer_id/payer")["balance"],
        "0.00"
    );
    sub.clone()
}

#[test]
fn discounted_switch_credits_only_unused_net_service() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("switch.db");
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    let item = basic(t);
    plan(t, &item, "B");
    let s = paid_discounted_fee(t);
    let inv = &s["changed_resources"]["created_invoices"][0];
    advance(&c, "2026-03-15T12:00:00Z");
    let url = format!("{}/schedule_plan_change", path(&s));
    let body = json!({"change_option":"immediate","external_plan_id":"B"});
    let dry = send(t, &url, body.clone(), &[ALL, ("Dry-Run", "true")], 200);
    let stage = send(t, &url, body, &[STAGE, ALL], 200);
    assert_eq!(invoices(&db), std::slice::from_ref(inv));
    assert!(
        !snapshot(&db)
            .resources
            .keys()
            .any(|k| k.starts_with("terms.credit_note."))
    );
    drop(c);
    let c = client(Some(&db), json!({}));
    let applied = action(&c.twin, &change(&stage), "apply", json!({}));
    for row in [&dry, &stage, &applied["subscription"]] {
        let changed = &row["changed_resources"];
        let note = &changed["created_credit_notes"][0];
        assert_eq!(note["invoice_id"], inv["id"]);
        // 17/31 of the USD 5 net charge. B gets no second flat discount.
        assert_eq!(note["total"], "2.74");
        assert_eq!(note["subtotal"], "32.90");
        assert_eq!(note["line_items"][0]["amount"], "2.74");
        assert_eq!(changed["created_invoices"][0]["total"], "32.90");
    }
    let note = &applied["subscription"]["changed_resources"]["created_credit_notes"][0];
    assert!(snapshot(&db).resources.values().any(|v| v == note));
}

#[test]
fn discounted_migration_credits_the_paid_invoice() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("migrate.db");
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    let item = basic(t);
    let s = paid_discounted_fee(t);
    let inv = &s["changed_resources"]["created_invoices"][0];
    version(t, &s["plan"], &item);
    advance(&c, "2026-03-15T12:00:00Z");
    let job = post(
        t,
        "/migrations",
        json!({"external_plan_id":"A","target_plan_version_number":2,
        "skip_grace_period":true,"effective_time":"immediately"}),
    );
    drain(&c);
    assert_eq!(get(t, &migration_path(&job))["status"], "completed");
    drop(c);
    let state = snapshot(&db);
    assert!(state.resources.values().any(|v| v == inv));
    let mut notes = state
        .resources
        .iter()
        .filter(|(k, _)| k.starts_with("terms.credit_note."));
    let (_, note) = notes.next().unwrap();
    assert_eq!(note["invoice_id"], inv["id"]);
    assert_eq!(note["total"], "2.74");
    assert!(notes.next().is_none());
}

#[test]
fn discounted_and_added_units_keep_separate_credit_bases() {
    let c = client(None, json!({}));
    let t = &c.twin;
    basic(t);
    let s = paid_discounted_fee(t);
    let initial = &s["changed_resources"]["created_invoices"][0];
    let update = |qty: u64| {
        send(
            t,
            &format!("{}/update_fixed_fee_quantity", path(&s)),
            json!({"price_id":s["price_intervals"][0]["price"]["id"],"quantity":qty}),
            &[ALL],
            200,
        )
    };
    advance(&c, "2026-03-15T12:00:00Z");
    let increase = update(2);
    let extra = &increase["changed_resources"]["created_invoices"][0];
    assert_eq!(extra["total"], "32.90");
    advance(&c, "2026-03-16T12:00:00Z");
    let decrease = update(1);
    advance(&c, "2026-03-17T12:00:00Z");
    let cancel = send(
        t,
        &format!("{}/cancel", path(&s)),
        json!({"cancel_option":"immediate"}),
        &[ALL],
        200,
    );
    // Each reduction reverses half of each charge over its own unused days.
    for (row, old, new) in [(&decrease, "1.29", "15.48"), (&cancel, "1.21", "14.51")] {
        let notes = row["changed_resources"]["created_credit_notes"]
            .as_array()
            .unwrap();
        assert_eq!(notes.len(), 2);
        for (doc, expected) in [(initial, old), (extra, new)] {
            let note = notes.iter().find(|n| n["invoice_id"] == doc["id"]).unwrap();
            assert_eq!(note["total"], expected);
        }
    }
}

#[test]
fn discounted_lines_share_one_cent_of_credit_capacity_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("cents.db");
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    let item = basic(t);
    let mut extra = unit(&item, "Extra");
    extra["currency"] = json!("USD");
    let mut body = discounted_creation(t, "119.99");
    body["add_prices"] = json!([{"price":extra}]);
    let s = send(t, "/subscriptions", body, &[ALL], 201);
    let inv = &s["changed_resources"]["created_invoices"][0];
    assert_eq!(inv["total"], "0.01");
    // Both lines round up individually. The second cannot spend the same cent.
    for line in inv["line_items"].as_array().unwrap() {
        assert_eq!(line["amount"], "0.01");
    }
    let url = format!("{}/cancel", path(&s));
    let cancel = json!({"cancel_option":"immediate"});
    let dry = send(t, &url, cancel.clone(), &[ALL, ("Dry-Run", "true")], 200);
    let first = send(
        t,
        &format!("{}/update_fixed_fee_quantity", path(&s)),
        json!({"price_id":s["price_intervals"][0]["price"]["id"],"quantity":0}),
        &[ALL],
        200,
    );
    for row in [&dry, &first] {
        let notes = &row["changed_resources"]["created_credit_notes"];
        assert_eq!(notes.as_array().unwrap().len(), 1);
        assert_eq!(notes[0]["total"], "0.01");
    }
    drop(c);
    let c = client(Some(&db), json!({}));
    let committed = send(&c.twin, &url, cancel, &[ALL], 200);
    assert_eq!(
        committed["changed_resources"]["created_credit_notes"],
        json!([])
    );
}

#[test]
fn fully_discounted_fee_needs_no_correction() {
    let c = client(None, json!({}));
    let t = &c.twin;
    basic(t);
    let s = send(
        t,
        "/subscriptions",
        discounted_creation(t, "60"),
        &[ALL],
        201,
    );
    assert_eq!(
        s["changed_resources"]["created_invoices"][0]["total"],
        "0.00"
    );
    advance(&c, "2026-03-15T12:00:00Z");
    let cancelled = send(
        t,
        &format!("{}/cancel", path(&s)),
        json!({"cancel_option":"immediate","allow_invoice_credit_or_void":false}),
        &[ALL],
        200,
    );
    assert_eq!(
        cancelled["changed_resources"]["created_credit_notes"],
        json!([])
    );
}

fn assert_locked(t: &Twin, before: &Value, staged: &Value) {
    let path = path(before);
    let mut expected = before.clone();
    expected["pending_subscription_change"] = staged["pending_subscription_change"].clone();
    assert_eq!(get(t, &path), expected);
    let pending = get(t, &change(staged));
    assert_eq!(pending["status"], "pending");
    for key in [
        "plan",
        "trial_info",
        "price_intervals",
        "active_plan_phase_order",
        "fixed_fee_quantity_schedule",
    ] {
        assert_eq!(pending["subscription"][key], staged[key], "{key}");
    }
    invalid(
        call(t, "PUT", &path, json!({"net_terms":3}), 400),
        "pending_subscription_change",
    );
    assert_eq!(get(t, &path), expected);
    assert_eq!(get(t, &change(staged)), pending);
}

#[test]
fn pending_edit_locks_until_cancellation_or_expiration() {
    let c = client(None, json!({}));
    let t = &c.twin;
    basic(t);
    let original = subscribe(t, "A");
    let p = path(&original);
    let edit = || {
        send(
            t,
            &format!("{p}/update_fixed_fee_quantity"),
            json!({"price_id":original["price_intervals"][0]["price"]["id"],"quantity":3}),
            &[STAGE, ALL],
            200,
        )
    };
    let stage = edit();
    let key = change(&stage);
    assert_eq!(
        stage["changed_resources"]["created_invoices"][0]["total"],
        "120.00"
    );
    assert_locked(t, &original, &stage);
    bad(t, &p, "cancel", json!({"cancel_option":"immediate"}));
    let cancelled = action(t, &key, "cancel", Value::Null);
    assert_eq!(cancelled["status"], "cancelled");
    assert_eq!(get(t, &key), cancelled);
    assert_eq!(get(t, &p), original);
    invalid(
        call(t, "POST", &format!("{key}/apply"), json!({}), 400),
        "status",
    );
    assert_eq!(get(t, &key), cancelled);
    let second = change(&edit());
    advance(&c, "2026-03-01T23:59:59Z");
    assert_eq!(get(t, &second)["status"], "pending");
    advance(&c, "2026-03-02T00:00:00Z");
    let expired = get(t, &second);
    assert_eq!(expired["status"], "cancelled");
    assert_eq!(expired["cancelled_at"], expired["expiration_time"]);
    invalid(
        call(t, "POST", &format!("{second}/apply"), json!({}), 400),
        "status",
    );
    assert_eq!(get(t, &second), expired);
    call(t, "PUT", &p, json!({"net_terms":3}), 200);
    assert_eq!(get(t, &p)["net_terms"], 3);
}

fn coupon(t: &Twin) -> Value {
    post(
        t,
        "/coupons",
        json!({"redemption_code":"ONCE","discount":{"discount_type":"percentage","percentage_discount":0.25},"max_redemptions":1,"duration_in_months":1}),
    )
}
fn coupon_path(c: &Value) -> String {
    format!("/coupons/{}", c["id"].as_str().unwrap())
}

#[test]
fn coupon_limits_are_exact_and_survive_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("limits.db");
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    basic(t);
    let mut body = json!({"redemption_code":"ONCE","discount":{"discount_type":"percentage",
        "percentage_discount":0.5},"max_redemptions":1.0,"duration_in_months":1.0});
    for field in ["max_redemptions", "duration_in_months"] {
        let mut bad = body.clone();
        bad[field] = serde_json::from_str("1.00000000000000000000001").unwrap();
        call(t, "POST", "/coupons", bad, 400);
    }
    assert!(data(&get(t, "/coupons")).is_empty());
    let cp = post(t, "/coupons", body.clone());
    assert_eq!(cp["max_redemptions"], 1);
    assert_eq!(cp["duration_in_months"], 1);
    let mut request = creation();
    request["coupon_redemption_code"] = json!("ONCE");
    let sub = post(t, "/subscriptions", request.clone());
    assert_eq!(sub["redeemed_coupon"]["end_date"], "2026-04-01T00:00:00Z");
    drop(c);

    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    advance(&c, "2026-04-01T00:00:00Z");
    assert!(get(t, &path(&sub))["redeemed_coupon"].is_null());
    call(t, "POST", "/subscriptions", request.clone(), 400);
    assert_eq!(get(t, &coupon_path(&cp))["times_redeemed"], 1);
    assert_eq!(data(&get(t, "/subscriptions")).len(), 1);
    assert_eq!(invoices(&db).len(), 1);

    body["redemption_code"] = json!("OPEN");
    body["max_redemptions"] = Value::Null;
    body["duration_in_months"] = Value::Null;
    let open = post(t, "/coupons", body);
    request["coupon_redemption_code"] = json!("OPEN");
    for _ in 0..2 {
        let sub = post(t, "/subscriptions", request.clone());
        assert_eq!(sub["redeemed_coupon"]["coupon_id"], open["id"]);
        assert!(sub["redeemed_coupon"]["end_date"].is_null());
    }
    assert_eq!(get(t, &coupon_path(&open))["times_redeemed"], 2);
}

#[test]
fn legacy_decimal_limits_cap_existing_and_new_redemptions() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("legacy.db");
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    basic(t);
    let cp = coupon(t);
    let mut request = creation();
    request["coupon_redemption_code"] = json!("ONCE");
    let sub = post(t, "/subscriptions", request.clone());
    drop(c);

    // Reproduce the old snapshot format in this isolated synthetic database.
    let mut state = snapshot(&db);
    let key = format!("terms.coupon.{}", cp["id"].as_str().unwrap());
    let record = &mut state.resources.get_mut(&key).unwrap()["coupon"];
    record["max_redemptions"] = json!(1.0);
    record["duration_in_months"] = json!(1.0);
    let key = format!("{}{}", subscriptions::PREFIX, sub["id"].as_str().unwrap());
    let interval = state.resources.get_mut(&key).unwrap()["intervals"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|i| i["options"]["coupon_id"] == cp["id"])
        .unwrap();
    interval["options"]["duration"] = json!(1.0);
    interval["end"] = Value::Null;
    let rows = rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE twin_v1 SET state=?1 WHERE label=''",
            [serde_json::to_vec(&state).unwrap()],
        )
        .unwrap();
    assert_eq!(rows, 1);

    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    assert_eq!(
        get(t, &path(&sub))["redeemed_coupon"]["end_date"],
        "2026-04-01T00:00:00Z"
    );
    call(t, "POST", "/subscriptions", request, 400);
    assert_eq!(get(t, &coupon_path(&cp))["times_redeemed"], 1);
    advance(&c, "2026-04-01T00:00:00Z");
    assert!(get(t, &path(&sub))["redeemed_coupon"].is_null());
    assert!(get(t, "/subscriptions")["data"][0]["redeemed_coupon"].is_null());
}

#[test]
fn switch_reserves_release_archive_reuse_and_expiry() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    plan(t, &id, "B");
    let p = path(&subscribe(t, "A"));
    let first = coupon(t);
    let cp = coupon_path(&first);
    action(
        t,
        &p,
        "schedule_plan_change",
        json!({"change_option":"end_of_subscription_term","external_plan_id":"B","coupon_redemption_code":"ONCE"}),
    );
    assert_eq!(get(t, &cp)["times_redeemed"], 1);
    let mut b = creation();
    b["coupon_redemption_code"] = json!("ONCE");
    call(t, "POST", "/subscriptions", b.clone(), 400);
    assert_eq!(data(&get(t, "/subscriptions")).len(), 1);
    action(t, &p, "unschedule_pending_plan_changes", Value::Null);
    assert_eq!(get(t, &cp)["times_redeemed"], 0);
    let earned = send(t, "/subscriptions", b.clone(), &[ALL], 201);
    assert_eq!(earned["redeemed_coupon"]["coupon_id"], first["id"]);
    assert_eq!(
        earned["changed_resources"]["created_invoices"][0]["total"],
        "45.00"
    );
    action(t, &cp, "archive", Value::Null);
    assert!(data(&get(t, "/coupons")).is_empty());
    call(t, "POST", "/subscriptions", b.clone(), 400);
    let second = post(
        t,
        "/coupons",
        json!({"redemption_code":"ONCE","discount":{"discount_type":"amount","amount_discount":"10"}}),
    );
    assert_ne!(second["id"], first["id"]);
    let next = send(t, "/subscriptions", b, &[ALL], 201);
    assert_eq!(
        next["changed_resources"]["created_invoices"][0]["total"],
        "50.00"
    );
    assert_eq!(
        data(&get(t, "/coupons?show_archived=true&redemption_code=ONCE")).len(),
        2
    );
    for (url, sub) in [(&cp, &earned), (&coupon_path(&second), &next)] {
        let rows = get(t, &format!("{url}/subscriptions"));
        assert_eq!(data(&rows).len(), 1);
        assert_eq!(rows["data"][0]["id"], sub["id"]);
    }
    advance(&c, "2026-04-01T00:00:00Z");
    assert!(get(t, &path(&earned))["redeemed_coupon"].is_null());
    assert_eq!(get(t, &cp)["times_redeemed"], 1);
    advance(&c, "2026-04-01T00:00:01Z");
    let docs = get(
        t,
        &format!(
            "/invoices?subscription_id={}",
            earned["id"].as_str().unwrap()
        ),
    );
    assert_eq!(data(&docs).len(), 2);
    assert_eq!(docs["data"][1]["total"], "45.00");
    assert_eq!(docs["data"][0]["invoice_date"], "2026-04-01T00:00:00Z");
    assert_eq!(docs["data"][0]["total"], "60.00");
    // Isolate archive rejection from the first coupon's one-slot limit.
    action(t, &coupon_path(&second), "archive", Value::Null);
    let before = get(t, &p);
    invalid(
        call(
            t,
            "POST",
            &format!("{p}/redeem_coupon"),
            json!({"coupon_id":second["id"],"change_option":"immediate"}),
            400,
        ),
        "coupon_id",
    );
    assert_eq!(get(t, &p), before);
    assert_eq!(get(t, &coupon_path(&second))["times_redeemed"], 1);
}

fn version(t: &Twin, plan: &Value, id: &Value) {
    post(
        t,
        &format!("/plans/{}/versions", plan["id"].as_str().unwrap()),
        json!({"version":2,
        "replace_prices":[{"replaces_price_id":plan["prices"][0]["id"],"price":unit(id,"New")}],
        "add_prices":[{"price":unit(id,"Extra")}]}),
    );
}
fn migration_path(job: &Value) -> String {
    format!("/migrations/{}", job["id"].as_str().unwrap())
}
fn drain(c: &Client) {
    c.ok(json!({"op":"drain","limit":200}));
}

#[test]
fn migration_versions_are_exact_before_candidate_selection() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("versions.db");
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    let item = basic(t);
    let first = subscribe(t, "A");
    post(
        t,
        &format!("/plans/{}/versions", first["plan"]["id"].as_str().unwrap()),
        json!({"version":2,"add_prices":[{"price":unit(&item,"Bonus")}]}),
    );
    let mut second = creation();
    second["plan_version_number"] = json!(2);
    let second = post(t, "/subscriptions", second);
    let mut body = json!({"external_plan_id":"A","target_plan_version_number":2.0,
        "plan_version_numbers":[1.0],"effective_time":"immediately"});
    let mut bad = body.clone();
    bad["plan_version_numbers"] = serde_json::from_str("[1,1.00000000000000000000001]").unwrap();
    call(t, "POST", "/migrations", bad, 400);
    assert!(data(&get(t, "/migrations")).is_empty());
    body["target_plan_version_number"] = serde_json::from_str("20e-1").unwrap();
    let job = post(t, "/migrations", body);
    let key = format!("terms.migration.{}", job["id"].as_str().unwrap());
    let state = snapshot(&db);
    let stored = &state.resources[&key]["body"];
    assert_eq!(stored["plan_version_numbers"], json!([1]));
    assert_eq!(stored["target_plan_version_number"], 2);
    drop(c);

    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    advance(&c, "2026-03-01T00:05:00Z");
    let rows = get(t, &format!("{}/subscriptions", migration_path(&job)));
    assert_eq!(data(&rows).len(), 1);
    assert_eq!(rows["data"][0]["subscription_id"], first["id"]);
    assert_eq!(rows["data"][0]["status"], "completed");
    assert_eq!(get(t, &path(&first))["plan"]["version"], 2);
    assert_eq!(get(t, &path(&second)), second);
}

fn overridden(t: &Twin, id: &Value, plan: &Value) -> Value {
    let mut b = creation();
    let mut x = unit(id, "Override");
    x["currency"] = json!("USD");
    b["replace_prices"] = json!([{"replaces_price_id":plan["prices"][0]["id"],"price":x}]);
    post(t, "/subscriptions", b)
}

#[test]
fn migration_rolls_back_only_credit_row() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let a = get(t, "/plans/external_plan_id/A");
    let local = overridden(t, &id, &a);
    let standard = subscribe(t, "A");
    version(t, &a, &id);
    advance(&c, "2026-03-15T12:00:00Z");
    let before = get(t, &path(&standard));
    let job = post(
        t,
        "/migrations",
        json!({"external_plan_id":"A","target_plan_version_number":2,"skip_grace_period":true,"effective_time":"immediately","allow_invoice_credit_or_void":false}),
    );
    let m = migration_path(&job);
    drain(&c);
    assert_eq!(get(t, &m)["status"], "action_needed");
    let failed = get(t, &format!("{m}/subscriptions?status[]=failed"));
    assert_eq!(data(&failed).len(), 1);
    assert_eq!(failed["data"][0]["subscription_id"], standard["id"]);
    assert!(
        failed["data"][0]["failure_reason"]
            .as_str()
            .unwrap()
            .contains("credit")
    );
    assert_eq!(get(t, &path(&standard)), before);
    let row = get(t, &path(&local));
    assert_eq!(row["plan"]["version"], 2);
    assert_eq!(
        row["price_intervals"][0]["id"],
        local["price_intervals"][0]["id"]
    );
    assert_eq!(row["price_intervals"][1]["price"]["name"], "Extra");
    assert_eq!(
        row["price_intervals"][1]["start_date"],
        "2026-03-15T00:00:00Z"
    );
    let ok = get(
        t,
        &format!(
            "{m}/subscriptions?subscription_id[]={}",
            local["id"].as_str().unwrap()
        ),
    );
    assert_eq!(ok["data"][0]["status"], "completed");
    assert!(ok["data"][0]["failure_reason"].is_null());
}

#[test]
fn manual_issuance_checks_the_paid_document_and_leaves_drafts_uncredited() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("manual.db");
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    let id = basic(t);
    let mut body = creation();
    body["auto_issuance"] = json!(false);
    let staged = send(t, "/subscriptions", body.clone(), &[STAGE], 201);
    let paid = action(t, &change(&staged), "apply", json!({"mark_as_paid":true}));
    let invoice = &paid["subscription"]["changed_resources"]["created_invoices"][0];
    assert_eq!(invoice["status"], "paid");
    assert_eq!(invoice["total"], "60.00");
    let draft = post(t, "/subscriptions", body);
    let peer = overridden(t, &id, &staged["plan"]);
    version(t, &staged["plan"], &id);
    drop(c);
    let c = client(Some(&db), json!({}));
    let t = &c.twin;
    advance(&c, "2026-03-15T12:00:00Z");
    let before = get(t, &path(&staged));
    let invoice_url = format!("/invoices/{}", invoice["id"].as_str().unwrap());
    let settled = get(t, &invoice_url);
    assert_eq!(settled["status"], "paid");
    let m = migration_path(&post(
        t,
        "/migrations",
        json!({"external_plan_id":"A",
        "target_plan_version_number":2,"skip_grace_period":true,"effective_time":"immediately",
        "allow_invoice_credit_or_void":false}),
    ));
    drain(&c);
    assert_eq!(get(t, &m)["status"], "action_needed");
    let failed = get(t, &format!("{m}/subscriptions?status[]=failed"));
    assert_eq!(data(&failed).len(), 1);
    assert_eq!(failed["data"][0]["subscription_id"], staged["id"]);
    assert!(failed["data"][0]["effective_date"].is_null());
    assert_eq!(
        failed["data"][0]["failure_reason"],
        "Advance fee requires an invoice credit or void"
    );
    assert_eq!(before, get(t, &path(&staged)));
    assert_eq!(get(t, &invoice_url), settled);
    assert_eq!(get(t, &path(&draft))["plan"]["version"], 2);
    let migrated = get(t, &path(&peer));
    assert_eq!(migrated["plan"]["version"], 2);
    assert_eq!(migrated["price_intervals"][0], peer["price_intervals"][0]);
    assert_eq!(migrated["price_intervals"][1]["price"]["name"], "Extra");
    assert_eq!(
        data(&get(t, &format!("{m}/subscriptions?status[]=completed"))).len(),
        2
    );
    assert!(
        !snapshot(&db)
            .resources
            .keys()
            .any(|k| k.starts_with("terms.credit_note."))
    );
    let docs = invoices(&db);
    let mut saved = docs
        .iter()
        .filter(|i| i["subscription"]["id"] == staged["id"]);
    assert_eq!(saved.next().unwrap(), invoice);
    assert!(saved.next().is_none());
}

#[test]
fn grace_cancel_scoped_lists_and_partial_scheduling() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let a = get(t, "/plans/external_plan_id/A");
    let other = plan(t, &id, "B");
    let first = subscribe(t, "A");
    let second = subscribe(t, "A");
    version(t, &a, &id);
    let base = format!("/plans/{}", a["id"].as_str().unwrap());
    let mut body =
        json!({"plan_id":a["id"],"target_plan_version_number":2,"effective_time":"end_of_invoice"});
    let job = post(t, "/migrations", body.clone());
    let m = migration_path(&job);
    let scoped = format!("{base}{m}");
    assert_eq!(job["status"], "not_started");
    assert_eq!(get(t, &scoped), job);
    assert_eq!(get(t, "/migrations?external_plan_id=A")["data"][0], job);
    assert_eq!(get(t, &format!("{base}/migrations"))["data"][0], job);
    assert_eq!(
        t.get(&format!("/plans/{}{m}", other["id"].as_str().unwrap()))
            .status,
        404
    );
    advance(&c, "2026-03-01T00:04:00Z");
    assert!(data(&get(t, &format!("{m}/subscriptions"))).is_empty());
    let canceled = action(t, &scoped, "cancel", Value::Null);
    assert_eq!(canceled["status"], "canceled");
    advance(&c, "2026-03-01T00:06:00Z");
    assert_eq!(get(t, &m), canceled);
    assert_eq!(get(t, &scoped), canceled);
    assert!(data(&get(t, &format!("{m}/subscriptions"))).is_empty());
    assert_eq!(get(t, &path(&first)), first);
    assert_eq!(get(t, &path(&second)), second);
    body["skip_grace_period"] = json!(true);
    let m = migration_path(&post(t, "/migrations", body));
    assert_eq!(
        c.call(json!({"op":"drain","limit":2}))["error"],
        "job_limit"
    );
    assert_eq!(get(t, &m)["status"], "in_progress");
    assert_eq!(action(t, &m, "cancel", Value::Null)["status"], "canceled");
    drain(&c);
    let rows = get(t, &format!("{m}/subscriptions"));
    assert_eq!(data(&rows).len(), 1);
    assert_eq!(rows["data"][0]["status"], "scheduled");
    assert_eq!(rows["data"][0]["effective_date"], "2026-04-01T00:00:00Z");
    assert_eq!(get(t, &format!("{base}{m}")), get(t, &m));
    let p = format!(
        "/subscriptions/{}",
        rows["data"][0]["subscription_id"].as_str().unwrap()
    );
    assert_eq!(get(t, &p)["plan"]["version"], 1);
    advance(&c, "2026-04-01T00:00:00Z");
    assert_eq!(get(t, &p)["plan"]["version"], 2);
    assert_eq!(
        get(t, &format!("{m}/subscriptions"))["data"][0]["status"],
        "completed"
    );
    assert_eq!(
        data(&get(t, "/subscriptions"))
            .iter()
            .filter(|s| s["plan"]["version"] == 1)
            .count(),
        1
    );
}

#[test]
fn amount_coupon_renews_at_local_midnight_and_expires_at_its_end() {
    let c = client(None, json!({"clock":"2026-03-01T08:00:00Z"}));
    let t = &c.twin;
    customer(t, "payer", "America/Los_Angeles");
    let item = item(t);
    plan(t, &item, "A");
    plan(t, &item, "B");
    post(
        t,
        "/coupons",
        json!({"redemption_code":"RENEW","duration_in_months":2,
            "discount":{"discount_type":"amount","amount_discount":"10"}}),
    );
    let mut body = creation();
    body["coupon_redemption_code"] = json!("RENEW");
    let first = send(t, "/subscriptions", body, &[ALL], 201);
    assert_eq!(
        first["changed_resources"]["created_invoices"][0]["total"],
        "50.00"
    );
    let switch = format!("{}/schedule_plan_change", path(&first));
    let dry = [ALL, ("Dry-Run", "true")];
    // Resetting the new anchor mid-cycle gives a full charge, but the
    // original invoice already used this month's amount discount.
    let reset = send(
        t,
        &switch,
        json!({"external_plan_id":"B","change_option":"requested_date",
            "change_date":"2026-03-15","billing_cycle_alignment":"plan_change_date"}),
        &dry,
        200,
    );
    assert_eq!(
        reset["changed_resources"]["created_invoices"][0]["total"],
        "60.00"
    );
    advance(&c, "2026-04-01T06:59:59Z");
    let to_b = json!({"external_plan_id":"B","change_option":"end_of_subscription_term"});
    let preview = send(t, &switch, to_b.clone(), &dry, 200);
    let stage = send(t, &switch, to_b, &[STAGE, ALL], 200);
    for row in [&preview, &stage] {
        let next = &row["changed_resources"]["created_invoices"][0];
        assert_eq!(next["invoice_date"], "2026-04-01T07:00:00Z");
        assert_eq!(next["subtotal"], "60.00");
        assert_eq!(next["total"], "50.00");
        assert_eq!(next["is_payable_now"], false);
    }
    advance(&c, "2026-04-01T07:00:00Z");
    let applied = action(
        t,
        &change(&stage),
        "apply",
        json!({"mark_as_paid":true,"previously_collected_amount":"50"}),
    );
    let paid = &applied["subscription"]["changed_resources"]["created_invoices"][0];
    assert_eq!(paid["status"], "paid");
    assert_eq!(paid["total"], "50.00");
    assert_eq!(
        get(t, "/customers/external_customer_id/payer")["balance"],
        "0.00"
    );
    let until = &applied["subscription"]["redeemed_coupon"]["end_date"];
    assert_eq!(until, "2026-05-01T07:00:00Z");
    let expired = send(
        t,
        &switch,
        json!({"external_plan_id":"A","change_option":"end_of_subscription_term"}),
        &dry,
        200,
    );
    let next = &expired["changed_resources"]["created_invoices"][0];
    assert_eq!(&next["invoice_date"], until);
    assert_eq!(next["total"], "60.00");
}

#[test]
fn monthly_usage_boundary_does_not_renew_an_annual_amount_discount() {
    let c = client(None, json!({}));
    let t = &c.twin;
    customer(t, "payer", "UTC");
    let item = item(t);
    let mut annual = unit(&item, "Annual");
    annual["cadence"] = json!("annual");
    let plan = post(
        t,
        "/plans",
        json!({"currency":"USD","name":"Mixed","prices":[{"price":annual},{"price":usage(&item)}]}),
    );
    post(
        t,
        "/coupons",
        json!({"redemption_code":"YEAR","discount":{"discount_type":"amount","amount_discount":"10"}}),
    );
    let first = send(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","plan_id":plan["id"],"coupon_redemption_code":"YEAR"}),
        &[ALL],
        201,
    );
    assert_eq!(
        first["changed_resources"]["created_invoices"][0]["total"],
        "50.00"
    );
    let extra = send(
        t,
        &format!("{}/update_fixed_fee_quantity", path(&first)),
        json!({"price_id":plan["prices"][0]["id"],"quantity":2,"change_option":"upcoming_invoice"}),
        &[ALL],
        200,
    );
    let prorated = &extra["changed_resources"]["created_invoices"][0];
    assert_eq!(prorated["invoice_date"], "2026-04-01T00:00:00Z");
    assert_eq!(prorated["subtotal"], "54.90");
    assert_eq!(prorated["total"], prorated["subtotal"]);
}

#[test]
fn explicit_redemption_validation_and_midcycle_price_increases() {
    let c = client(None, json!({}));
    let t = &c.twin;
    basic(t);
    let percent = coupon(t);
    let amount = post(
        t,
        "/coupons",
        json!({"redemption_code":"FLAT","discount":{"discount_type":"amount","amount_discount":"10"}}),
    );
    let p1 = subscribe(t, "A");
    let p2 = subscribe(t, "A");
    let p = path(&p1);
    bad(
        t,
        &p,
        "redeem_coupon",
        json!({"coupon_id":percent["id"],"change_option":"requested_date"}),
    );
    bad(
        t,
        &p,
        "redeem_coupon",
        json!({"coupon_id":percent["id"],"coupon_redemption_code":"ONCE","change_option":"immediate"}),
    );
    assert_eq!(get(t, &coupon_path(&percent))["times_redeemed"], 0);
    action(
        t,
        &p,
        "redeem_coupon",
        json!({"coupon_id":percent["id"],"change_option":"requested_date","change_date":"2026-03-02T00:00:00Z"}),
    );
    assert!(get(t, &p)["redeemed_coupon"].is_null());
    assert_eq!(get(t, &coupon_path(&percent))["times_redeemed"], 1);
    action(
        t,
        &path(&p2),
        "redeem_coupon",
        json!({"coupon_redemption_code":"FLAT","change_option":"immediate"}),
    );
    advance(&c, "2026-03-22T00:00:00Z");
    for (sub, coupon, net) in [(&p1, &percent, "14.52"), (&p2, &amount, "19.35")] {
        let p = path(sub);
        let row = get(t, &p);
        assert_eq!(row["redeemed_coupon"]["coupon_id"], coupon["id"]);
        let adj = &row["adjustment_intervals"][0];
        bad(
            t,
            &p,
            "price_intervals",
            json!({"add_adjustments":[{"adjustment_id":adj["adjustment"]["id"],"start_date":"2026-03-22"}]}),
        );
        let result = send(
            t,
            &format!("{p}/update_fixed_fee_quantity"),
            json!({"price_id":sub["price_intervals"][0]["price"]["id"],"quantity":2}),
            &[ALL],
            200,
        );
        assert_eq!(
            result["changed_resources"]["created_invoices"][0]["total"],
            net
        );
    }
}

#[test]
fn paid_only_collected_only_and_negative_difference() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let owner = checkout(t);
    let p = format!("/customers/{}", owner["id"].as_str().unwrap());
    for (payment, expected) in [
        (json!({"previously_collected_amount":"42"}), "2.00"),
        // An existing positive cash balance must survive mark-as-paid.
        (json!({"mark_as_paid":true}), "2.00"),
        (
            json!({"mark_as_paid":true,"payment_received_date":"2026-02-28"}),
            "2.00",
        ),
        (
            json!({"mark_as_paid":true,"previously_collected_amount":"35"}),
            "-3.00",
        ),
    ] {
        let key = change(&send(t, "/subscriptions", creation(), &[STAGE], 201));
        let transactions = format!("{p}/balance_transactions");
        let before = get(t, &transactions);
        let marked_paid = payment["mark_as_paid"] == true;
        let collected = !payment["previously_collected_amount"].is_null();
        let applied = action(t, &key, "apply", payment);
        assert_eq!(get(t, &key), applied);
        assert_eq!(applied["subscription"]["customer"]["balance"], expected);
        let inv = &applied["subscription"]["changed_resources"]["created_invoices"][0];
        assert_eq!(inv["status"], "paid");
        assert_eq!(get(t, &p)["balance"], expected);
        let after = get(t, &transactions);
        if !marked_paid {
            // History is newest first. The invoice spends the collection credit.
            let [debit, credit] = data(&after).as_slice() else {
                panic!("expected exactly one collection and one invoice debit");
            };
            assert_eq!(credit["type"], "increment");
            assert_eq!(credit["amount"], "42.00");
            assert_eq!(credit["starting_balance"], "0.00");
            assert_eq!(credit["ending_balance"], "42.00");
            assert_eq!(debit["starting_balance"], credit["ending_balance"]);
            assert_eq!(debit["type"], "decrement");
            assert_eq!(debit["amount"], "40.00");
            assert_eq!(debit["ending_balance"], expected);
            assert_eq!(debit["invoice"]["id"], inv["id"]);
            assert_eq!(*debit, inv["customer_balance_transactions"][0]);
        } else if !collected {
            assert_eq!(after, before);
        } else {
            assert_eq!(data(&after).len(), data(&before).len() + 1);
            let difference = &after["data"][0];
            assert_eq!(difference["type"], "decrement");
            assert_eq!(difference["amount"], "5.00");
            assert_eq!(difference["starting_balance"], "2.00");
            assert_eq!(difference["ending_balance"], expected);
        }
    }
    let mut upcoming = creation();
    upcoming["start_date"] = json!("2026-04-01T00:00:00Z");
    let stage = send(t, "/subscriptions", upcoming, &[STAGE, PAYABLE], 201);
    assert_eq!(stage["changed_resources"]["created_invoices"], json!([]));
    let applied = action(t, &change(&stage), "apply", json!({"mark_as_paid":true}));
    assert_eq!(
        applied["subscription"]["changed_resources"]["created_invoices"][0]["status"],
        "draft"
    );
}

#[test]
fn selected_migrations_use_natural_cycles_and_customer_midnight() {
    let c = client(None, json!({"clock":"2026-01-01T08:00:00Z"}));
    let t = &c.twin;
    customer(t, "payer", "America/Los_Angeles");
    let id = item(t);
    let mut year = unit(&id, "Annual");
    year["cadence"] = json!("annual");
    let a = post(
        t,
        "/plans",
        json!({"currency":"USD","name":"A","external_plan_id":"A","prices":[{"price":year},{"price":unit(&id,"Month")}]}),
    );
    post(
        t,
        &format!("/plans/{}/versions", a["id"].as_str().unwrap()),
        json!({"version":2,"add_prices":[{"price":unit(&id,"Added")}]}),
    );
    let subs: Vec<_> = (0..5).map(|_| subscribe(t, "A")).collect();
    advance(&c, "2026-04-12T15:00:00Z");
    for (sub, (timing, date)) in subs.iter().zip([
        ("start_of_term", "2026-01-01T08:00:00Z"),
        ("start_of_invoice", "2026-04-01T07:00:00Z"),
        ("end_of_invoice", "2026-05-01T07:00:00Z"),
        ("end_of_term", "2027-01-01T08:00:00Z"),
        ("requested_date", "2026-06-11T07:00:00Z"),
    ]) {
        let mut b = json!({"external_plan_id":"A","target_plan_version_number":2,"skip_grace_period":true,"effective_time":timing,
            "included_subscription_ids":[sub["id"]],"statuses":["upcoming"],"in_trial":true});
        if timing == "requested_date" {
            b["effective_date"] = json!("2026-06-11")
        }
        let job = post(t, "/migrations", b);
        let m = migration_path(&job);
        drain(&c);
        let rows = get(t, &format!("{m}/subscriptions"));
        assert_eq!(data(&rows).len(), 1);
        assert_eq!(rows["data"][0]["effective_date"], date, "{rows}");
        let after = get(t, &path(sub));
        assert_eq!(after["price_intervals"][2]["start_date"], date);
        assert_eq!(
            after["price_intervals"][0]["id"],
            sub["price_intervals"][0]["id"]
        );
    }
}

#[test]
fn pending_creation_cannot_take_a_redeemed_slot_or_publish_an_alias() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let code = coupon(t);
    let mut add = unit(&id, "Restricted");
    add["currency"] = json!("USD");
    add["external_price_id"] = json!("checkout-private");
    let mut b = creation();
    b["coupon_redemption_code"] = json!("ONCE");
    b["add_prices"] = json!([{"price":add}]);
    let key = change(&send(t, "/subscriptions", b.clone(), &[STAGE], 201));
    let alias = "/prices/external_price_id/checkout-private";
    assert_eq!(t.get(alias).status, 404);
    assert_eq!(get(t, &coupon_path(&code))["times_redeemed"], 0);
    let mut live = creation();
    live["coupon_redemption_code"] = json!("ONCE");
    post(t, "/subscriptions", live);
    bad(
        t,
        &key,
        "apply",
        json!({"mark_as_paid":true,"previously_collected_amount":"100"}),
    );
    assert_eq!(get(t, &key)["status"], "pending");
    assert_eq!(t.get(alias).status, 404);
    assert_eq!(
        get(t, "/customers/external_customer_id/payer")["balance"],
        "0.00"
    );
    send(t, "/subscriptions", b.clone(), &[STAGE], 400);
    assert_eq!(
        data(&get(t, "/subscription_changes?external_customer_id=payer")).len(),
        1
    );
    action(t, &key, "cancel", Value::Null);
    b["coupon_redemption_code"] = Value::Null;
    let next = send(t, "/subscriptions", b, &[STAGE], 201);
    let another = plan(t, &id, "Later");
    let applied = action(t, &change(&next), "apply", json!({}));
    assert_eq!(applied["subscription"]["id"], next["id"]);
    assert_eq!(
        get(t, alias)["id"],
        next["price_intervals"][1]["price"]["id"]
    );
    assert_eq!(get(t, "/plans/external_plan_id/Later"), another);
    assert!(data(&get(t, "/subscription_changes?external_customer_id=payer")).is_empty());
    assert_eq!(
        get(
            t,
            "/subscription_changes?external_customer_id=payer&status=applied"
        )["data"][0]["subscription_id"],
        next["id"]
    );
}

#[test]
fn independent_version_deltas_and_out_of_order_dependencies() {
    check_independent_deltas([(2, "end_of_term"), (3, "immediately")]);
}

#[test]
fn earlier_version_requested_second_keeps_the_independent_change() {
    check_independent_deltas([(3, "immediately"), (2, "end_of_term")]);
}

fn check_independent_deltas(order: [(u64, &str); 2]) {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let s = subscribe(t, "A");
    let p = path(&s);
    let versions = format!("/plans/{}/versions", s["plan"]["id"].as_str().unwrap());
    let v2 = post(
        t,
        &versions,
        json!({"version":2,"add_prices":[{"price":unit(&id,"Future")}]}),
    );
    post(
        t,
        &versions,
        json!({"version":3,"add_prices":[{"price":unit(&id,"Now")}]}),
    );
    post(
        t,
        &versions,
        json!({"version":4,"remove_prices":[{"price_id":v2["prices"][1]["id"]}]}),
    );
    let job = |n: u64, timing: &str| json!({"external_plan_id":"A","target_plan_version_number":n,"effective_time":timing,"skip_grace_period":true});
    for (n, when) in order {
        post(t, "/migrations", job(n, when));
        drain(&c);
        let before = get(t, &p);
        call(t, "POST", "/migrations", job(4, "immediately"), 400);
        drain(&c);
        assert_eq!(get(t, &p), before);
    }
    let after = get(t, &p);
    let prices = after["price_intervals"].as_array().unwrap();
    assert_eq!(prices.len(), 3);
    assert_eq!(prices[1]["price"]["name"], "Now");
    assert_eq!(prices[2]["price"]["name"], "Future");
    assert!(prices[2]["current_billing_period_start_date"].is_null());
    advance(&c, "2026-04-01T00:00:00Z");
    let later = get(t, &p);
    assert_eq!(later["plan"]["version"], 3);
    assert_eq!(later["price_intervals"].as_array().unwrap().len(), 3);
    assert!(
        later["price_intervals"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| !p["current_billing_period_start_date"].is_null())
    );
    // At the exact rollover, the previously missing prerequisite now exists.
    post(t, "/migrations", job(4, "immediately"));
    drain(&c);
    let removed = get(t, &p);
    assert_eq!(removed["plan"]["version"], 4);
    assert_eq!(removed["price_intervals"].as_array().unwrap().len(), 2);
    assert_eq!(removed["price_intervals"][1]["price"]["name"], "Now");
}

#[test]
fn grace_selection_pins_assignment_preserves_removals_and_quantities() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let a = get(t, "/plans/external_plan_id/A");
    let price = &a["prices"][0]["id"];
    let mut b = creation();
    b["remove_prices"] = json!([{"price_id":price}]);
    let removed = post(t, "/subscriptions", b);
    let seats = subscribe(t, "A");
    action(
        t,
        &path(&seats),
        "update_fixed_fee_quantity",
        json!({"price_id":price,"quantity":3,"change_option":"effective_date","effective_date":"2026-03-20"}),
    );
    let excluded = subscribe(t, "A");
    let tied = subscribe(t, "A");
    action(
        t,
        &path(&tied),
        "price_intervals",
        json!({"add_adjustments":[{"start_date":"2026-03-01","adjustment":{"adjustment_type":"percentage_discount","applies_to_price_ids":[price],"percentage_discount":0.2}}]}),
    );
    version(t, &a, &id);
    let job = post(
        t,
        "/migrations",
        json!({"external_plan_id":"A","target_plan_version_number":2,"effective_time":"requested_date",
        "effective_date":"2026-03-10","excluded_subscription_ids":[excluded["id"]],"plan_version_numbers":[1],"statuses":["active"],"in_trial":false}),
    );
    let m = migration_path(&job);
    let late = subscribe(t, "A");
    advance(&c, "2026-03-01T00:04:59Z");
    assert_eq!(get(t, &m)["status"], "not_started");
    advance(&c, "2026-03-01T00:05:00Z");
    assert_eq!(get(t, &m)["status"], "action_needed");
    let rows = get(t, &format!("{m}/subscriptions"));
    assert_eq!(data(&rows).len(), 3);
    let failed = get(t, &format!("{m}/subscriptions?status[]=failed"));
    assert_eq!(failed["data"][0]["subscription_id"], tied["id"]);
    advance(&c, "2026-03-20T00:00:00Z");
    assert_eq!(get(t, &path(&excluded))["plan"]["version"], 1);
    assert_eq!(get(t, &path(&late))["plan"]["version"], 1);
    let left = get(t, &path(&removed));
    assert_eq!(left["price_intervals"].as_array().unwrap().len(), 1);
    assert_eq!(left["price_intervals"][0]["price"]["name"], "Extra");
    let changed = get(t, &path(&seats));
    assert_eq!(changed["price_intervals"][1]["price"]["name"], "New");
    assert_eq!(
        changed["price_intervals"][1]["fixed_fee_quantity_transitions"][0]["quantity"],
        3
    );
}

#[test]
fn staged_trial_phase_intervals_and_pinned_plan_change() {
    let c = client(None, json!({}));
    let t = &c.twin;
    let id = basic(t);
    let ramp = post(
        t,
        "/plans",
        json!({"name":"Ramp","currency":"USD",
        "plan_phases":[{"order":1,"duration":2,"duration_unit":"monthly"},{"order":2,"duration":null}],
        "prices":[{"price":usage(&id),"plan_phase_order":1},{"price":unit(&id,"Paid"),"plan_phase_order":2}]}),
    );
    let r = post(
        t,
        "/subscriptions",
        json!({"plan_id":ramp["id"],"external_customer_id":"payer","trial_duration_days":3}),
    );
    let p = path(&r);
    let trial = send(
        t,
        &format!("{p}/update_trial"),
        json!({"trial_end_date":"2026-03-05T00:00:00Z"}),
        &[STAGE],
        200,
    );
    assert_locked(t, &r, &trial);
    assert!(data(&get(t, "/invoices")).is_empty());
    let applied = action(t, &change(&trial), "apply", Value::Null);
    assert_eq!(applied["status"], "applied");
    assert!(data(&get(t, "/invoices")).is_empty());
    assert_eq!(get(t, &p)["trial_info"]["end_date"], "2026-03-05T00:00:00Z");
    advance(&c, "2026-03-06T00:00:00Z");
    let before_phase = get(t, &p);
    let phase = send(
        t,
        &format!("{p}/trigger_phase"),
        json!({}),
        &[STAGE, PAYABLE],
        200,
    );
    assert_eq!(phase["active_plan_phase_order"], 2);
    assert_eq!(before_phase["active_plan_phase_order"], 1);
    assert_locked(t, &before_phase, &phase);
    action(t, &change(&phase), "apply", json!({}));
    let paid = get(t, &p);
    assert_eq!(paid["active_plan_phase_order"], 2);
    let mut add = unit(&id, "New");
    add["currency"] = json!("USD");
    add["external_price_id"] = json!("staged");
    let edit = send(
        t,
        &format!("{p}/price_intervals"),
        json!({"add":[{"start_date":"2026-03-06","price":add}]}),
        &[STAGE],
        200,
    );
    assert_eq!(t.get("/prices/external_price_id/staged").status, 404);
    assert_locked(t, &paid, &edit);
    action(t, &change(&edit), "cancel", Value::Null);
    assert_eq!(get(t, &p), paid);
    assert_eq!(t.get("/prices/external_price_id/staged").status, 404);
    let switch = send(
        t,
        &format!("{p}/schedule_plan_change"),
        json!({"external_plan_id":"A","change_option":"immediate"}),
        &[STAGE, ALL],
        200,
    );
    assert_eq!(
        switch["changed_resources"]["created_credit_notes"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_locked(t, &paid, &switch);
    post(
        t,
        &format!("/plans/{}/versions", switch["plan"]["id"].as_str().unwrap()),
        json!({"version":2,"set_as_default":true,"add_prices":[{"price":unit(&id,"Third")}]}),
    );
    action(t, &change(&switch), "apply", json!({}));
    assert_eq!(get(t, &p)["plan"]["version"], 1);
}

#[test]
fn migrations_keep_usage_selection_and_supersede_future_changes() {
    let c = client(None, json!({"flags":{"customer_hierarchy":true}}));
    let t = &c.twin;
    let owner = customer(t, "payer", "UTC");
    let child = post(
        t,
        "/customers",
        json!({"name":"Child","external_customer_id":"child","email":"a@example.invalid","hierarchy":{"parent_customer_id":owner["id"]}}),
    );
    let id = item(t);
    let a = post(
        t,
        "/plans",
        json!({"name":"A","external_plan_id":"A","currency":"USD","prices":[{"price":usage(&id)}]}),
    );
    let s = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"payer","plan_id":a["id"],"usage_customer_ids":[child["id"]]}),
    );
    let p = path(&s);
    let revisions = format!("/plans/{}/versions", a["id"].as_str().unwrap());
    post(
        t,
        &revisions,
        json!({"version":2,"replace_prices":[{"replaces_price_id":a["prices"][0]["id"],"price":usage(&id)}],"add_prices":[{"price":usage(&id)}]}),
    );
    advance(&c, "2026-03-08T14:37:00Z");
    let body = json!({"plan_id":a["id"],"target_plan_version_number":2,"effective_time":"immediately","skip_grace_period":true,"can_defer_billing":true});
    post(t, "/migrations", body);
    drain(&c);
    let r = get(t, &p);
    assert_eq!(r["plan"]["version"], 2);
    let rows = &r["price_intervals"];
    assert_eq!(rows[0]["end_date"], "2026-03-08T14:37:00Z");
    assert_eq!(rows[0]["can_defer_billing"], true);
    assert_eq!(rows[1]["usage_customer_ids"], json!([child["id"]]));
    assert_eq!(
        rows[2]["usage_customer_ids"],
        json!([owner["id"], child["id"]])
    );
    post(
        t,
        &revisions,
        json!({"version":3,"add_prices":[{"price":unit(&id,"New")}]}),
    );
    let job = post(
        t,
        "/migrations",
        json!({"plan_id":a["id"],"target_plan_version_number":3,"effective_time":"end_of_term","skip_grace_period":true}),
    );
    drain(&c);
    action(
        t,
        &p,
        "cancel",
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-30"}),
    );
    advance(&c, "2026-04-04T00:00:00Z");
    assert_eq!(get(t, &p)["plan"]["version"], 2);
    let rows = get(t, &format!("{}/subscriptions", migration_path(&job)));
    assert_eq!(rows["data"][0]["status"], "skipped");
    assert!(rows["data"][0]["effective_date"].is_null());
}

#[path = "parity_45.rs"]
mod parity_45;
