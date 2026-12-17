//! Synthetic account through the compiled listener, its virtual clock and SQLite.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
use common::{Options, Twin};
use control::Client;
use orb_twin::{licenses, rating::Amount, runtime::State, subscriptions};
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

fn client(db: Option<&Path>) -> Client {
    let c = Client::launch(
        db,
        json!({"run":"seats","account":"synthetic","mode":"test"}),
    );
    c.ok(
        json!({"op":"initialize","revision":"synthetic-1","settings":{
        "clock":"2026-03-08T12:00:00Z","grace_seconds":{"reports":864000}}}),
    );
    c
}
fn snapshot(db: &Path) -> State {
    let conn =
        rusqlite::Connection::open_with_flags(db, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let data: Vec<u8> = conn
        .query_row("SELECT state FROM twin_v1 WHERE label=''", [], |r| r.get(0))
        .unwrap();
    serde_json::from_slice(&data).unwrap()
}
fn call(t: &Twin, method: &str, path: &str, body: Value, status: u16) -> Value {
    let response = t.call(
        path,
        Options {
            method,
            body: (!body.is_null()).then_some(body),
            ..Default::default()
        },
    );
    assert_eq!(response.status, status, "{method} {path} {}", response.body);
    response.body
}
fn get(t: &Twin, path: &str) -> Value {
    call(t, "GET", path, Value::Null, 200)
}
fn post(t: &Twin, path: &str, body: Value) -> Value {
    call(t, "POST", path, body, 201)
}
fn id(v: &Value) -> &str {
    v["id"].as_str().unwrap()
}
fn advance(c: &Client, to: &str) {
    c.ok(json!({"op":"advance","to":to}));
}

struct Setup {
    kind: String,
    sub: String,
    plan: Value,
}
impl Setup {
    fn new(t: &Twin, waive: bool) -> Self {
        let kind = id(&post(
            t,
            "/license_types",
            json!({"name":"Editor","grouping_key":"editor"}),
        ))
        .to_owned();
        post(
            t,
            "/customers",
            json!({"name":"Synthetic","email":"a@example.invalid","timezone":"America/Los_Angeles","external_customer_id":"a"}),
        );
        let item = post(t, "/items", json!({"name":"Compute"}));
        let metric = post(
            t,
            "/metrics",
            json!({"name":"Calls","item_id":id(&item),"description":null,"sql":"SELECT SUM(units) FROM events WHERE event_name='calls'"}),
        );
        let fee = json!({"name":"Seats","item_id":id(&item),"model_type":"unit","unit_config":{"unit_amount":"75"},
            "cadence":"monthly","billed_in_advance":true,"fixed_price_quantity":2,"license_type_id":kind,
            "license_allocations":[{"currency":"USD","amount":"10","write_off_overage":waive}]});
        let price = json!({"name":"Calls","item_id":id(&item),"model_type":"unit","unit_config":{"unit_amount":"0.5"},
            "cadence":"monthly","billable_metric_id":id(&metric),"license_type_id":kind});
        let plan = post(
            t,
            "/plans",
            json!({"name":"Team","currency":"USD","prices":[{"license_allocation_price":fee},{"price":price}]}),
        );
        assert_eq!(plan["prices"][1]["license_type"]["grouping_key"], "editor");
        let s = post(
            t,
            "/subscriptions",
            json!({"external_customer_id":"a","plan_id":id(&plan),"start_date":"2026-03-01T08:00:00Z"}),
        );
        Self {
            kind,
            sub: id(&s).into(),
            plan,
        }
    }
    fn query(&self) -> String {
        format!("subscription_id={}&license_type_id={}", self.sub, self.kind)
    }
    fn seat(&self, external: &str) -> Value {
        json!({"subscription_id":self.sub,"license_type_id":self.kind,"external_license_id":external})
    }
    fn op(&self, external: &str, active: bool) -> Value {
        json!({"license_type_id":self.kind,"external_license_id":external,"active":active})
    }
    fn bulk(&self, t: &Twin, ops: Value, status: u16) -> Value {
        call(
            t,
            "POST",
            "/licenses/bulk",
            json!({"subscription_id":self.sub,"operations":ops}),
            status,
        )
    }
    fn list(&self, t: &Twin) -> Value {
        get(t, &format!("/licenses?{}", self.query()))["data"].clone()
    }
}
fn event(key: &str, external: &str, at: &str, n: i64) -> Value {
    json!({"event_name":"calls","timestamp":at,"external_customer_id":"a","idempotency_key":key,"properties":{"units":n,"editor":external}})
}
fn ingest(t: &Twin, events: Value) {
    assert_eq!(
        call(t, "POST", "/ingest", json!({"events":events}), 200)["validation_failed"],
        json!([])
    );
}
fn usage(t: &Twin, r: &Value) -> Value {
    get(t, &format!("/licenses/{}/usage", id(r)))["data"][0].clone()
}

#[test]
fn types_oldest_first_replay_and_cursor_scope() {
    let c = client(None);
    let t = &c.twin;
    let mut types = vec![];
    for key in ["team", "agent", "editor"] {
        let headers = [("Idempotency-Key", key)];
        let options = || Options {
            method: "POST",
            headers: &headers,
            body: Some(json!({"name":key,"grouping_key":key})),
            ..Default::default()
        };
        let r = t.call("/license_types", options());
        assert_eq!(r.status, 201, "{}", r.body);
        assert_eq!(r.body, t.call("/license_types", options()).body);
        assert_eq!(r.body, get(t, &format!("/license_types/{}", id(&r.body))));
        types.push(r.body);
    }
    let a = get(t, "/license_types?limit=1");
    assert_eq!(a["data"][0], types[0]);
    let cursor = a["pagination_metadata"]["next_cursor"].as_str().unwrap();
    let b = get(t, &format!("/license_types?cursor={cursor}"));
    assert_eq!(b["data"], json!(types[1..]));
    assert_eq!(b["pagination_metadata"]["has_more"], false);
    call(
        t,
        "POST",
        "/license_types",
        json!({"name":"Other","grouping_key":"team"}),
        400,
    );
    call(t, "GET", "/license_types/missing", Value::Null, 404);
}

#[test]
fn bulk_collects_all_failures_without_mutation() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    let r = post(t, "/licenses", s.seat("a"));
    let before = s.list(t);
    let mut wrong = s.op("wrong", true);
    wrong["license_type_id"] = json!("missing");
    let mut early = s.op("early", true);
    early["date"] = json!("2026-02-28");
    for invalid in [early, s.op("", true), json!({"active":"on"})] {
        let result = s.bulk(t, json!([s.op("valid", true), wrong, invalid]), 400);
        let errors = &result["validation_errors"];
        assert_eq!(errors.as_array().unwrap().len(), 2, "{result}");
        assert_eq!(errors[0]["index"], 1);
        assert_eq!(errors[1]["index"], 2);
        assert_eq!(s.list(t), before);
    }
    s.bulk(t, json!([s.op("b", true), s.op("b", false)]), 400);
    s.bulk(
        t,
        json!(
            (0..101)
                .map(|i| s.op(&i.to_string(), false))
                .collect::<Vec<_>>()
        ),
        400,
    );
    let result = s.bulk(
        t,
        json!([s.op("a", true), s.op("b", true), s.op("unknown", false)]),
        200,
    );
    assert_eq!(result["data"][0]["license"], r);
    assert_eq!(result["data"][0]["result"], "unchanged");
    assert_eq!(result["data"][1]["result"], "created");
    assert_eq!(result["data"][2]["result"], "unchanged");
    assert!(result["data"][2]["license"].is_null());
    call(t, "POST", "/licenses", s.seat("too many"), 400);
    call(t, "POST", "/licenses", s.seat("a"), 400);
    assert_eq!(s.list(t).as_array().unwrap().len(), 2);
}

#[test]
fn local_midnight_gap_external_resolution_and_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("licenses.db");
    let c = client(Some(&db));
    let t = &c.twin;
    let s = Setup::new(t, false);
    let a = post(t, "/licenses", s.seat("a/1+"));
    assert_eq!(a["start_date"], "2026-03-08T08:00:00Z");
    let path = format!("/licenses/{}", id(&a));
    let external = format!("/licenses/external_licenses/a%2F1%2B/usage?{}", s.query());
    assert_eq!(
        get(
            t,
            &format!("/licenses/external_license_id/a%2F1%2B?{}", s.query())
        ),
        a
    );
    let deactivated = call(t, "POST", &format!("{path}/deactivate"), json!({}), 200);
    assert_eq!(deactivated["end_date"], "2026-03-09T07:00:00Z");
    let mut later = s.seat("a/1+");
    later["start_date"] = json!("2026-03-10");
    let later = post(t, "/licenses", later);
    assert_eq!(later["status"], "inactive");
    ingest(
        t,
        json!([
            event("one", "a/1+", "2026-03-08T08:00:00Z", 14),
            event("before", "a/1+", "2026-03-08T07:59:59Z", 30)
        ]),
    );
    assert_eq!(get(t, &external)["data"][0]["consumed_credits"], 7);
    advance(&c, "2026-03-09T07:00:00Z");
    ingest(t, json!([event("end", "a/1+", "2026-03-09T07:00:00Z", 24)]));
    drop(c);
    let c = client(Some(&db));
    let t = &c.twin;
    assert_eq!(get(t, &path)["status"], "inactive");
    let dates = "start_date=2026-03-08&end_date=2026-03-09";
    call(t, "GET", &format!("{external}&{dates}"), Value::Null, 404);
    let day = &get(t, &format!("{path}/usage?{dates}"))["data"][0];
    assert_eq!(day["consumed_credits"], 7);
    assert_eq!(day["allocated_credits"], 10);
    assert_eq!(day["remaining_credits"], 3);
    assert_eq!(usage(t, &a)["shared_pool_credits"], 27);
    advance(&c, "2026-03-10T07:00:00Z");
    assert_eq!(get(t, &external)["data"][0]["license_id"], later["id"]);
    assert_eq!(usage(t, &later)["consumed_credits"], 0);
    assert_eq!(usage(t, &a)["consumed_credits"], 7);
}
fn amount(n: i64) -> Amount {
    Amount::from_integer(n.into())
}

#[test]
fn two_personal_pools_then_adjustments_then_shared_or_waiver() {
    for waive in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("licenses.db");
        let c = client(Some(&db));
        let t = &c.twin;
        let s = Setup::new(t, waive);
        let a = post(t, "/licenses", s.seat("a"));
        let b = post(t, "/licenses", s.seat("b"));
        ingest(t, json!([event("usage", "a", "2026-03-08T10:00:00Z", 32)]));
        let read = usage(t, &a);
        assert_eq!(read["consumed_credits"], 16, "{read}");
        assert_eq!(read["remaining_credits"], 0);
        assert_eq!(read["allocation_eligible_credits"], 16);
        assert_eq!(usage(t, &b)["remaining_credits"], 10);
        let state = snapshot(&db);
        let sub = subscriptions::load(&state, &s.sub).unwrap().unwrap();
        let (start, end) = sub.current_period(state.now()).unwrap().unwrap();
        let charges = licenses::project(&state, &sub, start, end).unwrap();
        assert_eq!(charges.len(), 1);
        let charge = &charges[0];
        assert_eq!(charge.covered, amount(10));
        assert_eq!(charge.waived, amount(if waive { 6 } else { 0 }));
        for discount in [false, true] {
            let terms = if discount {
                vec![json!({"adjustment_type":"percentage_discount","percentage_discount":0.5})]
            } else {
                vec![]
            };
            let mut shared = BTreeMap::from([("USD".into(), amount(4))]);
            let rows = licenses::settle(&sub, &charges, &terms, &mut shared).unwrap();
            let billable: Amount = rows
                .iter()
                .map(|(line, draw)| &line.adjusted_subtotal - draw)
                .sum();
            assert_eq!(billable, amount(if waive || discount { 0 } else { 2 }));
            assert_eq!(
                shared["USD"],
                amount(if waive {
                    4
                } else if discount {
                    1
                } else {
                    0
                })
            );
        }
    }
}

#[test]
fn scheduled_replacements_cancellations_and_simultaneous_swap() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    let mut future = s.seat("a");
    future["start_date"] = json!("2026-03-11");
    let later = post(t, "/licenses", future);
    let mut cancel = s.op("a", false);
    cancel["date"] = json!("2026-03-11");
    let result = s.bulk(t, json!([cancel]), 200);
    assert_eq!(result["data"][0]["result"], "deactivated");
    assert!(result["data"][0]["license"].is_null());
    call(
        t,
        "GET",
        &format!("/licenses/{}", id(&later)),
        Value::Null,
        404,
    );
    let mut future = s.seat("a");
    future["start_date"] = json!("2026-03-12");
    post(t, "/licenses", future);
    let a = s.bulk(t, json!([s.op("a", true), s.op("b", true)]), 200);
    assert_eq!(s.list(t).as_array().unwrap().len(), 2);
    let mut add = s.op("c", true);
    add["date"] = json!("2026-03-09");
    let mut remove = s.op("a", false);
    remove["date"] = json!("2026-03-07");
    let swap = s.bulk(t, json!([add, remove]), 200);
    assert_eq!(
        swap["data"][1]["license"]["end_date"],
        "2026-03-09T07:00:00Z"
    );
    assert_eq!(swap["data"][0]["license"]["status"], "inactive");
    assert_eq!(
        swap["data"][1]["license"]["id"],
        a["data"][0]["license"]["id"]
    );
    let path = format!("/licenses?{}&status=active", s.query());
    assert_eq!(get(t, &path)["data"].as_array().unwrap().len(), 2);
    let first = get(t, &format!("{path}&limit=1"));
    let cursor = first["pagination_metadata"]["next_cursor"]
        .as_str()
        .unwrap();
    let next = get(t, &format!("{path}&limit=1&cursor={cursor}"));
    assert_ne!(first["data"][0]["id"], next["data"][0]["id"]);
    advance(&c, "2026-03-09T07:00:00Z");
    assert_eq!(
        get(t, &format!("{path}&external_license_id=c"))["data"][0]["status"],
        "active"
    );
    assert_eq!(
        get(t, &format!("{path}&external_license_id=a"))["data"],
        json!([])
    );
}

#[test]
fn activation_reopens_pending_end_and_explicit_deactivation_uses_midnight() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    let mut a = s.seat("a");
    a["start_date"] = json!("2026-03-06");
    a["end_date"] = json!("2026-03-10");
    let a = post(t, "/licenses", a);
    let reopened = s.bulk(t, json!([s.op("a", true)]), 200);
    assert_eq!(reopened["data"][0]["result"], "reactivated");
    assert_eq!(reopened["data"][0]["license"]["id"], a["id"]);
    assert!(reopened["data"][0]["license"]["end_date"].is_null());
    let path = format!("/licenses/{}/deactivate", id(&a));
    call(t, "POST", &path, json!({"end_date":"2026-03-05"}), 400);
    let stopped = call(t, "POST", &path, json!({"end_date":"2026-03-08"}), 200);
    assert_eq!(stopped["status"], "inactive");
    assert_eq!(stopped["end_date"], "2026-03-08T08:00:00Z");
    let mut next = s.op("a", true);
    next["date"] = json!("2026-03-09");
    let later = s.bulk(t, json!([next]), 200);
    assert_ne!(later["data"][0]["license"]["id"], a["id"]);
    assert_eq!(get(t, &format!("/licenses/{}", id(&a))), stopped);
}

#[test]
fn quantity_transitions_constrain_occupants_in_both_directions() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    let price = &s.plan["prices"][0];
    let path = format!("/subscriptions/{}/update_fixed_fee_quantity", s.sub);
    let edit = |quantity: Value, status: u16| {
        call(
            t,
            "POST",
            &path,
            json!({"price_id":id(price),"quantity":quantity,"effective_date":"2026-03-12"}),
            status,
        )
    };
    post(t, "/licenses", s.seat("a"));
    edit(json!(1.5), 400);
    edit(json!(1), 200);
    call(t, "POST", "/licenses", s.seat("b"), 400);
    let mut b = s.seat("b");
    b["end_date"] = json!("2026-03-12");
    post(t, "/licenses", b);
    edit(json!(0), 400);
    let extra = post(
        t,
        "/prices",
        json!({"item_id":price["item"]["id"],"currency":"USD","name":"Overlapping seats","cadence":"monthly",
        "model_type":"unit","unit_config":{"unit_amount":"5"},"fixed_price_quantity":2,"license_type_id":s.kind}),
    );
    call(
        t,
        "POST",
        &format!("/subscriptions/{}/price_intervals", s.sub),
        json!({"add":[{"start_date":"2026-03-10","price_id":id(&extra)}]}),
        400,
    );
    let sub = get(t, &format!("/subscriptions/{}", s.sub));
    assert_eq!(sub["price_intervals"].as_array().unwrap().len(), 2);
    assert_eq!(
        sub["price_intervals"][0]["price"]["fixed_price_quantity"],
        2
    );
    advance(&c, "2026-03-12T07:00:00Z");
    assert_eq!(
        get(t, &format!("/licenses?{}&status=active", s.query()))["data"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn daily_rows_keep_separate_floors_cursor_filters_and_cycle_reset() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    let a = post(t, "/licenses", s.seat("a"));
    post(t, "/licenses", s.seat("b"));
    ingest(t, json!([event("one", "a", "2026-03-08T09:00:00Z", 16)]));
    advance(&c, "2026-03-09T08:00:00Z");
    ingest(
        t,
        json!([
            event("two", "a", "2026-03-09T07:00:00Z", 8),
            event("other", "b", "2026-03-09T07:30:00Z", 1)
        ]),
    );
    let path = format!(
        "/licenses/usage?{}&start_date=2026-03-08&end_date=2026-03-10",
        s.query()
    );
    let daily = get(t, &format!("{path}&group_by=day"));
    assert_eq!(daily["data"].as_array().unwrap().len(), 2);
    for r in daily["data"].as_array().unwrap() {
        assert!(r["license_id"].is_null() && r["external_license_id"].is_null());
        assert_eq!(r["allocated_credits"], 20);
    }
    assert_eq!(daily["data"][0]["remaining_credits"], 12);
    assert_eq!(daily["data"][1]["consumed_credits"], 4.5);
    assert_eq!(daily["data"][1]["remaining_credits"], 9.5);
    let grouped = format!("{path}&group_by=license,day");
    let first = get(t, &format!("{grouped}&limit=2"));
    let token = first["pagination_metadata"]["next_cursor"]
        .as_str()
        .unwrap();
    call(
        t,
        "GET",
        &format!("{path}&group_by=day&cursor={token}"),
        Value::Null,
        400,
    );
    let second = get(t, &format!("{grouped}&cursor={token}"));
    assert_eq!(second["data"].as_array().unwrap().len(), 2);
    assert_eq!(second["data"][0]["start_date"], "2026-03-09");
    assert_eq!(second["pagination_metadata"]["has_more"], false);
    assert_eq!(get(t, &path)["data"].as_array().unwrap().len(), 2);
    call(
        t,
        "GET",
        &format!("{path}&group_by=day,day"),
        Value::Null,
        400,
    );
    call(
        t,
        "GET",
        &format!(
            "/licenses/{}/usage?start_date=2026-03-10&end_date=2026-03-08",
            id(&a)
        ),
        Value::Null,
        400,
    );
    assert_eq!(usage(t, &a)["remaining_credits"], 0);
    let mut amendment = event("two", "b", "2026-03-09T07:00:00Z", 8);
    amendment.as_object_mut().unwrap().remove("idempotency_key");
    call(t, "PUT", "/events/two", amendment, 200);
    assert_eq!(usage(t, &a)["remaining_credits"], 2);
    advance(&c, "2026-04-01T07:00:00Z");
    let next = usage(t, &a);
    assert_eq!(next["start_date"], "2026-04-01");
    assert_eq!(next["consumed_credits"], 0);
    assert_eq!(next["remaining_credits"], 10);
}

#[test]
fn eligibility_is_explicit_scoped_and_frozen_on_plan_versions() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("licenses.db");
    let c = client(Some(&db));
    let t = &c.twin;
    let s = Setup::new(t, true);
    let p = &s.plan["prices"][1];
    let ordinary = json!({"name":"New","item_id":p["item"]["id"],"model_type":"unit","unit_config":{"unit_amount":"1"},
            "cadence":"monthly","billable_metric_id":p["billable_metric"]["id"]});
    let mut other = ordinary.clone();
    other["license_type_id"] = json!(s.kind);
    other["currency"] = json!("credits");
    other["conversion_rate"] = json!(1);
    let v2 = post(
        t,
        &format!("/plans/{}/versions", id(&s.plan)),
        json!({"version":2,"add_prices":[{"price":ordinary},{"price":other},{"allocation_price":{"amount":"100","cadence":"monthly","currency":"USD","license_type_id":s.kind}}]}),
    );
    assert!(v2["prices"][2]["license_type"].is_null());
    let sub = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"a","plan_id":id(&s.plan),"plan_version_number":2}),
    );
    let mut seat = s.seat("a");
    seat["subscription_id"] = sub["id"].clone();
    let seat = post(t, "/licenses", seat);
    post(
        t,
        "/customers",
        json!({"external_customer_id":"b","name":"Other","timezone":"UTC","email":"b@example.invalid"}),
    );
    let mut wrong = event("other", "a", "2026-03-08T09:00:00Z", 400);
    wrong["external_customer_id"] = json!("b");
    let mut missing = event("missing", "a", "2026-03-08T09:30:00Z", 2);
    missing["properties"]
        .as_object_mut()
        .unwrap()
        .remove("editor");
    let mut unrelated = event("unrelated", "a", "2026-03-08T10:00:00Z", 400);
    unrelated["event_name"] = json!("other");
    ingest(
        t,
        json!([
            wrong,
            missing,
            unrelated,
            event("match", "a", "2026-03-08T09:00:00Z", 12)
        ]),
    );
    let state = snapshot(&db);
    let sub = subscriptions::load(&state, id(&sub)).unwrap().unwrap();
    let (lo, hi) = sub.current_period(state.now()).unwrap().unwrap();
    let charges = licenses::project(&state, &sub, lo, hi).unwrap();
    assert_eq!(charges.iter().filter(|c| c.eligible).count(), 1);
    assert_eq!(
        charges.iter().map(|c| &c.covered).sum::<Amount>(),
        amount(6)
    );
    assert_eq!(charges.iter().map(|c| &c.waived).sum::<Amount>(), amount(0));
    assert_eq!(
        charges.iter().map(|c| c.uncovered()).sum::<Amount>(),
        amount(29)
    );
    let read = get(t, &format!("/licenses/{}/usage", id(&seat)));
    let rows = read["data"].as_array().unwrap();
    assert_eq!(rows.len(), 2, "{read}");
    let usd = rows.iter().find(|r| r["pricing_unit"] == "USD").unwrap();
    assert_eq!(usd["allocated_credits"], 10);
    assert_eq!(usd["remaining_credits"], 4);
    assert_eq!(usd["allocation_eligible_credits"], 6);
    let other = rows
        .iter()
        .find(|r| r["pricing_unit"] == "credits")
        .unwrap();
    assert_eq!(other["allocated_credits"], 0);
    assert_eq!(other["shared_pool_credits"], 12);
}

#[test]
fn shared_allocation_across_prices_and_previous_days_is_exact() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("licenses.db");
    let c = client(Some(&db));
    let t = &c.twin;
    let s = Setup::new(t, false);
    let a = post(t, "/licenses", s.seat("a"));
    let p = &s.plan["prices"][1];
    let price = json!({"name":"Additional usage","currency":"USD","item_id":p["item"]["id"],"model_type":"unit",
        "unit_config":{"unit_amount":"0.125"},"cadence":"monthly","billable_metric_id":p["billable_metric"]["id"],"license_type_id":s.kind});
    call(
        t,
        "POST",
        &format!("/subscriptions/{}/price_intervals", s.sub),
        json!({"add":[{"start_date":"2026-03-08","price":price}]}),
        200,
    );
    ingest(t, json!([event("first", "a", "2026-03-08T09:00:00Z", 15)]));
    assert_eq!(usage(t, &a)["remaining_credits"], 0.625);
    advance(&c, "2026-03-09T08:00:00Z");
    ingest(t, json!([event("last", "a", "2026-03-09T07:00:00Z", 3)]));
    let state = snapshot(&db);
    let sub = subscriptions::load(&state, &s.sub).unwrap().unwrap();
    let charges = licenses::project(
        &state,
        &sub,
        "2026-03-09T07:00:00Z".parse().unwrap(),
        "2026-03-10T07:00:00Z".parse().unwrap(),
    )
    .unwrap();
    assert_eq!(charges.len(), 2);
    assert_eq!(
        charges.iter().map(|c| &c.covered).sum::<Amount>(),
        amount(5) / amount(8)
    );
    assert_eq!(
        charges.iter().map(|c| c.uncovered()).sum::<Amount>(),
        amount(5) / amount(4)
    );
    let row = &get(
        t,
        &format!(
            "/licenses/{}/usage?start_date=2026-03-09&end_date=2026-03-10",
            id(&a)
        ),
    )["data"][0];
    assert_eq!(row["consumed_credits"], 1.875);
    assert_eq!(row["remaining_credits"], 0);
}

#[test]
fn invalid_pool_terms_do_not_publish_and_shared_grants_cannot_create_seats() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    let p = &s.plan["prices"][0];
    let mut fee = json!({"name":"Seats","item_id":p["item"]["id"],"model_type":"unit","unit_config":{"unit_amount":"75"},
        "cadence":"monthly","fixed_price_quantity":2,"license_type_id":s.kind});
    for pools in [
        json!([{"amount":"-1","currency":"USD"}]),
        json!([{"amount":"NaN","currency":"USD"}]),
        json!([{"amount":"2","currency":"USD"},{"amount":"3","currency":"USD"}]),
    ] {
        fee["license_allocations"] = pools;
        call(
            t,
            "POST",
            "/plans",
            json!({"name":"Invalid","currency":"USD","prices":[{"license_allocation_price":fee}]}),
            400,
        );
    }
    assert_eq!(get(t, "/plans")["data"], json!([s.plan]));
    let plan = post(
        t,
        "/plans",
        json!({"name":"Shared","currency":"USD","prices":[{"allocation_price":{"amount":"100","cadence":"monthly","currency":"USD","license_type_id":s.kind}}]}),
    );
    let sub = post(
        t,
        "/subscriptions",
        json!({"external_customer_id":"a","plan_id":id(&plan)}),
    );
    let mut seat = s.seat("a");
    seat["subscription_id"] = sub["id"].clone();
    call(t, "POST", "/licenses", seat, 400);
    assert!(s.list(t).as_array().unwrap().is_empty());
}

fn ordinary_download_price(t: &Twin, s: &Setup) -> Value {
    let item = &s.plan["prices"][1]["item"]["id"];
    let metric = post(
        t,
        "/metrics",
        json!({"name":"Downloads","item_id":item,"description":null,
        "sql":"SELECT COUNT(DISTINCT asset) FROM events WHERE event_name='download'"}),
    );
    let price = json!({"name":"Ordinary","currency":"USD","item_id":item,"model_type":"unit",
        "unit_config":{"unit_amount":"3"},"cadence":"monthly","billable_metric_id":id(&metric)});
    call(
        t,
        "POST",
        &format!("/subscriptions/{}/price_intervals", s.sub),
        json!({"add":[{"start_date":"2026-03-08","price":price}]}),
        200,
    );
    metric
}

fn download(key: &str, name: &str, at: &str, asset: &str) -> Value {
    let mut row = event(key, name, at, 1);
    row["properties"]["asset"] = json!(asset);
    row["event_name"] = json!("download");
    row
}

#[test]
fn ordinary_distinct_is_billed_once() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("licenses.db");
    let c = client(Some(&db));
    let t = &c.twin;
    let s = Setup::new(t, true);
    let metric = ordinary_download_price(t, &s);
    ingest(
        t,
        json!(["a", "b"].map(|name| download(name, name, "2026-03-08T10:00:00Z", "same"))),
    );
    for activated in [false, true] {
        if activated {
            for name in ["a", "b"] {
                let seat = post(t, "/licenses", s.seat(name));
                let read = usage(t, &seat);
                assert_eq!(read["shared_pool_credits"], 3);
                assert_eq!(read["remaining_credits"], 10);
            }
        }
        let u = get(t, &format!("/subscriptions/{}/usage", s.sub));
        let m = u["data"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["billable_metric"]["id"] == metric["id"])
            .unwrap();
        assert_eq!(m["usage"][0]["quantity"], 1, "{u}");
        let state = snapshot(&db);
        let sub = subscriptions::load(&state, &s.sub).unwrap().unwrap();
        let (lo, hi) = sub.current_period(state.now()).unwrap().unwrap();
        let charges = licenses::project(&state, &sub, lo, hi).unwrap();
        let mut shared = BTreeMap::from([("USD".into(), amount(4))]);
        let lines = licenses::settle(&sub, &charges, &[], &mut shared).unwrap();
        let bill: Amount = lines
            .iter()
            .map(|(line, draw)| &line.adjusted_subtotal - draw)
            .sum();
        let gross: Amount = charges.iter().map(|v| &v.gross).sum();
        assert_eq!(
            (gross, shared["USD"].clone(), bill),
            (amount(3), amount(1), amount(0))
        );
    }
}

#[test]
fn ordinary_price_keeps_distinct_history_across_fee_gaps() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("licenses.db");
    let c = client(Some(&db));
    let t = &c.twin;
    let s = Setup::new(t, true);
    ordinary_download_price(t, &s);
    let path = format!("/subscriptions/{}", s.sub);
    let fee = get(t, &path)["price_intervals"][0]["id"].clone();
    call(
        t,
        "POST",
        &format!("{path}/price_intervals"),
        json!({"edit":[{"price_interval_id":fee,"end_date":"2026-03-09"}],
               "add":[{"price_id":s.plan["prices"][0]["id"],"start_date":"2026-03-10"}]}),
        200,
    );
    post(t, "/licenses", s.seat("a"));
    advance(&c, "2026-03-10T12:00:00Z");
    post(t, "/licenses", s.seat("b"));
    ingest(
        t,
        json!([
            download("again", "b", "2026-03-10T08:00:00Z", "first"),
            download("new", "b", "2026-03-10T09:00:00Z", "new"),
            download("gap-repeat", "b", "2026-03-10T10:00:00Z", "gap"),
            download("gap", "a", "2026-03-09T08:00:00Z", "gap"),
            download("first", "a", "2026-03-08T08:00:00Z", "first")
        ]),
    );
    let state = snapshot(&db);
    let sub = subscriptions::load(&state, &s.sub).unwrap().unwrap();
    let (lo, hi) = sub.current_period(state.now()).unwrap().unwrap();
    // Only the two first occurrences during licensed service belong here.
    // The gap download counts toward the metric but is billed separately.
    for (from, expected) in [(lo, 6), ("2026-03-10T07:00:00Z".parse().unwrap(), 3)] {
        let charges = licenses::project(&state, &sub, from, hi).unwrap();
        assert_eq!(
            charges.iter().map(|c| &c.gross).sum::<Amount>(),
            amount(expected)
        );
        assert_eq!(
            charges.iter().map(|c| c.uncovered()).sum::<Amount>(),
            amount(expected)
        );
    }
}

#[test]
fn closing_fee_gap_preserves_unique_external_resolution() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("licenses.db");
    let c = client(Some(&db));
    let t = &c.twin;
    let s = Setup::new(t, false);
    let sub = format!("/subscriptions/{}", s.sub);
    let path = format!("{sub}/price_intervals");
    let fee = get(t, &sub)["price_intervals"][0]["id"].clone();
    let price = &s.plan["prices"][0]["id"];
    let a = post(t, "/licenses", s.seat("a"));
    call(
        t,
        "POST",
        &path,
        json!({"edit":[{"price_interval_id":fee,"end_date":"2026-03-10"}],
        "add":[{"price_id":price,"start_date":"2026-03-11"}]}),
        200,
    );
    assert_eq!(
        get(t, &format!("/licenses/{}", id(&a)))["end_date"],
        "2026-03-10T07:00:00Z"
    );
    let mut b = s.seat("a");
    b["start_date"] = json!("2026-03-11");
    let replacement = post(t, "/licenses", b);
    let before = get(t, &sub);
    let seats = s.list(t);
    call(
        t,
        "POST",
        &path,
        json!({"edit":[{"price_interval_id":fee,"end_date":"2026-03-11"}]}),
        400,
    );
    assert_eq!(get(t, &sub), before);
    assert_eq!(s.list(t), seats);
    drop(c);
    let c = client(Some(&db));
    let t = &c.twin;
    advance(&c, "2026-03-11T08:00:00Z");
    ingest(t, json!([event("after", "a", "2026-03-11T07:00:00Z", 6)]));
    let active = get(
        t,
        &format!(
            "/licenses?{}&status=active&external_license_id=a",
            s.query()
        ),
    );
    let ext = get(
        t,
        &format!(
            "/licenses/external_licenses/a/usage?{}&start_date=2026-03-11&end_date=2026-03-12",
            s.query()
        ),
    );
    let all = get(
        t,
        &format!(
            "/licenses/usage?{}&start_date=2026-03-11&end_date=2026-03-12",
            s.query()
        ),
    );
    assert_eq!(all, ext);
    assert_eq!(ext["data"].as_array().unwrap().len(), 1);
    assert_eq!(ext["data"][0]["license_id"], replacement["id"]);
    assert_eq!(active["data"][0]["id"], replacement["id"]);
    assert_eq!(active["data"].as_array().unwrap().len(), 1);
    assert_eq!(ext["data"][0]["consumed_credits"], 3);
}

#[test]
fn failed_activation_does_not_hide_another_error() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    let mut a = s.seat("a");
    a["start_date"] = json!("2026-03-10");
    post(t, "/licenses", a);
    post(t, "/licenses", s.seat("b"));
    let before = s.list(t);
    let mut invalid = s.op("a", true);
    invalid["date"] = json!("2026-02-25");
    let over = s.op("c", true);
    let mut valid = s.op("b", false);
    valid["date"] = json!("2026-03-11");
    for (ops, indices) in [
        (json!([valid, over]), vec![1]),
        (json!([valid, invalid]), vec![1]),
        (json!([valid, invalid, over]), vec![1, 2]),
        (json!([over, invalid, valid]), vec![0, 1]),
    ] {
        let r = s.bulk(t, ops, 400);
        assert_eq!(s.list(t), before);
        assert_eq!(
            r["validation_errors"]
                .as_array()
                .unwrap()
                .iter()
                .map(|e| e["index"].as_u64().unwrap())
                .collect::<Vec<_>>(),
            indices
        );
    }
}

#[test]
fn adjacent_windows_accept_the_same_external_id_in_reverse_creation_order() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    let mut next = s.seat("a");
    next["start_date"] = json!("2026-03-09");
    let next = post(t, "/licenses", next);
    let mut first = s.seat("a");
    first["end_date"] = json!("2026-03-09");
    let first = post(t, "/licenses", first);
    let path = format!("/licenses/external_license_id/a?{}", s.query());
    assert_eq!(get(t, &path)["id"], first["id"]);
    advance(&c, "2026-03-09T07:00:00Z");
    assert_eq!(get(t, &path)["id"], next["id"]);
}

fn fee_gap(t: &Twin, s: &Setup) -> Value {
    let sub = format!("/subscriptions/{}", s.sub);
    let fee = get(t, &sub)["price_intervals"][0]["id"].clone();
    call(
        t,
        "POST",
        &format!("{sub}/price_intervals"),
        json!({"edit":[{"price_interval_id":fee,"end_date":"2026-03-10"}],
               "add":[{"price_id":s.plan["prices"][0]["id"],"start_date":"2026-03-12"}]}),
        200,
    );
    fee
}

#[test]
fn unchanged_bulk_state_in_a_fee_gap_agrees_with_reads() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("licenses.db");
    let c = client(Some(&db));
    let t = &c.twin;
    let s = Setup::new(t, false);
    let a = post(t, "/licenses", s.seat("a"));
    fee_gap(t, &s);
    advance(&c, "2026-03-10T07:00:00Z");
    drop(c);
    let c = client(Some(&db));
    let t = &c.twin;
    let before = get(t, &format!("/licenses/{}", id(&a)));
    assert_eq!(before["status"], "inactive");
    assert_eq!(before["end_date"], "2026-03-10T07:00:00Z");
    call(
        t,
        "GET",
        &format!("/licenses/external_licenses/a/usage?{}", s.query()),
        Value::Null,
        404,
    );
    let result = &s.bulk(t, json!([s.op("a", false)]), 200)["data"][0];
    let after = get(t, &format!("/licenses/{}", id(&a)));
    assert_eq!(before, after);
    assert_eq!(s.list(t), json!([after]));
    assert_eq!(result["result"], "unchanged");
    assert_eq!(result["license"], after);
}

#[test]
fn historical_activation_response_in_a_fee_gap_agrees_with_reads() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    fee_gap(t, &s);
    advance(&c, "2026-03-10T07:00:00Z");
    let mut a = s.seat("a");
    a["start_date"] = json!("2026-03-08");
    let created = post(t, "/licenses", a);
    let after = get(t, &format!("/licenses/{}", id(&created)));
    let mut op = s.op("a", true);
    op["date"] = json!("2026-03-08");
    let repeated = &s.bulk(t, json!([op]), 200)["data"][0];
    assert_eq!(repeated["result"], "unchanged");
    assert_eq!(after["status"], "inactive");
    assert_eq!(after["end_date"], "2026-03-10T07:00:00Z");
    assert_eq!(created, after);
    assert_eq!(repeated["license"], after);
}

#[test]
fn deactivation_in_a_fee_gap_preserves_the_requested_schedule() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    let a = post(t, "/licenses", s.seat("a"));
    let fee = fee_gap(t, &s);
    advance(&c, "2026-03-10T07:00:00Z");
    let path = format!("/licenses/{}", id(&a));
    let before = get(t, &path);
    assert_eq!(before["status"], "inactive");
    assert_eq!(before["end_date"], "2026-03-10T07:00:00Z");
    let reply = call(t, "POST", &format!("{path}/deactivate"), json!({}), 200);
    assert_eq!(reply, before);
    assert_eq!(get(t, &path), before);

    let mut op = s.op("b", true);
    op["date"] = json!("2026-03-08");
    let created = &s.bulk(t, json!([op]), 200)["data"][0];
    assert_eq!(created["result"], "created");
    let b = &created["license"];
    let b_path = format!("/licenses/{}", id(b));
    assert_eq!(b["status"], "inactive");
    assert_eq!(b["end_date"], before["end_date"]);
    assert_eq!(*b, get(t, &b_path));

    // Closing the fee gap reveals A's default end and B's open schedule.
    call(
        t,
        "POST",
        &format!("/subscriptions/{}/price_intervals", s.sub),
        json!({"edit":[{"price_interval_id":fee,"end_date":"2026-03-12"}]}),
        200,
    );
    let restored = get(t, &path);
    assert_eq!(restored["status"], "active");
    assert_eq!(restored["end_date"], "2026-03-11T07:00:00Z");
    advance(&c, "2026-03-11T07:00:00Z");
    assert_eq!(get(t, &path)["status"], "inactive");
    let open = get(t, &b_path);
    assert_eq!(open["status"], "active");
    assert!(open["end_date"].is_null());
}

#[test]
fn hundred_operations_collect_errors_and_preserve_occupants() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    let original = s.list(t);
    let mut ops: Vec<_> = (0..100).map(|i| s.op(&i.to_string(), false)).collect();
    ops[0] = s.op("new", true);
    ops[42]["license_type_id"] = json!("unknown");
    ops[99]["active"] = json!("no");
    let r = s.bulk(t, json!(ops), 400);
    let indices: Vec<_> = r["validation_errors"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["index"].as_u64().unwrap())
        .collect();
    assert_eq!(indices, vec![42, 99]);
    assert_eq!(s.list(t), original);
    ops[42] = s.op("42", false);
    ops[99] = s.op("99", false);
    assert_eq!(
        s.bulk(t, json!(ops), 200)["data"].as_array().unwrap().len(),
        100
    );
    assert_eq!(s.bulk(t, json!(ops), 200)["data"][0]["result"], "unchanged");
}

// Each fixture below has one occupant, so all three lookups must agree.
fn assert_usage_window(
    t: &Twin,
    s: &Setup,
    seat: &Value,
    query: &str,
    dates: [&str; 2],
    credits: [i64; 3],
) {
    for mut url in [
        format!("/licenses/{}/usage", id(seat)),
        format!("/licenses/usage?{}", s.query()),
        format!("/licenses/external_licenses/a/usage?{}", s.query()),
    ] {
        if !query.is_empty() {
            url.push(if url.contains('?') { '&' } else { '?' });
            url.push_str(query);
        }
        let rows = &get(t, &url)["data"];
        assert_eq!(rows.as_array().unwrap().len(), 1, "{url} {rows}");
        let row = &rows[0];
        assert_eq!(row["start_date"], dates[0], "{url} {row}");
        assert_eq!(row["end_date"], dates[1], "{url} {row}");
        assert_eq!(row["allocated_credits"], credits[0], "{url} {row}");
        assert_eq!(row["consumed_credits"], credits[1], "{url} {row}");
        assert_eq!(
            row["allocation_eligible_credits"], credits[1],
            "{url} {row}"
        );
        assert_eq!(row["remaining_credits"], credits[2], "{url} {row}");
        assert_eq!(row["shared_pool_credits"], 0, "{url} {row}");
    }
}

#[test]
fn intraday_cancellation_keeps_accrued_usage_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("licenses.db");
    let c = client(Some(&db));
    let t = &c.twin;
    let s = Setup::new(t, false);
    let a = post(t, "/licenses", s.seat("a"));
    ingest(t, json!([event("first", "a", "2026-03-08T10:00:00Z", 14)]));
    assert_eq!(usage(t, &a)["consumed_credits"], 7);
    let cancel = call(
        t,
        "POST",
        &format!("/subscriptions/{}/cancel", s.sub),
        json!({"cancel_option":"requested_date","cancellation_date":"2026-03-08T19:00:00Z"}),
        200,
    );
    assert_eq!(cancel["end_date"], "2026-03-08T19:00:00Z");
    drop(c);
    let c = client(Some(&db));
    let t = &c.twin;
    let seat = get(t, &format!("/licenses/{}", id(&a)));
    assert_eq!(seat["status"], "active");
    assert_eq!(seat["end_date"], cancel["end_date"]);
    for query in ["", "start_date=2026-03-01&end_date=2026-03-09"] {
        assert_usage_window(t, &s, &a, query, ["2026-03-01", "2026-03-09"], [10, 7, 3]);
    }
    assert_usage_window(
        t,
        &s,
        &a,
        "group_by=day",
        ["2026-03-08", "2026-03-09"],
        [10, 7, 3],
    );
}

#[test]
fn intraday_plan_change_separates_grants_and_usage_at_the_exact_cut() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    let a = post(t, "/licenses", s.seat("a"));
    let p = &s.plan["prices"][1];
    let fee = json!({"name":"Seats","item_id":p["item"]["id"],"model_type":"unit",
        "unit_config":{"unit_amount":"75"},"cadence":"monthly","billed_in_advance":true,
        "fixed_price_quantity":2,"license_type_id":s.kind,
        "license_allocations":[{"currency":"USD","amount":"12"}]});
    let price = json!({"name":"Calls","item_id":p["item"]["id"],"model_type":"unit",
        "unit_config":{"unit_amount":"1"},"cadence":"monthly",
        "billable_metric_id":p["billable_metric"]["id"],"license_type_id":s.kind});
    let plan = post(
        t,
        "/plans",
        json!({"name":"New","currency":"USD",
            "prices":[{"license_allocation_price":fee},{"price":price}]}),
    );
    let cut = "2026-03-08T19:00:00Z";
    call(
        t,
        "POST",
        &format!("/subscriptions/{}/schedule_plan_change", s.sub),
        json!({"plan_id":id(&plan),"change_option":"requested_date","change_date":cut}),
        200,
    );
    // Both reports are already ingested when the old period is read.
    let before = "2026-03-08T18:59:59Z";
    advance(&c, before);
    ingest(
        t,
        json!([event("old", "a", before, 14), event("new", "a", cut, 4)]),
    );
    let day = ["2026-03-08", "2026-03-09"];
    assert_usage_window(t, &s, &a, "", ["2026-03-01", "2026-03-09"], [10, 7, 3]);
    assert_usage_window(t, &s, &a, "start_date=2026-03-08", day, [10, 7, 3]);
    advance(&c, cut);
    assert_usage_window(t, &s, &a, "", ["2026-03-08", "2026-04-01"], [12, 4, 8]);
    assert_usage_window(
        t,
        &s,
        &a,
        "end_date=2026-03-09&group_by=license,day",
        day,
        [12, 4, 8],
    );
    // Only an explicit full day includes both plans.
    assert_usage_window(
        t,
        &s,
        &a,
        "start_date=2026-03-08&end_date=2026-03-09&group_by=day",
        day,
        [22, 11, 11],
    );
}

#[test]
fn exact_end_cannot_use_personal_pool_or_write_off() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("licenses.db");
    let c = client(Some(&db));
    let t = &c.twin;
    let s = Setup::new(t, true);
    let a = post(t, "/licenses", s.seat("a"));
    call(
        t,
        "POST",
        &format!("/licenses/{}/deactivate", id(&a)),
        json!({"end_date":"2026-03-09"}),
        200,
    );
    advance(&c, "2026-03-09T08:00:00Z");
    ingest(
        t,
        json!([
            event("after", "a", "2026-03-09T07:00:00Z", 12),
            event("before", "a", "2026-03-09T06:59:59Z", 22)
        ]),
    );
    let state = snapshot(&db);
    let sub = subscriptions::load(&state, &s.sub).unwrap().unwrap();
    let (lo, hi) = sub.current_period(state.now()).unwrap().unwrap();
    let charges = licenses::project(&state, &sub, lo, hi).unwrap();
    let mut shared = BTreeMap::from([("USD".into(), amount(4))]);
    let lines = licenses::settle(&sub, &charges, &[], &mut shared).unwrap();
    let bill: Amount = lines
        .iter()
        .map(|(line, draw)| &line.adjusted_subtotal - draw)
        .sum();
    assert_eq!(
        charges.iter().map(|r| &r.covered).sum::<Amount>(),
        amount(10)
    );
    assert_eq!(charges.iter().map(|r| &r.waived).sum::<Amount>(), amount(1));
    assert_eq!(bill, amount(2));
    assert_eq!(shared["USD"], amount(0));
}
