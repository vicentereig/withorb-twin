//! Synthetic account through the compiled listener, its virtual clock and SQLite.
#[allow(dead_code)]
mod common;
#[allow(dead_code)]
#[path = "common/control.rs"]
mod control;
#[path = "vcr/strict.rs"]
mod strict;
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
    customer: String,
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
        let customer = post(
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
            json!({"customer_id":id(&customer),"plan_id":id(&plan),"start_date":"2026-03-01T08:00:00Z"}),
        );
        Self {
            customer: id(&customer).into(),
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

// Exact validation envelopes are local policy.
fn assert_invalid(reply: Value, field: &str) {
    assert_eq!(
        reply,
        json!({"status":400,"title":"Invalid request","detail":"Invalid request",
            "type":"https://docs.withorb.com/reference/error-responses#400-request-validation-errors",
            "validation_errors":[format!("Invalid or missing {field}")]})
    );
}

// LICENSES-01. The duplicate-key policy and exact errors are synthetic.
#[test]
fn type_creation_replay_and_rejected_duplicate_preserve_the_account() {
    let tape = serde_json::from_str(include_str!("parity/46/types.json")).unwrap();
    let create = |name: &str, key: &str, headers: Value| {
        json!({"account":"synthetic","method":"POST","target":"/license_types","headers":headers,
            "body":{"name":name,"grouping_key":key}})
    };
    let read =
        |target: &str| json!({"account":"synthetic","method":"GET","target":target,"headers":{}});
    let editor = create("Editor", "editor", json!({"idempotency-key":"editor-once"}));
    let requests = [
        (0, editor.clone()),
        (1, editor),
        (1, read("/license_types/{{editor}}")),
        (2, create("Viewer", "viewer", json!({}))),
        (3, create("Other", "editor", json!({}))),
        (3, read("/license_types/missing")),
        (3, read("/license_types")),
    ];
    strict::replay("LICENSES-01", &tape, &requests).unwrap();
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
    let b = get(t, &format!("/license_types?limit=1&cursor={cursor}"));
    assert_eq!(b["data"], json!([types[1]]));
    let cursor = b["pagination_metadata"]["next_cursor"].as_str().unwrap();
    let last = get(t, &format!("/license_types?limit=1&cursor={cursor}"));
    assert_eq!(last["data"], json!([types[2]]));
    assert_eq!(
        last["pagination_metadata"],
        json!({"has_more":false,"next_cursor":null})
    );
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
    let duplicate = s.bulk(t, json!([s.op("b", true), s.op("b", false)]), 400);
    assert_eq!(
        duplicate["validation_errors"],
        json!([
            {"index":1,"field":"operations[1]","message":"duplicate license"}
        ])
    );
    assert_eq!(s.list(t), before);
    let oversized = s.bulk(
        t,
        json!(
            (0..101)
                .map(|i| s.op(&i.to_string(), i == 0))
                .collect::<Vec<_>>()
        ),
        400,
    );
    assert_invalid(oversized, "operations");
    assert_eq!(s.list(t), before);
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
    let full = s.list(t);
    assert_eq!(full.as_array().unwrap().len(), 2);
    for (name, field) in [("too many", "fixed_price_quantity"), ("a", "license")] {
        assert_invalid(call(t, "POST", "/licenses", s.seat(name), 400), field);
        assert_eq!(s.list(t), full);
    }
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
    let by_name = format!("/licenses/external_license_id/a%2F1%2B?{}", s.query());
    assert_eq!(get(t, &path), a);
    assert_eq!(get(t, &by_name), a);
    let deactivated = call(t, "POST", &format!("{path}/deactivate"), json!({}), 200);
    assert_eq!(deactivated["end_date"], "2026-03-09T07:00:00Z");
    assert_eq!(get(t, &path), deactivated);
    let mut later = s.seat("a/1+");
    later["start_date"] = json!("2026-03-10");
    let later = post(t, "/licenses", later);
    assert_eq!(later["status"], "inactive");
    ingest(
        t,
        json!([
            event("one", "a/1+", "2026-03-08T08:00:00Z", 32),
            event("before", "a/1+", "2026-03-08T07:59:59Z", 30)
        ]),
    );
    assert_eq!(get(t, &external)["data"][0]["consumed_credits"], 16);
    advance(&c, "2026-03-09T06:59:59Z");
    assert_eq!(get(t, &by_name), deactivated);
    advance(&c, "2026-03-09T07:00:00Z");
    ingest(t, json!([event("end", "a/1+", "2026-03-09T07:00:00Z", 24)]));
    drop(c);
    let c = client(Some(&db));
    let t = &c.twin;
    assert_eq!(get(t, &path)["status"], "inactive");
    let dates = "start_date=2026-03-08&end_date=2026-03-09";
    let missing = call(t, "GET", &format!("{external}&{dates}"), Value::Null, 404);
    assert_eq!(
        missing,
        json!({"status":404, "title":"License resource not found",
        "detail":"License resource not found",
        "type":"https://docs.withorb.com/reference/error-responses#404-resource-not-found"})
    );
    let day = &get(t, &format!("{path}/usage?{dates}"))["data"][0];
    assert_eq!(day["consumed_credits"], 16);
    assert_eq!(day["allocated_credits"], 10);
    assert_eq!(day["remaining_credits"], 0);
    assert_eq!(usage(t, &a)["shared_pool_credits"], 27);
    let replacement = format!("/licenses/{}", id(&later));
    advance(&c, "2026-03-10T06:59:59Z");
    assert_eq!(get(t, &replacement), later);
    assert_eq!(call(t, "GET", &external, Value::Null, 404), missing);
    advance(&c, "2026-03-10T07:00:00Z");
    let active = get(t, &replacement);
    assert_eq!(active["status"], "active");
    assert_eq!(get(t, &by_name), active);
    assert_eq!(get(t, &external)["data"][0]["license_id"], later["id"]);
    assert_eq!(usage(t, &later)["consumed_credits"], 0);
    assert_eq!(usage(t, &a)["consumed_credits"], 16);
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
    let mut first = s.seat("a");
    first["start_date"] = json!("2026-03-11");
    first["end_date"] = json!("2026-03-12");
    let first = post(t, "/licenses", first);
    let mut future = s.seat("a");
    future["start_date"] = json!("2026-03-12");
    let later = post(t, "/licenses", future.clone());
    let mut cancel = s.op("a", false);
    cancel["date"] = json!("2026-03-11");
    let result = s.bulk(t, json!([cancel]), 200);
    assert_eq!(result["data"][0]["result"], "deactivated");
    assert!(result["data"][0]["license"].is_null());
    for canceled in [first, later] {
        call(
            t,
            "GET",
            &format!("/licenses/{}", id(&canceled)),
            Value::Null,
            404,
        );
    }
    assert_eq!(s.list(t), json!([]));
    let replaced = post(t, "/licenses", future);
    let a = s.bulk(t, json!([s.op("a", true), s.op("b", true)]), 200);
    call(
        t,
        "GET",
        &format!("/licenses/{}", id(&replaced)),
        Value::Null,
        404,
    );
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
    // Both changes are pending. Repeating them in reverse order preserves the schedule.
    let pending = s.list(t);
    let repeat = s.bulk(t, json!([remove, add]), 200);
    for (i, j) in [(0, 1), (1, 0)] {
        assert_eq!(repeat["data"][i]["result"], "unchanged");
        assert_eq!(repeat["data"][i]["license"], swap["data"][j]["license"]);
    }
    assert_eq!(s.list(t), pending);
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
fn rejected_swap_preserves_full_capacity_until_departure_first_retry() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    let a = post(t, "/licenses", s.seat("a"));
    let b = post(t, "/licenses", s.seat("b"));
    let sub = format!("/subscriptions/{}", s.sub);
    let active = format!("/licenses?{}&status=active", s.query());
    let before = (get(t, &sub), get(t, &active), s.list(t));

    // A real departure must roll back if the new occupant requests an earlier start.
    let leave = s.op("a", false);
    let mut join = s.op("c", true);
    let rejected = s.bulk(t, json!([leave, join]), 400);
    assert_eq!(
        rejected["validation_errors"],
        json!([{"index":1,"field":"operations[1]","message":"insufficient provisioned seats"}])
    );
    assert_eq!((get(t, &sub), get(t, &active), s.list(t)), before);

    // The departure defaults to tomorrow. Match it without any prior scheduled swap.
    join["date"] = json!("2026-03-09");
    let swap = s.bulk(t, json!([leave, join]), 200);
    let departing = &swap["data"][0];
    let arriving = &swap["data"][1];
    assert_eq!(departing["result"], "deactivated");
    assert_eq!(departing["license"]["id"], a["id"]);
    assert_eq!(arriving["result"], "created");
    assert_eq!(arriving["license"]["external_license_id"], "c");
    let midnight = "2026-03-09T07:00:00Z";
    assert_eq!(departing["license"]["end_date"], midnight);
    assert_eq!(arriving["license"]["start_date"], midnight);
    assert_eq!(get(t, &sub), before.0);
    for (at, occupant) in [
        ("2026-03-09T06:59:59Z", &a),
        (midnight, &arriving["license"]),
    ] {
        advance(&c, at);
        let page = get(t, &active);
        let rows = page["data"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.contains(&b));
        assert!(rows.iter().any(|r| r["id"] == occupant["id"]));
        assert_eq!(
            get(t, &sub)["fixed_fee_quantity_schedule"],
            before.0["fixed_fee_quantity_schedule"]
        );
    }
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
    assert_invalid(
        call(t, "POST", &path, json!({"end_date":"2026-03-05"}), 400),
        "end_date",
    );
    assert_eq!(
        get(t, &format!("/licenses/{}", id(&a))),
        reopened["data"][0]["license"]
    );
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
    let subscription = format!("/subscriptions/{}", s.sub);
    let path = format!("{subscription}/update_fixed_fee_quantity");
    let active = format!("/licenses?{}&status=active", s.query());
    let read = || (get(t, &subscription), get(t, &active), s.list(t));
    let edit = |quantity: Value, status: u16| {
        call(
            t,
            "POST",
            &path,
            json!({"price_id":id(price),"quantity":quantity,"effective_date":"2026-03-12"}),
            status,
        )
    };
    let initial = get(t, &subscription);
    assert_eq!(initial["fixed_fee_quantity_schedule"][0]["quantity"], 2);
    assert_eq!(
        get(t, &format!("/licenses?subscription_id={}", s.sub))["data"],
        json!([])
    );
    let a = post(t, "/licenses", s.seat("a"));
    let before = read();
    assert_eq!(before.1["data"], json!([a]));
    assert_invalid(edit(json!(1.5), 400), "billing");
    assert_eq!(read(), before);
    let changed = edit(json!(1), 200);
    let scheduled = read();
    assert_eq!(
        scheduled.0["fixed_fee_quantity_schedule"],
        changed["fixed_fee_quantity_schedule"]
    );
    assert_eq!(
        scheduled.0["price_intervals"][0]["fixed_fee_quantity_transitions"],
        json!([
            {"price_id":id(price),"effective_date":"2026-03-12T07:00:00Z","quantity":1}
        ])
    );
    assert_invalid(
        call(t, "POST", "/licenses", s.seat("b"), 400),
        "fixed_price_quantity",
    );
    assert_eq!(read(), scheduled);
    let mut b = s.seat("b");
    b["end_date"] = json!("2026-03-12");
    let b = post(t, "/licenses", b);
    assert_eq!(b["end_date"], "2026-03-12T07:00:00Z");
    let occupied = read();
    assert_eq!(occupied.1["data"].as_array().unwrap().len(), 2);
    assert_invalid(edit(json!(0), 400), "billing");
    assert_eq!(read(), occupied);
    let extra = post(
        t,
        "/prices",
        json!({"item_id":price["item"]["id"],"currency":"USD","name":"Overlapping seats","cadence":"monthly",
        "model_type":"unit","unit_config":{"unit_amount":"5"},"fixed_price_quantity":2,"license_type_id":s.kind}),
    );
    let overlap = call(
        t,
        "POST",
        &format!("/subscriptions/{}/price_intervals", s.sub),
        json!({"add":[{"start_date":"2026-03-10","price_id":id(&extra)}]}),
        400,
    );
    assert_invalid(overlap, "billing");
    assert_eq!(read(), occupied);
    advance(&c, "2026-03-12T06:59:59Z");
    assert_eq!(get(t, &active), occupied.1);
    advance(&c, "2026-03-12T07:00:00Z");
    assert_eq!(get(t, &active)["data"], json!([a]));
    assert_eq!(
        get(t, &format!("/licenses/{}", id(&b)))["status"],
        "inactive"
    );
}

#[test]
fn daily_rows_keep_separate_floors_cursor_filters_and_cycle_reset() {
    let c = client(None);
    let t = &c.twin;
    let s = Setup::new(t, false);
    let a = post(t, "/licenses", s.seat("a"));
    let b = post(t, "/licenses", s.seat("b"));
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
    let wrong_filter = call(
        t,
        "GET",
        &format!("{path}&group_by=day&cursor={token}"),
        Value::Null,
        400,
    );
    assert_invalid(wrong_filter, "cursor");
    let second = get(t, &format!("{grouped}&cursor={token}"));
    assert_eq!(second["pagination_metadata"]["has_more"], false);
    for (page, date, expected) in [
        (
            &first,
            "2026-03-08",
            [(&a, json!(8), json!(2)), (&b, json!(0), json!(10))],
        ),
        (
            &second,
            "2026-03-09",
            [(&a, json!(4), json!(0)), (&b, json!(0.5), json!(9.5))],
        ),
    ] {
        let rows = page["data"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        for (seat, spent, left) in expected {
            let row = rows.iter().find(|r| r["license_id"] == seat["id"]).unwrap();
            assert_eq!(row["external_license_id"], seat["external_license_id"]);
            assert_eq!(row["start_date"], date);
            assert_eq!(row["pricing_unit"], "USD");
            assert_eq!(row["allocated_credits"], 10);
            assert_eq!(row["consumed_credits"], spent);
            assert_eq!(row["remaining_credits"], left);
        }
    }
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
    assert_eq!(usage(t, &b)["remaining_credits"], 5.5);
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
    // Twin-only attribution fields include active usage on an unlinked price.
    assert_eq!(usd["consumed_credits"], 18);
    assert_eq!(usd["shared_pool_credits"], 12);
    let other = rows
        .iter()
        .find(|r| r["pricing_unit"] == "credits")
        .unwrap();
    assert_eq!(other["allocated_credits"], 0);
    assert_eq!(other["shared_pool_credits"], 12);

    // Verify the actual USD draw separately from the reported attribution.
    // The unlinked price bills all twelve tagged and two untagged units.
    let ledger = get(
        t,
        &format!("/customers/{}/credits/ledger?currency=USD", s.customer),
    );
    assert_eq!(ledger["pagination_metadata"]["has_more"], false);
    let draws: Vec<_> = ledger["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|r| r["entry_type"] == "decrement" && r["price_id"] == v2["prices"][2]["id"])
        .map(|r| &r["amount"])
        .collect();
    assert_eq!(draws, vec![&json!(14)]);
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
    let list = format!("/licenses?subscription_id={}", id(&sub));
    let empty = get(t, &list);
    assert_eq!(empty["data"], json!([]));
    assert_invalid(call(t, "POST", "/licenses", seat, 400), "license");
    assert_eq!(get(t, &list), empty);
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
    assert_eq!(
        r["validation_errors"],
        json!([
            {"index":42,"field":"operations[42]","message":"invalid license or date"},
            {"index":99,"field":"operations[99]","message":"invalid operation"}
        ])
    );
    assert_eq!(s.list(t), original);
    ops[42] = s.op("42", false);
    ops[99] = s.op("99", false);
    let mut created = s.bulk(t, json!(ops), 200);
    let results = created["data"].as_array().unwrap();
    assert_eq!(results.len(), 100);
    for (i, (op, row)) in ops.iter().zip(results).enumerate() {
        assert_eq!(row["external_license_id"], op["external_license_id"]);
        assert_eq!(row["license_type_id"], s.kind);
        assert_eq!(row["result"], if i == 0 { "created" } else { "unchanged" });
        assert_eq!(row["license"].is_null(), i != 0);
    }
    let after = s.list(t);
    assert_eq!(after, json!([results[0]["license"]]));
    created["data"][0]["result"] = json!("unchanged");
    assert_eq!(s.bulk(t, json!(ops), 200), created);
    assert_eq!(s.list(t), after);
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

// LICENSES-07. Exercise persisted drawdown and invoicing through public reads.
// The private clock is the only control used after initialization.
#[test]
fn seat_transfer_reconciles_usage_shared_draw_and_renewal_invoice() {
    for waive in [false, true] {
        let c = client(None);
        let t = &c.twin;
        let s = Setup::new(t, waive);
        let a = post(t, "/licenses", s.seat("a/1+"));
        let b = post(t, "/licenses", s.seat("b"));
        let credits = format!("/customers/{}/credits", s.customer);
        let balance = || get(t, &format!("{credits}/balance?currency=USD"))["balance"].clone();
        post(
            t,
            &format!("{credits}/ledger_entry"),
            json!({"entry_type":"increment","currency":"USD","amount":4}),
        );
        assert_eq!(balance(), 4);
        let at = "2026-03-08T10:00:00Z";
        let reports = json!([event("base", "a/1+", at, 20), event("move", "a/1+", at, 12)]);
        ingest(t, reports.clone());
        let check = |moved: bool| {
            let first = usage(t, &a);
            let second = usage(t, &b);
            assert_eq!(first["allocated_credits"], 10);
            assert_eq!(first["consumed_credits"], if moved { 10 } else { 16 });
            assert_eq!(first["remaining_credits"], 0);
            assert_eq!(second["consumed_credits"], if moved { 6 } else { 0 });
            assert_eq!(second["remaining_credits"], if moved { 4 } else { 10 });
            assert_eq!(balance(), if waive || moved { 4 } else { 0 });
        };
        check(false);
        ingest(t, reports);
        check(false);
        for external in ["b", "a/1+"] {
            let mut edit = event("move", external, at, 12);
            edit.as_object_mut().unwrap().remove("idempotency_key");
            call(t, "PUT", "/events/move", edit, 200);
            check(external == "b");
        }
        advance(&c, "2026-04-01T07:00:00Z");
        for seat in [&a, &b] {
            let row = usage(t, seat);
            assert_eq!(row["start_date"], "2026-04-01");
            assert_eq!(row["remaining_credits"], 10);
        }
        // Wait past the fixture's ten-day reporting grace before checking issuance.
        advance(&c, "2026-04-12T07:00:00Z");
        let invoices = get(t, "/invoices");
        let docs = invoices["data"].as_array().unwrap();
        assert_eq!(docs.len(), 2);
        let renewal = docs
            .iter()
            .find(|doc| doc["invoice_date"] == "2026-04-01T07:00:00Z")
            .unwrap();
        assert_eq!(renewal["subscription"]["id"], s.sub);
        assert_eq!(renewal["currency"], "USD");
        assert_eq!(renewal["status"], "issued");
        assert_eq!(renewal["total"], if waive { "150.00" } else { "152.00" });
        let lines = renewal["line_items"].as_array().unwrap();
        assert_eq!(lines.len(), 2);
        let line = |i: usize| {
            lines
                .iter()
                .find(|l| l["price"]["id"] == s.plan["prices"][i]["id"])
                .unwrap()
        };
        assert_eq!(line(0)["amount"], "150.00");
        let calls = line(1);
        assert_eq!(calls["start_date"], "2026-03-01T08:00:00Z");
        assert_eq!(calls["end_date"], renewal["invoice_date"]);
        assert_eq!(
            calls["adjusted_subtotal"],
            if waive { "0.00" } else { "6.00" }
        );
        assert_eq!(
            calls["credits_applied"],
            if waive { "0.00" } else { "4.00" }
        );
        assert_eq!(calls["amount"], if waive { "0.00" } else { "2.00" });
        assert_eq!(balance(), if waive { 4 } else { 0 });
    }
}
